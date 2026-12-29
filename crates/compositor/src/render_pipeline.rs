//! Compositor render pipeline bridging `theme_engine`, `ssd`, and `blur`.
//!
//! Provides:
//! - [`CompositorRenderPipeline`]: offscreen SSD titlebar & window-frame texture
//!   generation and caching (`MemoryRenderBuffer` + RGBA8 pixel buffers) using
//!   [`theme_engine::VectorThemeRenderer`] and [`theme_engine::TextEngine`].
//! - [`KawasePassScheduler`] & [`GlesKawaseResources`]: Dual Kawase blur GLSL
//!   program management and ping-pong FBO pass scheduling for `GlesRenderer`.
//! - [`CursorThemeManager`]: `wp-cursor-shape-v1` / `ResizeEdge` to classic
//!   Krystal / XCursor fallback RGBA cursor buffer generator and cache.

use std::{collections::HashMap, fmt};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::memory::MemoryRenderBuffer,
            gles::{GlesRenderer, ffi},
        },
    },
    input::pointer::CursorIcon,
    reexports::wayland_protocols::wp::cursor_shape::v1::server::wp_cursor_shape_device_v1::Shape as WpCursorShape,
    utils::Transform,
};
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, TextEngine, ThemeError, ThemeManifest,
    VectorThemeRenderer, vector::parse_hex_color,
};

use crate::{
    blur::{
        BlurError, BlurPass, BlurPassKind, DualKawasePipeline, FboSize, GLASS_COMPOSITE_FRAG,
        KAWASE_DOWNSAMPLE_FRAG, KAWASE_UPSAMPLE_FRAG, PASSTHROUGH_VERT,
    },
    ssd::{FractionalScale, ResizeEdge, SsdGeometry, SsdHitTarget},
};

/// Canonical cursor shape type used by the compositor (`cursor_icon::CursorIcon`).
pub type CursorShape = CursorIcon;

/// Maximum number of offscreen SSD window texture entries retained in [`CompositorRenderPipeline`].
/// Least-recently-used entries are evicted once this cap is reached to avoid unbounded growth
/// with dynamic window titles.
pub const MAX_SSD_CACHE_ENTRIES: usize = 256;

/// OpenGL ES 2.0/3.0 (`#version 100`) vertex shader for analytical SDF window decorations
/// (rounded borders, 3D bevel highlights, and soft drop shadows).
pub const SSD_SDF_VERT: &str = r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
uniform mat4 u_projection;
varying vec2 v_uv;

void main() {
    v_uv = a_uv;
    gl_Position = u_projection * vec4(a_pos, 0.0, 1.0);
}
"#;

/// OpenGL ES 2.0/3.0 (`#version 100`) fragment shader rendering analytical SDF rounded window
/// borders, 3D bevel lighting, and soft drop shadows on the GPU.
pub const SSD_SDF_FRAG: &str = r#"#version 100
precision mediump float;

uniform vec2 u_size;
uniform float u_corner_radius;
uniform float u_border_width;
uniform float u_shadow_radius;
uniform vec2 u_shadow_offset;
uniform vec4 u_fill_color;
uniform vec4 u_border_color;
uniform vec4 u_bevel_highlight;
uniform vec4 u_bevel_shadow;
uniform vec4 u_shadow_color;
varying vec2 v_uv;

float rounded_box_sdf(vec2 p, vec2 half_size, float r) {
    vec2 q = abs(p) - half_size + vec2(r);
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 pos = (v_uv - 0.5) * u_size;
    vec2 half_size = max(u_size * 0.5 - vec2(u_shadow_radius), vec2(1.0));
    float r = clamp(u_corner_radius, 0.0, min(half_size.x, half_size.y));

    float dist = rounded_box_sdf(pos, half_size, r);
    float shadow_dist = rounded_box_sdf(pos - u_shadow_offset, half_size, r);

    float shadow_alpha = 1.0 - smoothstep(0.0, max(u_shadow_radius, 1.0), shadow_dist);
    vec4 color = vec4(u_shadow_color.rgb, u_shadow_color.a * shadow_alpha);

    float outer_mask = 1.0 - smoothstep(-0.75, 0.75, dist);
    float inner_dist = dist + max(u_border_width, 0.0);
    float inner_mask = 1.0 - smoothstep(-0.75, 0.75, inner_dist);

    vec4 body = u_fill_color;
    // Subtle top/left 3D bevel highlight vs bottom/right bevel shadow.
    float bevel_band = clamp(1.0 - abs(inner_dist) / max(u_border_width, 1.0), 0.0, 1.0);
    float top_left = smoothstep(-0.2, 0.2, -pos.y / max(half_size.y, 1.0) - pos.x / max(half_size.x, 1.0));
    vec4 bevel = mix(u_bevel_shadow, u_bevel_highlight, top_left);
    vec4 frame = mix(u_border_color, bevel, bevel_band * bevel.a);

    vec4 surface = mix(frame, body, inner_mask);
    color = mix(color, surface, outer_mask);
    gl_FragColor = color;
}
"#;

/// Errors returned by [`CompositorRenderPipeline`], [`KawasePassScheduler`], or [`CursorThemeManager`].
#[derive(Debug)]
pub enum RenderPipelineError {
    /// Theme rendering error from `theme-engine`.
    Theme(ThemeError),
    /// Blur pipeline validation or viewport error.
    Blur(BlurError),
    /// OpenGL ES shader compilation, linking, or FBO allocation error.
    Gles(String),
    /// Invalid offscreen target dimensions.
    InvalidDimensions { width: u32, height: u32 },
}

impl fmt::Display for RenderPipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Theme(err) => write!(f, "theme render error: {err}"),
            Self::Blur(err) => write!(f, "blur pipeline error: {err}"),
            Self::Gles(msg) => write!(f, "GLES render pipeline error: {msg}"),
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid offscreen buffer dimensions: {width}x{height}")
            }
        }
    }
}

impl std::error::Error for RenderPipelineError {}

impl From<ThemeError> for RenderPipelineError {
    fn from(err: ThemeError) -> Self {
        Self::Theme(err)
    }
}

impl From<BlurError> for RenderPipelineError {
    fn from(err: BlurError) -> Self {
        Self::Blur(err)
    }
}

/// Cache key for offscreen SSD titlebar and frame textures.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SsdTextureKey {
    pub title: String,
    pub active: bool,
    pub scale_120: u32,
    pub logical_width: u32,
    pub logical_height: u32,
    pub theme_revision: u64,
}

/// Cached offscreen SSD textures and Smithay [`MemoryRenderBuffer`]s for a window.
#[derive(Debug, Clone)]
pub struct CachedSsdTexture {
    pub geometry: SsdGeometry,
    pub titlebar_width: u32,
    pub titlebar_height: u32,
    /// Premultiplied RGBA8 pixels for the titlebar (including buttons and rasterized title).
    pub titlebar_rgba: Vec<u8>,
    pub titlebar_buffer: MemoryRenderBuffer,
    pub frame_width: u32,
    pub frame_height: u32,
    /// Premultiplied RGBA8 pixels for the outer window frame/border.
    pub frame_rgba: Vec<u8>,
    pub frame_buffer: MemoryRenderBuffer,
}

/// Shader program role within the Dual Kawase blur schedule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KawaseShaderKind {
    Downsample,
    Upsample,
    GlassComposite,
}

/// A single FBO slot in the Dual Kawase ping-pong mip chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FboPingPongSlot {
    /// Mip level (`0` = full viewport, `1..=passes` = downscaled levels).
    pub level: u32,
    pub size: FboSize,
}

/// A scheduled GPU pass referencing source/destination FBO slots in [`KawasePassScheduler`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScheduledBlurPass {
    pub shader: KawaseShaderKind,
    pub src_slot: usize,
    pub dst_slot: usize,
    pub src_size: FboSize,
    pub dst_size: FboSize,
    pub halfpixel: [f32; 2],
    pub offset: f32,
}

