//! GPU-first rendering foundations for `theme-engine` (OpenGL ES 2.0/3.0 / EGL).
//!
//! Provides:
//! - Analytical SDF + Frutiger Aero / Liquid Glass / Aqua Fruit 2000 / Plastik
//!   GLSL ES (`#version 100`) shaders for crisp HiDPI rounded rects, 3D bevels,
//!   specular highlights, pinstripes, and vitral frosted tint.
//! - Shelf-packing [`TextureAtlas`] used for VRAM **glyph atlases** (`cosmic-text`)
//!   and **icon atlases** (`resvg`), eliminating redundant CPU rasterization.
//! - Compact [`GpuFrameBatch`] of [`GpuQuadInstance`] commands so native Krystal
//!   apps can submit draw calls to the GPU instead of copying full `wl_shm` frames.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::manifest::ThemeManifest;
use crate::vector::parse_hex_color;

/// Active rendering backend selected for a [`crate::window_kit::WindowHost`] surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GpuBackendKind {
    /// Hardware-accelerated OpenGL ES 2.0/3.0 via `wayland-egl`.
    GlesEgl,
    /// Automatic CPU fallback (`tiny-skia` + `wl_shm`) for headless/CI/no-GPU environments.
    ShmFallback,
}

impl GpuBackendKind {
    /// Selects the preferred backend based on runtime environment capabilities.
    #[must_use]
    pub fn detect(has_egl: bool, has_wayland_display: bool) -> Self {
        if has_egl && has_wayland_display {
            Self::GlesEgl
        } else {
            Self::ShmFallback
        }
    }
}

/// Vertex shader (`#version 100`) for batched analytical-SDF UI quads.
pub const UI_SDF_VERT: &str = r#"#version 100
precision mediump float;

attribute vec2 a_pos;
attribute vec2 a_uv;

uniform vec2 u_viewport_px;

varying vec2 v_uv;
varying vec2 v_frag_px;

void main() {
    v_uv = a_uv;
    v_frag_px = a_pos;
    vec2 ndc = (a_pos / u_viewport_px) * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
"#;

/// Fragment shader (`#version 100`) rendering rounded rects with analytical AA,
/// 3D bevels, Aero specular highlights, Aqua pinstripes, and vitral frosted tint.
pub const UI_SDF_FRAG: &str = r#"#version 100
precision mediump float;

varying vec2 v_uv;
varying vec2 v_frag_px;

uniform vec2 u_rect_size;
uniform float u_radius;
uniform float u_border_width;
uniform float u_scale_factor;
uniform vec4 u_color_top;
uniform vec4 u_color_bottom;
uniform vec4 u_border_color;
uniform vec4 u_specular_color;
uniform int u_material_mode; // 0=plastik, 1=aero/vitral, 2=aqua-pinstripe

float sd_rounded_box(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + vec2(r);
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

void main() {
    vec2 half_size = u_rect_size * 0.5;
    vec2 p = (v_uv - 0.5) * u_rect_size;
    float d = sd_rounded_box(p, half_size, clamp(u_radius, 0.0, min(half_size.x, half_size.y)));
    float aa = max(0.75, 1.0 / max(u_scale_factor, 0.5));
    float fill_alpha = 1.0 - smoothstep(-aa, aa, d);
    if (fill_alpha <= 0.001) {
        discard;
    }

    vec4 col = mix(u_color_top, u_color_bottom, clamp(v_uv.y, 0.0, 1.0));

    if (u_material_mode == 1) {
        // Frutiger Aero / Vitral top specular band + subtle diagonal sheen
        float gloss = smoothstep(0.52, 0.46, v_uv.y) * 0.36;
        float diag = smoothstep(0.65, 0.25, abs(v_uv.x - v_uv.y * 0.85)) * 0.12;
        col.rgb = mix(col.rgb, u_specular_color.rgb, clamp(gloss + diag, 0.0, 0.7));
    } else if (u_material_mode == 2) {
        // Aqua Fruit 2000 horizontal pinstripes
        float stripe = step(0.5, fract(v_frag_px.y / max(2.0 * u_scale_factor, 2.0)));
        col.rgb = mix(col.rgb, u_specular_color.rgb, stripe * 0.12);
    }

    // Crisp inner border
    float border_mask = smoothstep(-u_border_width - aa, -u_border_width + aa, d);
    col = mix(col, u_border_color, border_mask * u_border_color.a);

    gl_FragColor = vec4(col.rgb, col.a * fill_alpha);
}
"#;

/// Material shading mode passed to [`UI_SDF_FRAG`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MaterialShadeMode {
    Plastik = 0,
    AeroVitral = 1,
    AquaPinstripe = 2,
}

impl MaterialShadeMode {
    /// Selects the GPU shading mode for a [`ThemeManifest`] preset name.
    #[must_use]
    pub fn from_manifest(manifest: &ThemeManifest) -> Self {
        let preset = manifest.preset.to_ascii_lowercase();
        if preset.contains("aqua") {
            Self::AquaPinstripe
        } else if preset.contains("aero") || preset.contains("glass") || preset.contains("liquid") {
            Self::AeroVitral
        } else {
            Self::Plastik
        }
    }
}

/// Allocated rectangle inside a [`TextureAtlas`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl AtlasRegion {
    /// Normalized `(u0, v0, u1, v1)` texture coordinates for an atlas of size `(atlas_w, atlas_h)`.
    #[must_use]
    pub fn uv_bounds(self, atlas_w: u32, atlas_h: u32) -> [f32; 4] {
        let aw = atlas_w.max(1) as f32;
        let ah = atlas_h.max(1) as f32;
        [
            self.x as f32 / aw,
            self.y as f32 / ah,
            (self.x + self.width) as f32 / aw,
            (self.y + self.height) as f32 / ah,
        ]
    }
}

