//! Dual Kawase Blur shaders, FBO mip-chain planning, and glass compositing.
//!
//! All blur parameters (`enabled`, `passes`, `offset`, `opacity`) and glass tint
//! colors are sourced from `theme_engine::BlurConfig` and `ThemeManifest` tokens.

use std::fmt;

use theme_engine::BlurConfig;

/// Minimum number of downsample/upsample pass pairs when blur is enabled.
pub const MIN_PASSES: u32 = 1;

/// Maximum number of downsample/upsample pass pairs to cap GPU fill-rate cost.
pub const MAX_PASSES: u32 = 8;

/// Minimum texel offset multiplier for Kawase sampling.
pub const MIN_OFFSET: f32 = 0.0;

/// Maximum texel offset multiplier for Kawase sampling.
pub const MAX_OFFSET: f32 = 16.0;

/// OpenGL ES 2.0 / 3.0 compatible passthrough vertex shader for full-screen quads.
pub const PASSTHROUGH_VERT: &str = r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
varying vec2 v_uv;

void main() {
    v_uv = a_uv;
    gl_Position = vec4(a_pos, 0.0, 1.0);
}
"#;

/// Dual Kawase 5-tap downsample fragment shader (OpenGL ES 2.0 / 3.0).
///
/// Samples the center texel (weight 4) and 4 diagonal corners (weight 1 each)
/// scaled by `u_halfpixel * u_offset`.
pub const KAWASE_DOWNSAMPLE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform vec2 u_halfpixel;
uniform float u_offset;
varying vec2 v_uv;

void main() {
    vec2 off = u_halfpixel * u_offset;
    vec4 sum = texture2D(u_tex, v_uv) * 4.0;
    sum += texture2D(u_tex, v_uv - off);
    sum += texture2D(u_tex, v_uv + off);
    sum += texture2D(u_tex, v_uv + vec2(off.x, -off.y));
    sum += texture2D(u_tex, v_uv - vec2(off.x, -off.y));
    gl_FragColor = sum / 8.0;
}
"#;

/// Dual Kawase 8-tap tent upsample fragment shader (OpenGL ES 2.0 / 3.0).
///
/// Samples 4 cardinal neighbors at `2.0 * off` (weight 1 each) and 4 diagonal
/// neighbors at `off` (weight 2 each), normalized by 12.0.
pub const KAWASE_UPSAMPLE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform vec2 u_halfpixel;
uniform float u_offset;
varying vec2 v_uv;

void main() {
    vec2 off = u_halfpixel * u_offset;
    vec4 sum = texture2D(u_tex, v_uv + vec2(-off.x * 2.0, 0.0));
    sum += texture2D(u_tex, v_uv + vec2(-off.x, off.y)) * 2.0;
    sum += texture2D(u_tex, v_uv + vec2(0.0, off.y * 2.0));
    sum += texture2D(u_tex, v_uv + vec2(off.x, off.y)) * 2.0;
    sum += texture2D(u_tex, v_uv + vec2(off.x * 2.0, 0.0));
    sum += texture2D(u_tex, v_uv + vec2(off.x, -off.y)) * 2.0;
    sum += texture2D(u_tex, v_uv + vec2(0.0, -off.y * 2.0));
    sum += texture2D(u_tex, v_uv + vec2(-off.x, -off.y)) * 2.0;
    gl_FragColor = sum / 12.0;
}
"#;

/// Alpha translucency glass compositing fragment shader (OpenGL ES 2.0 / 3.0).
///
/// Blends the blurred backdrop (`u_blur_tex`) with a theme-provided tint color
/// (`u_tint_color`) and outputs the final surface with `u_opacity` from `BlurConfig`.
pub const GLASS_COMPOSITE_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_blur_tex;
uniform vec4 u_tint_color;
uniform float u_opacity;
varying vec2 v_uv;

void main() {
    vec4 blurred = texture2D(u_blur_tex, v_uv);
    float alpha = clamp(u_opacity, 0.0, 1.0);
    vec3 tinted = mix(blurred.rgb, u_tint_color.rgb, u_tint_color.a);
    gl_FragColor = vec4(tinted, alpha);
}
"#;

/// Errors returned when constructing or validating a `DualKawasePipeline`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlurError {
    /// Physical viewport width or height was zero.
    InvalidViewport { width: u32, height: u32 },
    /// A shader source failed structural or uniform validation.
    InvalidShader { name: &'static str, reason: String },
}