/// Unit-testable Dual Kawase FBO ping-pong pass scheduler derived from [`DualKawasePipeline`].
#[derive(Debug, Clone, PartialEq)]
pub struct KawasePassScheduler {
    viewport: FboSize,
    passthrough: bool,
    opacity: f32,
    tint_color: [f32; 4],
    slots: Vec<FboPingPongSlot>,
    passes: Vec<ScheduledBlurPass>,
}

impl KawasePassScheduler {
    /// Builds a ping-pong FBO pass schedule from a [`DualKawasePipeline`] and [`ThemeManifest`].
    pub fn from_pipeline(
        pipeline: &DualKawasePipeline,
        manifest: &ThemeManifest,
    ) -> Result<Self, RenderPipelineError> {
        let panel_color = parse_hex_color(&manifest.colors.panel)?;
        let tint_color = [
            panel_color.red(),
            panel_color.green(),
            panel_color.blue(),
            panel_color.alpha(),
        ];

        let slots: Vec<FboPingPongSlot> = pipeline
            .fbo_chain()
            .iter()
            .enumerate()
            .map(|(level, &size)| FboPingPongSlot {
                level: level as u32,
                size,
            })
            .collect();

        if pipeline.is_passthrough() {
            return Ok(Self {
                viewport: pipeline.viewport(),
                passthrough: true,
                opacity: pipeline.opacity(),
                tint_color,
                slots,
                passes: Vec::new(),
            });
        }

        let mut passes = Vec::with_capacity(pipeline.passes().len() + 1);
        for pass in pipeline.passes() {
            let (shader, src_slot, dst_slot) = map_blur_pass_slots(pass);
            passes.push(ScheduledBlurPass {
                shader,
                src_slot,
                dst_slot,
                src_size: pass.src_size,
                dst_size: pass.dst_size,
                halfpixel: pass.halfpixel,
                offset: pass.offset,
            });
        }

        let viewport = pipeline.viewport();
        passes.push(ScheduledBlurPass {
            shader: KawaseShaderKind::GlassComposite,
            src_slot: 0,
            dst_slot: 0,
            src_size: viewport,
            dst_size: viewport,
            halfpixel: viewport.halfpixel(),
            offset: pipeline.offset(),
        });

        Ok(Self {
            viewport,
            passthrough: false,
            opacity: pipeline.opacity(),
            tint_color,
            slots,
            passes,
        })
    }

    /// Returns `true` when blur is disabled and surfaces composite directly.
    #[must_use]
    pub fn is_passthrough(&self) -> bool {
        self.passthrough
    }

    /// Returns the physical viewport dimensions.
    #[must_use]
    pub fn viewport(&self) -> FboSize {
        self.viewport
    }

    /// Returns the clamped glass composite opacity (`0.0..=1.0`).
    #[must_use]
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Returns the theme-derived glass tint color `[r, g, b, a]` in `0.0..=1.0`.
    #[must_use]
    pub fn tint_color(&self) -> [f32; 4] {
        self.tint_color
    }

    /// Returns the FBO slots in the ping-pong mip chain.
    #[must_use]
    pub fn slots(&self) -> &[FboPingPongSlot] {
        &self.slots
    }

    /// Returns the ordered sequence of downsample, upsample, and glass composite passes.
    #[must_use]
    pub fn passes(&self) -> &[ScheduledBlurPass] {
        &self.passes
    }
}

fn map_blur_pass_slots(pass: &BlurPass) -> (KawaseShaderKind, usize, usize) {
    let level = pass.level as usize;
    match pass.kind {
        BlurPassKind::Downsample => (KawaseShaderKind::Downsample, level - 1, level),
        BlurPassKind::Upsample => (KawaseShaderKind::Upsample, level, level - 1),
    }
}

/// Compiled OpenGL ES shader programs and FBO mip-chain handles for Dual Kawase blur.
#[derive(Debug, Default)]
pub struct GlesKawaseResources {
    downsample_program: u32,
    upsample_program: u32,
    composite_program: u32,
    fbo_ids: Vec<u32>,
    tex_ids: Vec<u32>,
    allocated_slots: Vec<FboSize>,
}

impl GlesKawaseResources {
    /// Returns `true` when the GLSL shader programs have been compiled and linked.
    #[must_use]
    pub fn is_initialized(&self) -> bool {
        self.downsample_program != 0 && self.upsample_program != 0 && self.composite_program != 0
    }

    /// Returns the currently allocated FBO mip-chain sizes on the GPU.
    #[must_use]
    pub fn allocated_slots(&self) -> &[FboSize] {
        &self.allocated_slots
    }

    /// Compiles/links the Dual Kawase GLSL programs and ensures the ping-pong FBO mip
    /// chain matches `scheduler.slots()` on the active [`GlesRenderer`] EGL context.
    pub fn ensure_ready(
        &mut self,
        renderer: &mut GlesRenderer,
        scheduler: &KawasePassScheduler,
    ) -> Result<(), RenderPipelineError> {
        let desired_slots: Vec<FboSize> = scheduler.slots().iter().map(|s| s.size).collect();
        let needs_programs = !self.is_initialized();
        let needs_fbos = self.allocated_slots != desired_slots;

        if !needs_programs && !needs_fbos {
            return Ok(());
        }

        let mut ds_prog = self.downsample_program;
        let mut us_prog = self.upsample_program;
        let mut comp_prog = self.composite_program;
        let mut old_fbos = Vec::new();
        let mut old_texs = Vec::new();
        if needs_fbos {
            old_fbos = std::mem::take(&mut self.fbo_ids);
            old_texs = std::mem::take(&mut self.tex_ids);
        }

        let mut new_fbos = Vec::new();
        let mut new_texs = Vec::new();

        renderer
            .with_context(|gl| -> Result<(), RenderPipelineError> {
                if needs_programs {
                    ds_prog = compile_link_program(gl, PASSTHROUGH_VERT, KAWASE_DOWNSAMPLE_FRAG)?;
                    us_prog = compile_link_program(gl, PASSTHROUGH_VERT, KAWASE_UPSAMPLE_FRAG)?;
                    comp_prog = compile_link_program(gl, PASSTHROUGH_VERT, GLASS_COMPOSITE_FRAG)?;
                }

                if needs_fbos {
                    unsafe {
                        if !old_fbos.is_empty() {
                            gl.DeleteFramebuffers(old_fbos.len() as i32, old_fbos.as_ptr());
                        }
                        if !old_texs.is_empty() {
                            gl.DeleteTextures(old_texs.len() as i32, old_texs.as_ptr());
                        }

                        if !desired_slots.is_empty() {
                            new_fbos.resize(desired_slots.len(), 0);
                            new_texs.resize(desired_slots.len(), 0);
                            gl.GenFramebuffers(desired_slots.len() as i32, new_fbos.as_mut_ptr());
                            gl.GenTextures(desired_slots.len() as i32, new_texs.as_mut_ptr());

                            for (idx, size) in desired_slots.iter().enumerate() {
                                gl.BindTexture(ffi::TEXTURE_2D, new_texs[idx]);
                                gl.TexParameteri(
                                    ffi::TEXTURE_2D,
                                    ffi::TEXTURE_MIN_FILTER,
                                    ffi::LINEAR as i32,
                                );
                                gl.TexParameteri(
                                    ffi::TEXTURE_2D,
                                    ffi::TEXTURE_MAG_FILTER,
                                    ffi::LINEAR as i32,
                                );
                                gl.TexParameteri(
                                    ffi::TEXTURE_2D,
                                    ffi::TEXTURE_WRAP_S,
                                    ffi::CLAMP_TO_EDGE as i32,
                                );
                                gl.TexParameteri(
                                    ffi::TEXTURE_2D,
                                    ffi::TEXTURE_WRAP_T,
                                    ffi::CLAMP_TO_EDGE as i32,
                                );
                                gl.TexImage2D(
                                    ffi::TEXTURE_2D,
                                    0,
                                    ffi::RGBA as i32,
                                    size.width as i32,
                                    size.height as i32,
                                    0,
                                    ffi::RGBA,
                                    ffi::UNSIGNED_BYTE,
                                    std::ptr::null(),
                                );

                                gl.BindFramebuffer(ffi::FRAMEBUFFER, new_fbos[idx]);
                                gl.FramebufferTexture2D(
                                    ffi::FRAMEBUFFER,
                                    ffi::COLOR_ATTACHMENT0,
                                    ffi::TEXTURE_2D,
                                    new_texs[idx],
                                    0,
                                );
                            }
                            gl.BindFramebuffer(ffi::FRAMEBUFFER, 0);
                            gl.BindTexture(ffi::TEXTURE_2D, 0);
                        }
                    }
                }

                Ok(())
            })
            .map_err(|err| RenderPipelineError::Gles(format!("{err:?}")))??;

        self.downsample_program = ds_prog;
        self.upsample_program = us_prog;
        self.composite_program = comp_prog;
        if needs_fbos {
            self.fbo_ids = new_fbos;
            self.tex_ids = new_texs;
            self.allocated_slots = desired_slots;
        }

        Ok(())
    }