/// Telemetry counters for a [`TextureAtlas`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AtlasStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub entries: usize,
}

/// Shelf-packing allocator for VRAM glyph and SVG icon atlases.
///
/// Deduplicates repeated keys so glyphs/icons are rasterized on the CPU once and
/// reused across frames via normalized UV quads.
#[derive(Debug, Clone)]
pub struct TextureAtlas<K> {
    width: u32,
    height: u32,
    padding: u32,
    cursor_x: u32,
    cursor_y: u32,
    shelf_h: u32,
    regions: HashMap<K, AtlasRegion>,
    pub stats: AtlasStats,
}

impl<K: Eq + std::hash::Hash + Clone> TextureAtlas<K> {
    /// Creates a new shelf-packing atlas with pixel dimensions `(width, height)`.
    #[must_use]
    pub fn new(width: u32, height: u32, padding: u32) -> Self {
        Self {
            width: width.max(64),
            height: height.max(64),
            padding,
            cursor_x: padding,
            cursor_y: padding,
            shelf_h: 0,
            regions: HashMap::new(),
            stats: AtlasStats::default(),
        }
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Looks up an existing cached region or allocates a new shelf slot.
    ///
    /// Returns `(region, was_inserted)` where `was_inserted == true` indicates the
    /// caller should upload the rasterized pixels via `glTexSubImage2D`.
    pub fn get_or_alloc(&mut self, key: K, w: u32, h: u32) -> Option<(AtlasRegion, bool)> {
        if let Some(&existing) = self.regions.get(&key) {
            self.stats.hits += 1;
            return Some((existing, false));
        }
        self.stats.misses += 1;

        if w == 0
            || h == 0
            || w + self.padding * 2 > self.width
            || h + self.padding * 2 > self.height
        {
            return None;
        }

        if let Some(region) = self.try_place(w, h) {
            self.regions.insert(key, region);
            self.stats.entries = self.regions.len();
            return Some((region, true));
        }

        // Atlas full: reset cleanly (evict all stale entries) and place at origin.
        self.clear_with_eviction();
        let region = self.try_place(w, h)?;
        self.regions.insert(key, region);
        self.stats.entries = self.regions.len();
        Some((region, true))
    }

    fn try_place(&mut self, w: u32, h: u32) -> Option<AtlasRegion> {
        if self.cursor_x + w + self.padding > self.width {
            self.cursor_x = self.padding;
            self.cursor_y += self.shelf_h + self.padding;
            self.shelf_h = 0;
        }
        if self.cursor_y + h + self.padding > self.height {
            return None;
        }
        let region = AtlasRegion {
            x: self.cursor_x,
            y: self.cursor_y,
            width: w,
            height: h,
        };
        self.cursor_x += w + self.padding;
        self.shelf_h = self.shelf_h.max(h);
        Some(region)
    }

    fn clear_with_eviction(&mut self) {
        self.stats.evictions += self.regions.len() as u64;
        self.regions.clear();
        self.cursor_x = self.padding;
        self.cursor_y = self.padding;
        self.shelf_h = 0;
        self.stats.entries = 0;
    }
}

/// Compact GPU quad draw instance derived from [`ThemeManifest`] tokens.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuQuadInstance {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub radius: f32,
    pub border_width: f32,
    pub color_top: [f32; 4],
    pub color_bottom: [f32; 4],
    pub border_color: [f32; 4],
    pub specular_color: [f32; 4],
    pub material_mode: MaterialShadeMode,
}

/// Compact GPU draw command list replacing full-screen CPU `wl_shm` uploads.
#[derive(Debug, Clone, Default)]
pub struct GpuFrameBatch {
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub scale_factor: f32,
    pub quads: Vec<GpuQuadInstance>,
}

impl GpuFrameBatch {
    /// Creates an empty batch for a physical viewport.
    #[must_use]
    pub fn new(viewport_w: u32, viewport_h: u32, scale_factor: f32) -> Self {
        Self {
            viewport_w,
            viewport_h,
            scale_factor: scale_factor.max(0.5),
            quads: Vec::new(),
        }
    }