impl fmt::Display for BlurError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidViewport { width, height } => {
                write!(f, "invalid physical viewport dimensions: {width}x{height}")
            }
            Self::InvalidShader { name, reason } => {
                write!(f, "invalid GLSL shader `{name}`: {reason}")
            }
        }
    }
}

impl std::error::Error for BlurError {}

/// Physical pixel dimensions of a framebuffer object (FBO) in the mip/ping-pong chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FboSize {
    pub width: u32,
    pub height: u32,
}

impl FboSize {
    /// Computes the half-texel step `[0.5 / width, 0.5 / height]` for Kawase sampling.
    #[must_use]
    pub fn halfpixel(self) -> [f32; 2] {
        [0.5 / self.width as f32, 0.5 / self.height as f32]
    }

    /// Computes the next downscaled mip level `(max(1, width / 2), max(1, height / 2))`.
    #[must_use]
    pub fn downscale(self) -> Self {
        Self {
            width: (self.width / 2).max(1),
            height: (self.height / 2).max(1),
        }
    }
}

/// Direction of a single Dual Kawase render pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlurPassKind {
    Downsample,
    Upsample,
}

/// A single scheduled render pass in the Dual Kawase FBO chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlurPass {
    pub kind: BlurPassKind,
    /// Mip level index of the smaller FBO involved in this pass (`1..=passes`).
    pub level: u32,
    pub src_size: FboSize,
    pub dst_size: FboSize,
    pub halfpixel: [f32; 2],
    pub offset: f32,
}

/// Dual Kawase blur pipeline configuration and pass schedule.
#[derive(Debug, Clone, PartialEq)]
pub struct DualKawasePipeline {
    viewport: FboSize,
    enabled: bool,
    effective_passes: u32,
    offset: f32,
    opacity: f32,
    fbo_chain: Vec<FboSize>,
    passes: Vec<BlurPass>,
}

impl DualKawasePipeline {
    /// Builds a `DualKawasePipeline` for the given physical viewport and `BlurConfig`.
    ///
    /// Validates all built-in GLSL shader sources and clamps `passes`, `offset`,
    /// and `opacity` to safe hardware bounds. When `config.enabled` is `false`,
    /// the pipeline enters passthrough mode with zero blur passes.
    pub fn new(
        viewport_width: u32,
        viewport_height: u32,
        config: BlurConfig,
    ) -> Result<Self, BlurError> {
        if viewport_width == 0 || viewport_height == 0 {
            return Err(BlurError::InvalidViewport {
                width: viewport_width,
                height: viewport_height,
            });
        }

        validate_shader_sources()?;

        let viewport = FboSize {
            width: viewport_width,
            height: viewport_height,
        };
        let opacity = config.opacity.clamp(0.0, 1.0);

        if !config.enabled {
            return Ok(Self {
                viewport,
                enabled: false,
                effective_passes: 0,
                offset: 0.0,
                opacity,
                fbo_chain: vec![viewport],
                passes: Vec::new(),
            });
        }

        let effective_passes = config.passes.clamp(MIN_PASSES, MAX_PASSES);
        let offset = config.offset.clamp(MIN_OFFSET, MAX_OFFSET);

        let mut fbo_chain = Vec::with_capacity(effective_passes as usize + 1);
        fbo_chain.push(viewport);
        for _ in 0..effective_passes {
            let next = fbo_chain
                .last()
                .copied()
                .expect("fbo_chain initialized with viewport")
                .downscale();
            fbo_chain.push(next);
        }

        let mut passes = Vec::with_capacity(effective_passes as usize * 2);

        for level in 1..=effective_passes {
            let src_size = fbo_chain[level as usize - 1];
            let dst_size = fbo_chain[level as usize];
            passes.push(BlurPass {
                kind: BlurPassKind::Downsample,
                level,
                src_size,
                dst_size,
                halfpixel: src_size.halfpixel(),
                offset,
            });
        }

        for level in (1..=effective_passes).rev() {
            let src_size = fbo_chain[level as usize];
            let dst_size = fbo_chain[level as usize - 1];
            passes.push(BlurPass {
                kind: BlurPassKind::Upsample,
                level,
                src_size,
                dst_size,
                halfpixel: src_size.halfpixel(),
                offset,
            });
        }

        Ok(Self {
            viewport,
            enabled: true,
            effective_passes,
            offset,
            opacity,
            fbo_chain,
            passes,
        })
    }