    /// Executes the scheduled Dual Kawase passes on `renderer` using `source_texture`
    /// as the backdrop input, returning the final blurred/composited GL texture ID (or
    /// `source_texture` in passthrough mode).
    pub fn execute_passes(
        &mut self,
        renderer: &mut GlesRenderer,
        scheduler: &KawasePassScheduler,
        source_texture: u32,
    ) -> Result<u32, RenderPipelineError> {
        if scheduler.is_passthrough() || source_texture == 0 {
            return Ok(source_texture);
        }

        self.ensure_ready(renderer, scheduler)?;
        if self.tex_ids.is_empty() {
            return Ok(source_texture);
        }

        let ds_prog = self.downsample_program;
        let us_prog = self.upsample_program;
        let comp_prog = self.composite_program;
        let fbo_ids = &self.fbo_ids;
        let tex_ids = &self.tex_ids;
        let tint = scheduler.tint_color();
        let opacity = scheduler.opacity();
        let passes = scheduler.passes();

        renderer
            .with_context(|gl| {
                let mut prev_fbo = 0i32;
                unsafe {
                    gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut prev_fbo);
                }

                for (idx, pass) in passes.iter().enumerate() {
                    let program = match pass.shader {
                        KawaseShaderKind::Downsample => ds_prog,
                        KawaseShaderKind::Upsample => us_prog,
                        KawaseShaderKind::GlassComposite => comp_prog,
                    };
                    let src_tex = if idx == 0 {
                        source_texture
                    } else {
                        tex_ids[pass.src_slot]
                    };
                    let dst_fbo = fbo_ids[pass.dst_slot];

                    unsafe {
                        gl.BindFramebuffer(ffi::FRAMEBUFFER, dst_fbo);
                        gl.Viewport(
                            0,
                            0,
                            pass.dst_size.width as i32,
                            pass.dst_size.height as i32,
                        );
                        gl.UseProgram(program);
                        gl.ActiveTexture(ffi::TEXTURE0);
                        gl.BindTexture(ffi::TEXTURE_2D, src_tex);

                        match pass.shader {
                            KawaseShaderKind::Downsample | KawaseShaderKind::Upsample => {
                                set_uniform_1i(gl, program, c"u_tex", 0);
                                set_uniform_2f(
                                    gl,
                                    program,
                                    c"u_halfpixel",
                                    pass.halfpixel[0],
                                    pass.halfpixel[1],
                                );
                                set_uniform_1f(gl, program, c"u_offset", pass.offset);
                            }
                            KawaseShaderKind::GlassComposite => {
                                set_uniform_1i(gl, program, c"u_blur_tex", 0);
                                set_uniform_4f(
                                    gl,
                                    program,
                                    c"u_tint_color",
                                    tint[0],
                                    tint[1],
                                    tint[2],
                                    tint[3],
                                );
                                set_uniform_1f(gl, program, c"u_opacity", opacity);
                            }
                        }

                        draw_fullscreen_quad(gl, program);
                    }
                }

                unsafe {
                    gl.BindFramebuffer(ffi::FRAMEBUFFER, prev_fbo as u32);
                    gl.UseProgram(0);
                    gl.BindTexture(ffi::TEXTURE_2D, 0);
                }
            })
            .map_err(|err| RenderPipelineError::Gles(format!("{err:?}")))?;

        Ok(self.tex_ids[0])
    }
}

unsafe fn set_uniform_1i(gl: &ffi::Gles2, prog: u32, name: &std::ffi::CStr, v: i32) {
    let loc = unsafe { gl.GetUniformLocation(prog, name.as_ptr()) };
    if loc >= 0 {
        unsafe { gl.Uniform1i(loc, v) };
    }
}

unsafe fn set_uniform_1f(gl: &ffi::Gles2, prog: u32, name: &std::ffi::CStr, v: f32) {
    let loc = unsafe { gl.GetUniformLocation(prog, name.as_ptr()) };
    if loc >= 0 {
        unsafe { gl.Uniform1f(loc, v) };
    }
}

unsafe fn set_uniform_2f(gl: &ffi::Gles2, prog: u32, name: &std::ffi::CStr, x: f32, y: f32) {
    let loc = unsafe { gl.GetUniformLocation(prog, name.as_ptr()) };
    if loc >= 0 {
        unsafe { gl.Uniform2f(loc, x, y) };
    }
}

unsafe fn set_uniform_4f(
    gl: &ffi::Gles2,
    prog: u32,
    name: &std::ffi::CStr,
    x: f32,
    y: f32,
    z: f32,
    w: f32,
) {
    let loc = unsafe { gl.GetUniformLocation(prog, name.as_ptr()) };
    if loc >= 0 {
        unsafe { gl.Uniform4f(loc, x, y, z, w) };
    }
}

unsafe fn draw_fullscreen_quad(gl: &ffi::Gles2, prog: u32) {
    #[rustfmt::skip]
    const QUAD: [f32; 16] = [
        -1.0, -1.0, 0.0, 0.0,
         1.0, -1.0, 1.0, 0.0,
        -1.0,  1.0, 0.0, 1.0,
         1.0,  1.0, 1.0, 1.0,
    ];
    let stride = (4 * std::mem::size_of::<f32>()) as i32;
    let pos_loc = unsafe { gl.GetAttribLocation(prog, c"a_pos".as_ptr()) };
    let uv_loc = unsafe { gl.GetAttribLocation(prog, c"a_uv".as_ptr()) };

    if pos_loc >= 0 {
        unsafe {
            gl.EnableVertexAttribArray(pos_loc as u32);
            gl.VertexAttribPointer(
                pos_loc as u32,
                2,
                ffi::FLOAT,
                ffi::FALSE,
                stride,
                QUAD.as_ptr().cast(),
            );
        }
    }
    if uv_loc >= 0 {
        unsafe {
            gl.EnableVertexAttribArray(uv_loc as u32);
            gl.VertexAttribPointer(
                uv_loc as u32,
                2,
                ffi::FLOAT,
                ffi::FALSE,
                stride,
                QUAD.as_ptr().add(2).cast(),
            );
        }
    }

    unsafe {
        gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
    }

    if pos_loc >= 0 {
        unsafe { gl.DisableVertexAttribArray(pos_loc as u32) };
    }
    if uv_loc >= 0 {
        unsafe { gl.DisableVertexAttribArray(uv_loc as u32) };
    }
}