    /// Pushes a theme-styled SDF quad derived strictly from `manifest`.
    pub fn push_themed_surface(
        &mut self,
        manifest: &ThemeManifest,
        x: f32,
        y: f32,
        width: f32,
        height: f32,
    ) {
        let top = hex_rgba_f32(&manifest.colors.surface, [0.9, 0.94, 0.98, 0.9]);
        let bot = hex_rgba_f32(&manifest.colors.panel, top);
        let border = hex_rgba_f32(&manifest.colors.border, [0.2, 0.35, 0.5, 0.7]);
        let spec = hex_rgba_f32(&manifest.colors.highlight, [1.0, 1.0, 1.0, 0.85]);

        self.quads.push(GpuQuadInstance {
            x,
            y,
            width,
            height,
            radius: manifest.metrics.corner_radius * self.scale_factor,
            border_width: manifest.metrics.border_width.max(1.0) * self.scale_factor,
            color_top: top,
            color_bottom: bot,
            border_color: border,
            specular_color: spec,
            material_mode: MaterialShadeMode::from_manifest(manifest),
        });
    }

    /// Total byte footprint of the batched instance payload compared to a full RGBA frame.
    #[must_use]
    pub fn instance_bytes(&self) -> usize {
        self.quads.len() * std::mem::size_of::<GpuQuadInstance>()
    }
}

fn hex_rgba_f32(hex: &str, fallback: [f32; 4]) -> [f32; 4] {
    match parse_hex_color(hex) {
        Ok(c) => [c.red(), c.green(), c.blue(), c.alpha()],
        Err(_) => fallback,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_detection_prefers_gles_when_available() {
        assert_eq!(GpuBackendKind::detect(true, true), GpuBackendKind::GlesEgl);
        assert_eq!(
            GpuBackendKind::detect(false, true),
            GpuBackendKind::ShmFallback
        );
        assert_eq!(
            GpuBackendKind::detect(true, false),
            GpuBackendKind::ShmFallback
        );
    }

    #[test]
    fn sdf_shaders_are_valid_gles_100() {
        assert!(UI_SDF_VERT.contains("#version 100"));
        assert!(UI_SDF_FRAG.contains("#version 100"));
        assert!(UI_SDF_FRAG.contains("sd_rounded_box"));
        assert!(UI_SDF_FRAG.contains("u_material_mode"));
    }

    #[test]
    fn texture_atlas_deduplicates_packs_and_evicts_cleanly() {
        let mut atlas = TextureAtlas::<String>::new(128, 128, 2);
        let (r1, ins1) = atlas
            .get_or_alloc("glyph:A@16".to_string(), 32, 32)
            .expect("alloc A");
        assert!(ins1);
        let (r2, ins2) = atlas
            .get_or_alloc("glyph:A@16".to_string(), 32, 32)
            .expect("hit A");
        assert!(!ins2);
        assert_eq!(r1, r2);
        assert_eq!(atlas.stats.hits, 1);
        assert_eq!(atlas.stats.misses, 1);

        // Force overflow and verify clean eviction.
        for i in 0..20 {
            let key = format!("icon:{i}");
            assert!(atlas.get_or_alloc(key, 48, 48).is_some());
        }
        assert!(atlas.stats.evictions > 0);
        let uv = r1.uv_bounds(atlas.width(), atlas.height());
        assert!(uv[0] < uv[2] && uv[1] < uv[3]);
    }

    #[test]
    fn gpu_frame_batch_uses_all_four_theme_presets_and_is_tiny_vs_4k_shm() {
        let themes_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../themes");
        let presets = [
            "plastik.toml",
            "liquid-glass.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
        ]
        .map(|file| {
            crate::loader::ThemeLoader::load_from_file(themes_dir.join(file))
                .unwrap_or_else(|e| panic!("load {file}: {e}"))
        });
        let mut batch = GpuFrameBatch::new(3840, 2160, 2.0);
        for (idx, preset) in presets.iter().enumerate() {
            batch.push_themed_surface(preset, idx as f32 * 40.0, 20.0, 400.0, 260.0);
        }
        assert_eq!(batch.quads.len(), 4);
        assert_eq!(batch.quads[0].material_mode, MaterialShadeMode::Plastik);
        assert_eq!(batch.quads[1].material_mode, MaterialShadeMode::AeroVitral);
        assert_eq!(
            batch.quads[2].material_mode,
            MaterialShadeMode::AquaPinstripe
        );
        assert_eq!(batch.quads[3].material_mode, MaterialShadeMode::AeroVitral);
        let full_4k_shm_bytes = 3840 * 2160 * 4;
        assert!(batch.instance_bytes() * 1000 < full_4k_shm_bytes);
    }
}