    /// Returns `true` when blur is disabled and surfaces should composite directly.
    #[must_use]
    pub fn is_passthrough(&self) -> bool {
        !self.enabled
    }

    /// Returns the physical viewport dimensions.
    #[must_use]
    pub fn viewport(&self) -> FboSize {
        self.viewport
    }

    /// Returns the clamped number of downsample/upsample pass pairs (`0` in passthrough mode).
    #[must_use]
    pub fn effective_passes(&self) -> u32 {
        self.effective_passes
    }

    /// Returns the clamped Kawase texel offset multiplier.
    #[must_use]
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Returns the clamped glass composite opacity (`0.0..=1.0`).
    #[must_use]
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Returns the FBO mip/ping-pong chain from level `0` (viewport) to `effective_passes`.
    #[must_use]
    pub fn fbo_chain(&self) -> &[FboSize] {
        &self.fbo_chain
    }

    /// Returns the ordered sequence of downsample and upsample passes.
    #[must_use]
    pub fn passes(&self) -> &[BlurPass] {
        &self.passes
    }
}

/// Validates all built-in OpenGL ES 2/3 GLSL shader sources.
pub fn validate_shader_sources() -> Result<(), BlurError> {
    validate_shader(
        "PASSTHROUGH_VERT",
        PASSTHROUGH_VERT,
        "gl_Position",
        &["a_pos", "a_uv", "v_uv"],
    )?;
    validate_shader(
        "KAWASE_DOWNSAMPLE_FRAG",
        KAWASE_DOWNSAMPLE_FRAG,
        "gl_FragColor",
        &["u_tex", "u_halfpixel", "u_offset", "v_uv"],
    )?;
    validate_shader(
        "KAWASE_UPSAMPLE_FRAG",
        KAWASE_UPSAMPLE_FRAG,
        "gl_FragColor",
        &["u_tex", "u_halfpixel", "u_offset", "v_uv"],
    )?;
    validate_shader(
        "GLASS_COMPOSITE_FRAG",
        GLASS_COMPOSITE_FRAG,
        "gl_FragColor",
        &["u_blur_tex", "u_tint_color", "u_opacity", "v_uv"],
    )?;
    Ok(())
}