fn compile_link_program(
    gl: &ffi::Gles2,
    vert_src: &str,
    frag_src: &str,
) -> Result<u32, RenderPipelineError> {
    let vert = compile_shader(gl, ffi::VERTEX_SHADER, vert_src)?;
    let frag = compile_shader(gl, ffi::FRAGMENT_SHADER, frag_src)?;
    unsafe {
        let prog = gl.CreateProgram();
        gl.AttachShader(prog, vert);
        gl.AttachShader(prog, frag);
        gl.LinkProgram(prog);
        gl.DeleteShader(vert);
        gl.DeleteShader(frag);

        let mut status = 0i32;
        gl.GetProgramiv(prog, ffi::LINK_STATUS, &mut status);
        if status == 0 {
            let mut len = 0i32;
            gl.GetProgramiv(prog, ffi::INFO_LOG_LENGTH, &mut len);
            let mut buf = vec![0u8; len.max(1) as usize];
            gl.GetProgramInfoLog(prog, buf.len() as i32, &mut len, buf.as_mut_ptr().cast());
            gl.DeleteProgram(prog);
            let msg = String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned();
            return Err(RenderPipelineError::Gles(format!(
                "GLSL program link failed: {msg}"
            )));
        }
        Ok(prog)
    }
}

fn compile_shader(
    gl: &ffi::Gles2,
    shader_type: ffi::types::GLenum,
    source: &str,
) -> Result<u32, RenderPipelineError> {
    unsafe {
        let shader = gl.CreateShader(shader_type);
        let ptr = source.as_ptr().cast();
        let len = source.len() as i32;
        gl.ShaderSource(shader, 1, &ptr, &len);
        gl.CompileShader(shader);

        let mut status = 0i32;
        gl.GetShaderiv(shader, ffi::COMPILE_STATUS, &mut status);
        if status == 0 {
            let mut log_len = 0i32;
            gl.GetShaderiv(shader, ffi::INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            gl.GetShaderInfoLog(
                shader,
                buf.len() as i32,
                &mut log_len,
                buf.as_mut_ptr().cast(),
            );
            gl.DeleteShader(shader);
            let msg = String::from_utf8_lossy(&buf[..log_len.max(0) as usize]).into_owned();
            return Err(RenderPipelineError::Gles(format!(
                "GLSL shader compile failed: {msg}"
            )));
        }
        Ok(shader)
    }
}

/// Bridges [`theme_engine::VectorThemeRenderer`], [`theme_engine::TextEngine`],
/// [`ssd::SsdGeometry`], and [`blur::DualKawasePipeline`] for the compositor.
pub struct CompositorRenderPipeline {
    manifest: ThemeManifest,
    theme_revision: u64,
    vector_renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    ssd_cache: HashMap<SsdTextureKey, CachedSsdTexture>,
    ssd_last_used: HashMap<SsdTextureKey, u64>,
    ssd_lru_clock: u64,
    blur_pipeline: DualKawasePipeline,
    blur_scheduler: KawasePassScheduler,
    gles_blur: GlesKawaseResources,
}

impl CompositorRenderPipeline {
    /// Creates a new [`CompositorRenderPipeline`] for `manifest` and an initial physical viewport.
    pub fn new(
        manifest: ThemeManifest,
        viewport_width: u32,
        viewport_height: u32,
    ) -> Result<Self, RenderPipelineError> {
        let vector_renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let blur_pipeline =
            DualKawasePipeline::new(viewport_width.max(1), viewport_height.max(1), manifest.blur)?;
        let blur_scheduler = KawasePassScheduler::from_pipeline(&blur_pipeline, &manifest)?;

        Ok(Self {
            manifest,
            theme_revision: 1,
            vector_renderer,
            text_engine,
            ssd_cache: HashMap::new(),
            ssd_last_used: HashMap::new(),
            ssd_lru_clock: 0,
            blur_pipeline,
            blur_scheduler,
            gles_blur: GlesKawaseResources::default(),
        })
    }

    /// Returns the active [`ThemeManifest`].
    #[must_use]
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns the current theme revision counter (incremented on every theme update).
    #[must_use]
    pub fn theme_revision(&self) -> u64 {
        self.theme_revision
    }

    /// Returns the number of cached offscreen SSD window texture sets.
    #[must_use]
    pub fn ssd_cache_len(&self) -> usize {
        self.ssd_cache.len()
    }

    /// Clears all cached SSD textures (e.g. on memory pressure).
    pub fn clear_ssd_cache(&mut self) {
        self.ssd_cache.clear();
        self.ssd_last_used.clear();
        self.ssd_lru_clock = 0;
    }

    /// Updates the active [`ThemeManifest`], invalidating the SSD cache and rebuilding
    /// the [`VectorThemeRenderer`], [`TextEngine`], and [`DualKawasePipeline`] schedule.
    pub fn set_theme(&mut self, manifest: ThemeManifest) -> Result<(), RenderPipelineError> {
        let vp = self.blur_pipeline.viewport();
        let blur_pipeline = DualKawasePipeline::new(vp.width, vp.height, manifest.blur)?;
        let blur_scheduler = KawasePassScheduler::from_pipeline(&blur_pipeline, &manifest)?;

        self.manifest = manifest;
        self.theme_revision = self.theme_revision.saturating_add(1);
        self.vector_renderer = VectorThemeRenderer::new(self.manifest.clone());
        self.text_engine = TextEngine::from_manifest(&self.manifest);
        self.ssd_cache.clear();
        self.ssd_last_used.clear();
        self.ssd_lru_clock = 0;
        self.blur_pipeline = blur_pipeline;
        self.blur_scheduler = blur_scheduler;
        Ok(())
    }

    /// Resizes the Dual Kawase blur viewport and updates the FBO pass schedule.
    pub fn resize_viewport(
        &mut self,
        viewport_width: u32,
        viewport_height: u32,
    ) -> Result<(), RenderPipelineError> {
        let blur_pipeline =
            DualKawasePipeline::new(viewport_width, viewport_height, self.manifest.blur)?;
        let blur_scheduler = KawasePassScheduler::from_pipeline(&blur_pipeline, &self.manifest)?;
        self.blur_pipeline = blur_pipeline;
        self.blur_scheduler = blur_scheduler;
        Ok(())
    }

    /// Returns the underlying [`DualKawasePipeline`].
    #[must_use]
    pub fn blur_pipeline(&self) -> &DualKawasePipeline {
        &self.blur_pipeline
    }

    /// Returns the unit-testable [`KawasePassScheduler`].
    #[must_use]
    pub fn blur_scheduler(&self) -> &KawasePassScheduler {
        &self.blur_scheduler
    }

    /// Returns a mutable reference to [`GlesKawaseResources`] for GLES execution.
    pub fn gles_blur_resources_mut(&mut self) -> &mut GlesKawaseResources {
        &mut self.gles_blur
    }

    /// Executes the Dual Kawase blur schedule on `renderer` against `source_texture`.
    pub fn execute_gles_blur(
        &mut self,
        renderer: &mut GlesRenderer,
        source_texture: u32,
    ) -> Result<u32, RenderPipelineError> {
        self.gles_blur
            .execute_passes(renderer, &self.blur_scheduler, source_texture)
    }

    /// Generates or retrieves from cache the offscreen SSD titlebar and window-frame
    /// textures + [`MemoryRenderBuffer`]s for a window.
    pub fn get_or_render_ssd(
        &mut self,
        title: &str,
        active: bool,
        scale: FractionalScale,
        logical_client_width: u32,
        logical_client_height: u32,
    ) -> Result<&CachedSsdTexture, RenderPipelineError> {
        let logical_w = logical_client_width.max(1);
        let logical_h = logical_client_height.max(1);
        let key = SsdTextureKey {
            title: title.to_owned(),
            active,
            scale_120: scale.to_wp_fractional(),
            logical_width: logical_w,
            logical_height: logical_h,
            theme_revision: self.theme_revision,
        };

        if !self.ssd_cache.contains_key(&key) {
            if self.ssd_cache.len() >= MAX_SSD_CACHE_ENTRIES {
                self.evict_lru_ssd_entry();
            }
            let rendered = self.render_ssd_uncached(title, active, scale, logical_w, logical_h)?;
            self.ssd_cache.insert(key.clone(), rendered);
        }

        self.touch_ssd_lru(&key);
        Ok(self
            .ssd_cache
            .get(&key)
            .expect("SSD cache entry was just inserted"))
    }

    fn touch_ssd_lru(&mut self, key: &SsdTextureKey) {
        self.ssd_lru_clock = self.ssd_lru_clock.wrapping_add(1);
        self.ssd_last_used.insert(key.clone(), self.ssd_lru_clock);
    }

    fn evict_lru_ssd_entry(&mut self) {
        let oldest_key = self
            .ssd_last_used
            .iter()
            .min_by_key(|&(_, tick)| *tick)
            .map(|(key, _)| key.clone());
        if let Some(key) = oldest_key {
            self.ssd_last_used.remove(&key);
            self.ssd_cache.remove(&key);
        }
    }

    fn render_ssd_uncached(
        &mut self,
        title: &str,
        active: bool,
        scale: FractionalScale,
        logical_width: u32,
        logical_height: u32,
    ) -> Result<CachedSsdTexture, RenderPipelineError> {
        let geometry =
            SsdGeometry::from_manifest(&self.manifest, scale, logical_width, logical_height);
        let scale_f32 = scale.as_f32();

        let tb_w = geometry.titlebar_rect.width.max(1);
        let tb_h = geometry.titlebar_rect.height.max(1);
        let tb_ctx = RenderContext::new(scale_f32, tb_w, tb_h);
        let mut titlebar_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &tb_ctx,
            SemanticSurface::Titlebar { active },
            RenderRect {
                x: 0,
                y: 0,
                width: tb_w,
                height: tb_h,
            },
        )?;

        if !title.is_empty() && geometry.title_text_rect.width > 0 {
            let text_color = parse_hex_color(&self.manifest.colors.text)?;
            let rgba_color = [
                (text_color.red() * 255.0).round().clamp(0.0, 255.0) as u8,
                (text_color.green() * 255.0).round().clamp(0.0, 255.0) as u8,
                (text_color.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
                (text_color.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
            ];
            let rasterized = self.text_engine.rasterize_text(
                title,
                scale_f32,
                self.manifest.text.hinting_mode,
                rgba_color,
            );

            let rel_x = (geometry.title_text_rect.x - geometry.titlebar_rect.x).max(0) as u32;
            let dst_y = ((tb_h.saturating_sub(rasterized.height)) / 2) as i32;
            composite_straight_text_onto_premul_pixmap(
                titlebar_pixmap.data_mut(),
                tb_w,
                tb_h,
                &rasterized.pixels,
                rasterized.width,
                rasterized.height,
                rel_x as i32,
                dst_y,
                geometry.title_text_rect.width,
            );
        }

        let titlebar_rgba = titlebar_pixmap.data().to_vec();
        let titlebar_buffer = MemoryRenderBuffer::from_slice(
            &titlebar_rgba,
            Fourcc::Abgr8888,
            (tb_w as i32, tb_h as i32),
            1,
            Transform::Normal,
            None,
        );

        let frame_w = geometry.frame_rect.width.max(1);
        let frame_h = geometry.frame_rect.height.max(1);
        let frame_ctx = RenderContext::new(scale_f32, frame_w, frame_h);
        let frame_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &frame_ctx,
            SemanticSurface::WindowFrame { active },
            RenderRect {
                x: 0,
                y: 0,
                width: frame_w,
                height: frame_h,
            },
        )?;
        let frame_rgba = frame_pixmap.data().to_vec();
        let frame_buffer = MemoryRenderBuffer::from_slice(
            &frame_rgba,
            Fourcc::Abgr8888,
            (frame_w as i32, frame_h as i32),
            1,
            Transform::Normal,
            None,
        );

        Ok(CachedSsdTexture {
            geometry,
            titlebar_width: tb_w,
            titlebar_height: tb_h,
            titlebar_rgba,
            titlebar_buffer,
            frame_width: frame_w,
            frame_height: frame_h,
            frame_rgba,
            frame_buffer,
        })
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn composite_straight_text_onto_premul_pixmap(
    dst_premul: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src_straight: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
    max_width: u32,
) {
    if src_w == 0 || src_h == 0 || max_width == 0 {
        return;
    }

    let clipped_w = src_w.min(max_width);
    for sy in 0..src_h {
        let py = dst_y + sy as i32;
        if py < 0 || py >= dst_h as i32 {
            continue;
        }
        for sx in 0..clipped_w {
            let px = dst_x + sx as i32;
            if px < 0 || px >= dst_w as i32 {
                continue;
            }
            let s_idx = ((sy * src_w + sx) * 4) as usize;
            let sa = src_straight[s_idx + 3];
            if sa == 0 {
                continue;
            }

            let d_idx = ((py as u32 * dst_w + px as u32) * 4) as usize;
            let a = f32::from(sa) / 255.0;
            let inv_a = 1.0 - a;

            let sr = f32::from(src_straight[s_idx]) * a;
            let sg = f32::from(src_straight[s_idx + 1]) * a;
            let sb = f32::from(src_straight[s_idx + 2]) * a;

            let dr = f32::from(dst_premul[d_idx]);
            let dg = f32::from(dst_premul[d_idx + 1]);
            let db = f32::from(dst_premul[d_idx + 2]);
            let da = f32::from(dst_premul[d_idx + 3]);

            dst_premul[d_idx] = (sr + dr * inv_a).round().clamp(0.0, 255.0) as u8;
            dst_premul[d_idx + 1] = (sg + dg * inv_a).round().clamp(0.0, 255.0) as u8;
            dst_premul[d_idx + 2] = (sb + db * inv_a).round().clamp(0.0, 255.0) as u8;
            dst_premul[d_idx + 3] = (f32::from(sa) + da * inv_a).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Converts a `wp-cursor-shape-v1` protocol [`WpCursorShape`] into [`CursorShape`].
#[must_use]
pub fn cursor_shape_from_wp(shape: WpCursorShape) -> CursorShape {
    match shape {
        WpCursorShape::Default => CursorIcon::Default,
        WpCursorShape::ContextMenu => CursorIcon::ContextMenu,
        WpCursorShape::Help => CursorIcon::Help,
        WpCursorShape::Pointer => CursorIcon::Pointer,
        WpCursorShape::Progress => CursorIcon::Progress,
        WpCursorShape::Wait => CursorIcon::Wait,
        WpCursorShape::Cell => CursorIcon::Cell,
        WpCursorShape::Crosshair => CursorIcon::Crosshair,
        WpCursorShape::Text => CursorIcon::Text,
        WpCursorShape::VerticalText => CursorIcon::VerticalText,
        WpCursorShape::Alias => CursorIcon::Alias,
        WpCursorShape::Copy => CursorIcon::Copy,
        WpCursorShape::Move => CursorIcon::Move,
        WpCursorShape::NoDrop => CursorIcon::NoDrop,
        WpCursorShape::NotAllowed => CursorIcon::NotAllowed,
        WpCursorShape::Grab => CursorIcon::Grab,
        WpCursorShape::Grabbing => CursorIcon::Grabbing,
        WpCursorShape::EResize => CursorIcon::EResize,
        WpCursorShape::NResize => CursorIcon::NResize,
        WpCursorShape::NeResize => CursorIcon::NeResize,
        WpCursorShape::NwResize => CursorIcon::NwResize,
        WpCursorShape::SResize => CursorIcon::SResize,
        WpCursorShape::SeResize => CursorIcon::SeResize,
        WpCursorShape::SwResize => CursorIcon::SwResize,
        WpCursorShape::WResize => CursorIcon::WResize,
        WpCursorShape::EwResize => CursorIcon::EwResize,
        WpCursorShape::NsResize => CursorIcon::NsResize,
        WpCursorShape::NeswResize => CursorIcon::NeswResize,
        WpCursorShape::NwseResize => CursorIcon::NwseResize,
        WpCursorShape::ColResize => CursorIcon::ColResize,
        WpCursorShape::RowResize => CursorIcon::RowResize,
        WpCursorShape::AllScroll => CursorIcon::AllScroll,
        WpCursorShape::ZoomIn => CursorIcon::ZoomIn,
        WpCursorShape::ZoomOut => CursorIcon::ZoomOut,
        _ => CursorIcon::Default,
    }
}

/// Maps an SSD [`ResizeEdge`] to the corresponding [`CursorShape`].
#[must_use]
pub fn cursor_shape_from_resize_edge(edge: ResizeEdge) -> CursorShape {
    match edge {
        ResizeEdge::Top => CursorIcon::NResize,
        ResizeEdge::Bottom => CursorIcon::SResize,
        ResizeEdge::Left => CursorIcon::WResize,
        ResizeEdge::Right => CursorIcon::EResize,
        ResizeEdge::TopLeft => CursorIcon::NwResize,
        ResizeEdge::TopRight => CursorIcon::NeResize,
        ResizeEdge::BottomLeft => CursorIcon::SwResize,
        ResizeEdge::BottomRight => CursorIcon::SeResize,
    }
}

/// Maps an [`SsdHitTarget`] to the appropriate hover [`CursorShape`].
#[must_use]
pub fn cursor_shape_from_hit_target(target: SsdHitTarget) -> CursorShape {
    match target {
        SsdHitTarget::ResizeEdge(edge) => cursor_shape_from_resize_edge(edge),
        SsdHitTarget::CloseButton | SsdHitTarget::MaximizeButton | SsdHitTarget::MinimizeButton => {
            CursorIcon::Pointer
        }
        SsdHitTarget::Titlebar | SsdHitTarget::ClientArea => CursorIcon::Default,
    }
}

/// Cached RGBA cursor buffer and Smithay [`MemoryRenderBuffer`] for a [`CursorShape`].
#[derive(Debug, Clone)]
pub struct CursorBuffer {
    pub shape: CursorShape,
    pub width: u32,
    pub height: u32,
    pub hotspot_x: i32,
    pub hotspot_y: i32,
    pub scale_120: u32,
    /// Premultiplied RGBA8 pixel buffer (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
    pub buffer: MemoryRenderBuffer,
}

/// Manages classic Krystal / XCursor fallback RGBA cursor buffers across HiDPI scales.
#[derive(Debug, Clone)]
pub struct CursorThemeManager {
    base_logical_size: u32,
    cache: HashMap<(CursorShape, u32), CursorBuffer>,
}

impl Default for CursorThemeManager {
    fn default() -> Self {
        Self::new(24)
    }
}

impl CursorThemeManager {
    /// Creates a [`CursorThemeManager`] with the given logical cursor size (clamped to `>= 16`).
    #[must_use]
    pub fn new(base_logical_size: u32) -> Self {
        Self {
            base_logical_size: base_logical_size.max(16),
            cache: HashMap::new(),
        }
    }

    /// Returns the number of cached cursor buffers.
    #[must_use]
    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    /// Returns or generates the [`CursorBuffer`] for `shape` at `scale`.
    pub fn get_or_load(&mut self, shape: CursorShape, scale: FractionalScale) -> &CursorBuffer {
        let key = (shape, scale.to_wp_fractional());
        if !self.cache.contains_key(&key) {
            let buffer = self.render_fallback_cursor(shape, scale);
            self.cache.insert(key, buffer);
        }
        self.cache
            .get(&key)
            .expect("cursor buffer was just inserted")
    }

    /// Resolves a `wp-cursor-shape-v1` shape and returns its cached [`CursorBuffer`].
    pub fn get_wp_shape(&mut self, shape: WpCursorShape, scale: FractionalScale) -> &CursorBuffer {
        self.get_or_load(cursor_shape_from_wp(shape), scale)
    }

    fn render_fallback_cursor(&self, shape: CursorShape, scale: FractionalScale) -> CursorBuffer {
        let size = scale.scale_logical_size(self.base_logical_size).max(16);
        let mut rgba = vec![0u8; (size * size * 4) as usize];
        let (hotspot_x, hotspot_y) = match shape {
            CursorIcon::Text | CursorIcon::VerticalText => {
                draw_ibeam_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::Crosshair | CursorIcon::Cell => {
                draw_crosshair_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::NResize
            | CursorIcon::SResize
            | CursorIcon::NsResize
            | CursorIcon::RowResize => {
                draw_vertical_resize_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::WResize
            | CursorIcon::EResize
            | CursorIcon::EwResize
            | CursorIcon::ColResize => {
                draw_horizontal_resize_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::NwResize | CursorIcon::SeResize | CursorIcon::NwseResize => {
                draw_diagonal_resize_cursor(&mut rgba, size, true);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::NeResize | CursorIcon::SwResize | CursorIcon::NeswResize => {
                draw_diagonal_resize_cursor(&mut rgba, size, false);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::Move | CursorIcon::AllScroll => {
                draw_move_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            CursorIcon::NotAllowed | CursorIcon::NoDrop => {
                draw_not_allowed_cursor(&mut rgba, size);
                ((size / 2) as i32, (size / 2) as i32)
            }
            _ => {
                draw_classic_kde_arrow_cursor(&mut rgba, size);
                (1, 1)
            }
        };

        let buffer = MemoryRenderBuffer::from_slice(
            &rgba,
            Fourcc::Abgr8888,
            (size as i32, size as i32),
            1,
            Transform::Normal,
            None,
        );

        CursorBuffer {
            shape,
            width: size,
            height: size,
            hotspot_x: hotspot_x.clamp(0, size as i32 - 1),
            hotspot_y: hotspot_y.clamp(0, size as i32 - 1),
            scale_120: scale.to_wp_fractional(),
            rgba,
            buffer,
        }
    }
}

const CURSOR_OUTLINE: [u8; 4] = [18, 22, 28, 255];
const CURSOR_FILL: [u8; 4] = [252, 252, 254, 255];

fn put_pixel_outlined(buf: &mut [u8], size: u32, x: i32, y: i32, color: [u8; 4]) {
    if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
        return;
    }
    let idx = ((y as u32 * size + x as u32) * 4) as usize;
    buf[idx..idx + 4].copy_from_slice(&color);
}

fn draw_thick_segment(
    buf: &mut [u8],
    size: u32,
    p0: (i32, i32),
    p1: (i32, i32),
    radius: i32,
    color: [u8; 4],
) {
    let (x0, y0) = p0;
    let (x1, y1) = p1;
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let cx = (x0 as f32 + (x1 - x0) as f32 * t).round() as i32;
        let cy = (y0 as f32 + (y1 - y0) as f32 * t).round() as i32;
        for dy in -radius..=radius {
            for dx in -radius..=radius {
                if dx * dx + dy * dy <= radius * radius + 1 {
                    put_pixel_outlined(buf, size, cx + dx, cy + dy, color);
                }
            }
        }
    }
}

fn draw_classic_kde_arrow_cursor(buf: &mut [u8], size: u32) {
    let s = size as f32;
    let tip = (1.0, 1.0);
    let left_bottom = (1.0, s * 0.78);
    let notch_left = (s * 0.25, s * 0.58);
    let tail_bottom = (s * 0.42, s * 0.88);
    let tail_right = (s * 0.54, s * 0.82);
    let notch_right = (s * 0.38, s * 0.53);
    let right_wing = (s * 0.64, s * 0.52);

    let poly = [
        tip,
        left_bottom,
        notch_left,
        tail_bottom,
        tail_right,
        notch_right,
        right_wing,
    ];

    for y in 0..size as i32 {
        for x in 0..size as i32 {
            if point_in_polygon(x as f32 + 0.5, y as f32 + 0.5, &poly) {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let nx = x + dx;
                        let ny = y + dy;
                        if nx >= 0
                            && ny >= 0
                            && (nx as u32) < size
                            && (ny as u32) < size
                            && !point_in_polygon(nx as f32 + 0.5, ny as f32 + 0.5, &poly)
                        {
                            put_pixel_outlined(buf, size, nx, ny, CURSOR_OUTLINE);
                        }
                    }
                }
                put_pixel_outlined(buf, size, x, y, CURSOR_FILL);
            }
        }
    }
}

fn point_in_polygon(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (xi, yi) = poly[i];
        let (xj, yj) = poly[j];
        let intersects =
            ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / ((yj - yi) + 1e-6) + xi);
        if intersects {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn draw_ibeam_cursor(buf: &mut [u8], size: u32) {
    let mid = (size / 2) as i32;
    let pad = (size / 6).max(2) as i32;
    let bar = (size / 4).max(3) as i32;
    let bot = size as i32 - pad;
    for (r, c) in [(2, CURSOR_OUTLINE), (1, CURSOR_FILL)] {
        draw_thick_segment(buf, size, (mid, pad), (mid, bot), r, c);
        draw_thick_segment(buf, size, (mid - bar, pad), (mid + bar, pad), r, c);
        draw_thick_segment(buf, size, (mid - bar, bot), (mid + bar, bot), r, c);
    }
}

fn draw_crosshair_cursor(buf: &mut [u8], size: u32) {
    let mid = (size / 2) as i32;
    let pad = (size / 8).max(2) as i32;
    let end = size as i32 - pad;
    for (r, c) in [(2, CURSOR_OUTLINE), (1, CURSOR_FILL)] {
        draw_thick_segment(buf, size, (mid, pad), (mid, end), r, c);
        draw_thick_segment(buf, size, (pad, mid), (end, mid), r, c);
    }
}

fn draw_vertical_resize_cursor(buf: &mut [u8], size: u32) {
    let mid = (size / 2) as i32;
    let pad = (size / 7).max(2) as i32;
    let head = (size / 5).max(3) as i32;
    let top = pad;
    let bot = size as i32 - pad;

    for (r, c) in [(2, CURSOR_OUTLINE), (1, CURSOR_FILL)] {
        draw_thick_segment(buf, size, (mid, top), (mid, bot), r, c);
        draw_thick_segment(buf, size, (mid, top), (mid - head, top + head), r, c);
        draw_thick_segment(buf, size, (mid, top), (mid + head, top + head), r, c);
        draw_thick_segment(buf, size, (mid, bot), (mid - head, bot - head), r, c);
        draw_thick_segment(buf, size, (mid, bot), (mid + head, bot - head), r, c);
    }
}

fn draw_horizontal_resize_cursor(buf: &mut [u8], size: u32) {
    let mid = (size / 2) as i32;
    let pad = (size / 7).max(2) as i32;
    let head = (size / 5).max(3) as i32;
    let left = pad;
    let right = size as i32 - pad;

    for (r, c) in [(2, CURSOR_OUTLINE), (1, CURSOR_FILL)] {
        draw_thick_segment(buf, size, (left, mid), (right, mid), r, c);
        draw_thick_segment(buf, size, (left, mid), (left + head, mid - head), r, c);
        draw_thick_segment(buf, size, (left, mid), (left + head, mid + head), r, c);
        draw_thick_segment(buf, size, (right, mid), (right - head, mid - head), r, c);
        draw_thick_segment(buf, size, (right, mid), (right - head, mid + head), r, c);
    }
}

fn draw_diagonal_resize_cursor(buf: &mut [u8], size: u32, nw_se: bool) {
    let pad = (size / 6).max(3) as i32;
    let head = (size / 4).max(4) as i32;
    let max = size as i32 - pad;

    let (x0, y0, x1, y1) = if nw_se {
        (pad, pad, max, max)
    } else {
        (max, pad, pad, max)
    };

    for (r, c) in [(2, CURSOR_OUTLINE), (1, CURSOR_FILL)] {
        draw_thick_segment(buf, size, (x0, y0), (x1, y1), r, c);
        if nw_se {
            draw_thick_segment(buf, size, (x0, y0), (x0 + head, y0), r, c);
            draw_thick_segment(buf, size, (x0, y0), (x0, y0 + head), r, c);
            draw_thick_segment(buf, size, (x1, y1), (x1 - head, y1), r, c);
            draw_thick_segment(buf, size, (x1, y1), (x1, y1 - head), r, c);
        } else {
            draw_thick_segment(buf, size, (x0, y0), (x0 - head, y0), r, c);
            draw_thick_segment(buf, size, (x0, y0), (x0, y0 + head), r, c);
            draw_thick_segment(buf, size, (x1, y1), (x1 + head, y1), r, c);
            draw_thick_segment(buf, size, (x1, y1), (x1, y1 - head), r, c);
        }
    }
}

fn draw_move_cursor(buf: &mut [u8], size: u32) {
    draw_vertical_resize_cursor(buf, size);
    draw_horizontal_resize_cursor(buf, size);
}

fn draw_not_allowed_cursor(buf: &mut [u8], size: u32) {
    let mid = (size / 2) as f32;
    let outer_r = (size as f32) * 0.38;
    let inner_r = (size as f32) * 0.26;
    for y in 0..size as i32 {
        for x in 0..size as i32 {
            let dx = x as f32 + 0.5 - mid;
            let dy = y as f32 + 0.5 - mid;
            let d = (dx * dx + dy * dy).sqrt();
            let on_ring = d >= inner_r && d <= outer_r;
            let on_slash = d <= outer_r && (dx - dy).abs() <= (size as f32 * 0.08).max(1.5);
            if on_ring || on_slash {
                put_pixel_outlined(buf, size, x, y, CURSOR_OUTLINE);
            } else if d >= inner_r - 1.0 && d <= outer_r + 1.0 {
                put_pixel_outlined(buf, size, x, y, CURSOR_FILL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use theme_engine::ThemeLoader;

    fn workspace_themes_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("themes")
    }

    fn load_all_preset_manifests() -> Vec<(&'static str, ThemeManifest)> {
        let dir = workspace_themes_dir();
        let files = [
            "plastik.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
            "liquid-glass.toml",
        ];
        files
            .into_iter()
            .map(|name| {
                let path = dir.join(name);
                let manifest = ThemeLoader::load_from_file(&path)
                    .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
                (name, manifest)
            })
            .collect()
    }

    #[test]
    fn ssd_titlebar_generation_across_all_four_presets_at_1x_and_1_5x() {
        let presets = load_all_preset_manifests();
        assert!(presets.len() >= 4, "expected at least 4 theme presets");

        let scale_1x = FractionalScale::from_f32(1.0);
        let scale_15x = FractionalScale::from_f32(1.5);

        for (file_name, manifest) in presets {
            let mut pipeline = CompositorRenderPipeline::new(manifest.clone(), 1920, 1080)
                .unwrap_or_else(|e| panic!("pipeline init failed for {file_name}: {e}"));

            let tex_1x = pipeline
                .get_or_render_ssd("Konqueror — Krystal", true, scale_1x, 640, 400)
                .unwrap_or_else(|e| panic!("1x render failed for {file_name}: {e}"))
                .clone();

            assert_eq!(
                tex_1x.titlebar_rgba.len(),
                (tex_1x.titlebar_width * tex_1x.titlebar_height * 4) as usize,
                "1x titlebar RGBA byte length mismatch for {file_name}"
            );
            assert_eq!(
                tex_1x.frame_rgba.len(),
                (tex_1x.frame_width * tex_1x.frame_height * 4) as usize,
                "1x frame RGBA byte length mismatch for {file_name}"
            );
            assert!(
                tex_1x.titlebar_rgba.chunks_exact(4).any(|px| px[3] > 0),
                "1x titlebar should have visible pixels for {file_name}"
            );

            let tex_15x = pipeline
                .get_or_render_ssd("Konqueror — Krystal", true, scale_15x, 640, 400)
                .unwrap_or_else(|e| panic!("1.5x render failed for {file_name}: {e}"))
                .clone();

            assert!(
                tex_15x.titlebar_width > tex_1x.titlebar_width,
                "1.5x titlebar width should exceed 1.0x for {file_name}"
            );
            assert!(
                tex_15x.titlebar_height > tex_1x.titlebar_height,
                "1.5x titlebar height should exceed 1.0x for {file_name}"
            );
            assert_eq!(
                tex_15x.titlebar_rgba.len(),
                (tex_15x.titlebar_width * tex_15x.titlebar_height * 4) as usize,
                "1.5x titlebar RGBA byte length mismatch for {file_name}"
            );

            // Cache hit verification: same parameters should not grow the cache.
            let len_before = pipeline.ssd_cache_len();
            let _cached = pipeline
                .get_or_render_ssd("Konqueror — Krystal", true, scale_15x, 640, 400)
                .expect("cached lookup");
            assert_eq!(pipeline.ssd_cache_len(), len_before);

            // Inactive state should produce a distinct cache entry.
            let tex_inactive = pipeline
                .get_or_render_ssd("Konqueror — Krystal", false, scale_1x, 640, 400)
                .expect("inactive render");
            assert_ne!(tex_inactive.titlebar_rgba, tex_1x.titlebar_rgba);
            assert_eq!(pipeline.ssd_cache_len(), 3);
        }
    }

    #[test]
    fn kawase_pass_scheduler_integrates_blur_and_passthrough_presets() {
        let presets = load_all_preset_manifests();

        for (file_name, manifest) in presets {
            let mut pipeline = CompositorRenderPipeline::new(manifest.clone(), 1920, 1080)
                .unwrap_or_else(|e| panic!("pipeline init failed for {file_name}: {e}"));
            let sched = pipeline.blur_scheduler();

            if manifest.blur.enabled {
                assert!(
                    !sched.is_passthrough(),
                    "blur should be active for {file_name}"
                );
                let expected_passes = pipeline.blur_pipeline().effective_passes() as usize * 2 + 1;
                assert_eq!(sched.passes().len(), expected_passes);
                assert_eq!(
                    sched.passes().last().map(|p| p.shader),
                    Some(KawaseShaderKind::GlassComposite)
                );
                for pass in sched.passes() {
                    assert!(pass.src_slot < sched.slots().len());
                    assert!(pass.dst_slot < sched.slots().len());
                }
            } else {
                assert!(
                    sched.is_passthrough(),
                    "blur should be passthrough for {file_name}"
                );
                assert!(sched.passes().is_empty());
            }

            pipeline
                .resize_viewport(2560, 1440)
                .expect("resize blur viewport");
            assert_eq!(
                pipeline.blur_scheduler().viewport(),
                FboSize {
                    width: 2560,
                    height: 1440
                }
            );
        }
    }

    #[test]
    fn cursor_theme_manager_generates_and_caches_pointer_and_resize_buffers() {
        let mut manager = CursorThemeManager::new(24);
        let scale_1x = FractionalScale::from_f32(1.0);
        let scale_15x = FractionalScale::from_f32(1.5);

        let default_1x = manager
            .get_wp_shape(WpCursorShape::Default, scale_1x)
            .clone();
        assert_eq!(default_1x.width, 24);
        assert_eq!(default_1x.height, 24);
        assert_eq!(default_1x.rgba.len(), 24 * 24 * 4);
        assert!(default_1x.rgba.chunks_exact(4).any(|px| px[3] > 0));

        let default_15x = manager
            .get_wp_shape(WpCursorShape::Default, scale_15x)
            .clone();
        assert_eq!(default_15x.width, 36);
        assert_eq!(default_15x.height, 36);
        assert_eq!(default_15x.rgba.len(), 36 * 36 * 4);

        let resize_shapes = [
            cursor_shape_from_resize_edge(ResizeEdge::Top),
            cursor_shape_from_resize_edge(ResizeEdge::Bottom),
            cursor_shape_from_resize_edge(ResizeEdge::Left),
            cursor_shape_from_resize_edge(ResizeEdge::Right),
            cursor_shape_from_resize_edge(ResizeEdge::TopLeft),
            cursor_shape_from_resize_edge(ResizeEdge::TopRight),
            cursor_shape_from_resize_edge(ResizeEdge::BottomLeft),
            cursor_shape_from_resize_edge(ResizeEdge::BottomRight),
            cursor_shape_from_hit_target(SsdHitTarget::CloseButton),
            cursor_shape_from_wp(WpCursorShape::Text),
            cursor_shape_from_wp(WpCursorShape::Move),
            cursor_shape_from_wp(WpCursorShape::NotAllowed),
        ];

        for shape in resize_shapes {
            let buf = manager.get_or_load(shape, scale_1x);
            assert_eq!(buf.width, 24);
            assert_eq!(buf.height, 24);
            assert!(buf.rgba.chunks_exact(4).any(|px| px[3] > 0));
            assert!(buf.hotspot_x >= 0 && buf.hotspot_x < buf.width as i32);
            assert!(buf.hotspot_y >= 0 && buf.hotspot_y < buf.height as i32);
        }

        let cached_count = manager.cache_len();
        let _ = manager.get_wp_shape(WpCursorShape::Default, scale_1x);
        assert_eq!(manager.cache_len(), cached_count);
    }

    #[test]
    fn ssd_sdf_shaders_are_valid_gles_100() {
        for (name, src, reqs) in [
            (
                "SSD_SDF_VERT",
                SSD_SDF_VERT,
                &[
                    "#version 100",
                    "attribute vec2 a_pos",
                    "attribute vec2 a_uv",
                    "gl_Position",
                ][..],
            ),
            (
                "SSD_SDF_FRAG",
                SSD_SDF_FRAG,
                &[
                    "#version 100",
                    "precision mediump float;",
                    "u_corner_radius",
                    "u_border_width",
                    "u_shadow_radius",
                    "u_bevel_highlight",
                    "u_bevel_shadow",
                    "gl_FragColor",
                ][..],
            ),
        ] {
            assert!(src.contains("void main()"), "{name} missing main");
            assert_eq!(
                src.chars().filter(|&c| c == '{').count(),
                src.chars().filter(|&c| c == '}').count(),
                "{name} unbalanced braces"
            );
            for sym in reqs {
                assert!(src.contains(sym), "{name} missing `{sym}`");
            }
        }
    }

    #[test]
    fn ssd_cache_enforces_lru_limit_for_dynamic_titles() {
        let manifest = ThemeManifest::plastik_2026();
        let mut pipeline =
            CompositorRenderPipeline::new(manifest, 1280, 720).expect("pipeline init");
        let scale = FractionalScale::from_f32(1.0);

        for i in 0..MAX_SSD_CACHE_ENTRIES {
            let title = format!("Window #{i}");
            pipeline
                .get_or_render_ssd(&title, true, scale, 320, 200)
                .expect("render ssd");
        }
        assert_eq!(pipeline.ssd_cache_len(), MAX_SSD_CACHE_ENTRIES);

        // Touch Window #0 so Window #1 becomes the least recently used entry.
        pipeline
            .get_or_render_ssd("Window #0", true, scale, 320, 200)
            .expect("touch window 0");

        // Inserting one more dynamic title must evict Window #1 and keep Window #0.
        pipeline
            .get_or_render_ssd("Window #Overflow", true, scale, 320, 200)
            .expect("render overflow window");
        assert_eq!(pipeline.ssd_cache_len(), MAX_SSD_CACHE_ENTRIES);

        let rev = pipeline.theme_revision();
        let key_0 = SsdTextureKey {
            title: "Window #0".to_string(),
            active: true,
            scale_120: scale.to_wp_fractional(),
            logical_width: 320,
            logical_height: 200,
            theme_revision: rev,
        };
        let key_1 = SsdTextureKey {
            title: "Window #1".to_string(),
            active: true,
            scale_120: scale.to_wp_fractional(),
            logical_width: 320,
            logical_height: 200,
            theme_revision: rev,
        };
        assert!(pipeline.ssd_cache.contains_key(&key_0));
        assert!(!pipeline.ssd_cache.contains_key(&key_1));
    }
}