fn validate_shader(
    name: &'static str,
    source: &str,
    required_output: &str,
    required_symbols: &[&str],
) -> Result<(), BlurError> {
    if source.trim().is_empty() {
        return Err(BlurError::InvalidShader {
            name,
            reason: "shader source is empty".to_string(),
        });
    }
    if !source.contains("#version 100") {
        return Err(BlurError::InvalidShader {
            name,
            reason: "missing OpenGL ES `#version 100` directive".to_string(),
        });
    }
    if !source.contains("void main()") {
        return Err(BlurError::InvalidShader {
            name,
            reason: "missing `void main()` entry point".to_string(),
        });
    }
    if !source.contains(required_output) {
        return Err(BlurError::InvalidShader {
            name,
            reason: format!("missing required output `{required_output}`"),
        });
    }
    for symbol in required_symbols {
        if !source.contains(symbol) {
            return Err(BlurError::InvalidShader {
                name,
                reason: format!("missing required symbol `{symbol}`"),
            });
        }
    }

    let open_braces = source.chars().filter(|&c| c == '{').count();
    let close_braces = source.chars().filter(|&c| c == '}').count();
    if open_braces != close_braces {
        return Err(BlurError::InvalidShader {
            name,
            reason: format!("unbalanced braces: {open_braces} `{{` vs {close_braces} `}}`"),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shader_sources_validate_cleanly() {
        validate_shader_sources().expect("all built-in GLSL ES shaders should be valid");
        assert!(KAWASE_DOWNSAMPLE_FRAG.contains("sum / 8.0"));
        assert!(KAWASE_UPSAMPLE_FRAG.contains("sum / 12.0"));
        assert!(GLASS_COMPOSITE_FRAG.contains("u_opacity"));
        assert!(PASSTHROUGH_VERT.contains("gl_Position"));
    }

    #[test]
    fn pass_count_bounds_are_enforced() {
        let zero_passes = BlurConfig {
            enabled: true,
            passes: 0,
            offset: 2.5,
            opacity: 0.85,
        };
        let min_pipeline = DualKawasePipeline::new(1920, 1080, zero_passes).unwrap();
        assert_eq!(min_pipeline.effective_passes(), MIN_PASSES);
        assert_eq!(min_pipeline.passes().len(), (MIN_PASSES * 2) as usize);

        let excessive_passes = BlurConfig {
            enabled: true,
            passes: 99,
            offset: 32.0,
            opacity: 1.5,
        };
        let max_pipeline = DualKawasePipeline::new(1920, 1080, excessive_passes).unwrap();
        assert_eq!(max_pipeline.effective_passes(), MAX_PASSES);
        assert_eq!(max_pipeline.passes().len(), (MAX_PASSES * 2) as usize);
        assert!((max_pipeline.offset() - MAX_OFFSET).abs() < f32::EPSILON);
        assert!((max_pipeline.opacity() - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn fbo_dimensions_1080p_downscale_and_upscale() {
        let config = BlurConfig {
            enabled: true,
            passes: 3,
            offset: 3.0,
            opacity: 0.88,
        };
        let pipeline = DualKawasePipeline::new(1920, 1080, config).unwrap();

        assert_eq!(
            pipeline.fbo_chain(),
            &[
                FboSize {
                    width: 1920,
                    height: 1080
                },
                FboSize {
                    width: 960,
                    height: 540
                },
                FboSize {
                    width: 480,
                    height: 270
                },
                FboSize {
                    width: 240,
                    height: 135
                },
            ]
        );

        let passes = pipeline.passes();
        assert_eq!(passes.len(), 6);

        // Downsample 0..3
        assert_eq!(passes[0].kind, BlurPassKind::Downsample);
        assert_eq!(
            passes[0].dst_size,
            FboSize {
                width: 960,
                height: 540
            }
        );
        assert_eq!(passes[2].kind, BlurPassKind::Downsample);
        assert_eq!(
            passes[2].dst_size,
            FboSize {
                width: 240,
                height: 135
            }
        );

        // Upsample 3..6 returns to full 1080p viewport
        assert_eq!(passes[3].kind, BlurPassKind::Upsample);
        assert_eq!(
            passes[3].src_size,
            FboSize {
                width: 240,
                height: 135
            }
        );
        assert_eq!(
            passes[3].dst_size,
            FboSize {
                width: 480,
                height: 270
            }
        );
        assert_eq!(passes[5].kind, BlurPassKind::Upsample);
        assert_eq!(
            passes[5].dst_size,
            FboSize {
                width: 1920,
                height: 1080
            }
        );
    }

    #[test]
    fn fbo_dimensions_4k_downscale_and_upscale() {
        let config = BlurConfig {
            enabled: true,
            passes: 4,
            offset: 3.0,
            opacity: 0.90,
        };
        let pipeline = DualKawasePipeline::new(3840, 2160, config).unwrap();

        assert_eq!(
            pipeline.fbo_chain(),
            &[
                FboSize {
                    width: 3840,
                    height: 2160
                },
                FboSize {
                    width: 1920,
                    height: 1080
                },
                FboSize {
                    width: 960,
                    height: 540
                },
                FboSize {
                    width: 480,
                    height: 270
                },
                FboSize {
                    width: 240,
                    height: 135
                },
            ]
        );

        let passes = pipeline.passes();
        assert_eq!(passes.len(), 8);
        assert_eq!(passes.first().unwrap().kind, BlurPassKind::Downsample);
        assert_eq!(
            passes.last().unwrap().dst_size,
            FboSize {
                width: 3840,
                height: 2160
            }
        );
    }

    #[test]
    fn disabled_blur_passthrough_for_plastik() {
        let plastik_blur = BlurConfig {
            enabled: false,
            passes: 2,
            offset: 3.0,
            opacity: 1.0,
        };
        let pipeline = DualKawasePipeline::new(1920, 1080, plastik_blur).unwrap();

        assert!(pipeline.is_passthrough());
        assert_eq!(pipeline.effective_passes(), 0);
        assert!(pipeline.passes().is_empty());
        assert_eq!(
            pipeline.fbo_chain(),
            &[FboSize {
                width: 1920,
                height: 1080
            }]
        );
    }

    #[test]
    fn zero_viewport_returns_error() {
        let err = DualKawasePipeline::new(0, 1080, BlurConfig::default()).unwrap_err();
        assert_eq!(
            err,
            BlurError::InvalidViewport {
                width: 0,
                height: 1080
            }
        );
    }
}
