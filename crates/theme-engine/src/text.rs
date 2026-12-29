use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent,
};

use crate::manifest::{TextConfig, TextHintingMode, ThemeManifest};

/// Baseline typographic DPI used to convert points (`pt`) to logical pixels (`96 / 72`).
const PT_TO_PX_96DPI: f32 = 96.0 / 72.0;

/// Default line-height multiplier relative to the physical font size.
const DEFAULT_LINE_HEIGHT_RATIO: f32 = 1.35;

/// Typography style derived from [`ThemeManifest::text`] (`TextConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct TextStyle {
    pub font_family: String,
    pub mono_family: String,
    pub base_size_pt: f32,
    pub line_height_ratio: f32,
    pub hinting: TextHintingMode,
    pub monospace: bool,
    pub size_multiplier: f32,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self::from_config(&TextConfig::default())
    }
}

impl TextStyle {
    /// Derives a [`TextStyle`] from a [`ThemeManifest`].
    pub fn from_manifest(manifest: &ThemeManifest) -> Self {
        Self::from_config(&manifest.text)
    }

    /// Derives a [`TextStyle`] from a [`TextConfig`].
    pub fn from_config(config: &TextConfig) -> Self {
        Self {
            font_family: config.font_family.clone(),
            mono_family: config.mono_family.clone(),
            base_size_pt: sanitize_positive(config.base_size_pt, 9.5),
            line_height_ratio: sanitize_positive(
                config.type_scale.line_height,
                DEFAULT_LINE_HEIGHT_RATIO,
            ),
            hinting: config.hinting_mode,
            monospace: false,
            size_multiplier: 1.0,
        }
    }

    /// Selects between the UI sans-serif family and the monospace family.
    pub fn with_monospace(mut self, monospace: bool) -> Self {
        self.monospace = monospace;
        self
    }

    /// Scales the base point size by `multiplier` (e.g., `1.25` for headings).
    pub fn with_size_multiplier(mut self, multiplier: f32) -> Self {
        self.size_multiplier = sanitize_positive(multiplier, 1.0);
        self
    }

    /// Returns the active font family name (`mono_family` or `font_family`).
    pub fn active_family(&self) -> &str {
        if self.monospace {
            &self.mono_family
        } else {
            &self.font_family
        }
    }

    /// Returns the effective point size (`base_size_pt * size_multiplier`).
    pub fn effective_pt(&self) -> f32 {
        self.base_size_pt * self.size_multiplier
    }

    /// Computes the physical pixel font size for a given `scale_factor`.
    pub fn physical_font_px(&self, scale_factor: f32) -> f32 {
        let scale = sanitize_scale(scale_factor);
        self.effective_pt() * PT_TO_PX_96DPI * scale
    }
}

/// Physical-pixel layout measurements for a text string.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextMetrics {
    pub width: u32,
    pub height: u32,
    pub baseline_y: f32,
    pub line_height: f32,
    pub glyph_count: usize,
}

/// Offscreen RGBA8 rasterized text buffer in physical pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterizedText {
    /// Physical pixel width of the buffer.
    pub width: u32,
    /// Physical pixel height of the buffer.
    pub height: u32,
    /// Baseline Y position in physical pixels from the top of the buffer.
    pub baseline_y: i32,
    /// Straight-alpha RGBA8 pixel buffer (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
}

impl RasterizedText {
    fn empty() -> Self {
        Self {
            width: 0,
            height: 0,
            baseline_y: 0,
            pixels: Vec::new(),
        }
    }
}

/// Offscreen HiDPI text shaping and rasterization engine backed by `cosmic-text`.
pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    default_style: TextStyle,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Creates a new [`TextEngine`] with system fonts and default Plastik typography.
    pub fn new() -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            default_style: TextStyle::default(),
        }
    }

    /// Creates a new [`TextEngine`] configured from a [`ThemeManifest`].
    pub fn from_manifest(manifest: &ThemeManifest) -> Self {
        Self {
            font_system: FontSystem::new(),
            swash_cache: SwashCache::new(),
            default_style: TextStyle::from_manifest(manifest),
        }
    }

    /// Returns the active default [`TextStyle`].
    pub fn style(&self) -> &TextStyle {
        &self.default_style
    }

    /// Updates the default [`TextStyle`].
    pub fn set_style(&mut self, style: TextStyle) {
        self.default_style = style;
    }

    /// Returns a mutable reference to the underlying `cosmic_text::FontSystem`.
    pub fn font_system_mut(&mut self) -> &mut FontSystem {
        &mut self.font_system
    }

    /// Measures `text` in physical pixels using the engine's default style and the given `hinting`.
    pub fn measure_text(
        &mut self,
        text: &str,
        scale_factor: f32,
        hinting: TextHintingMode,
    ) -> TextMetrics {
        let mut style = self.default_style.clone();
        style.hinting = hinting;
        self.measure_text_with_style(text, &style, scale_factor)
    }

    /// Measures `text` in physical pixels using an explicit [`TextStyle`].
    pub fn measure_text_with_style(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale_factor: f32,
    ) -> TextMetrics {
        let (buffer, line_height) = self.shape_buffer(text, style, scale_factor);
        let mut max_w: f32 = 0.0;
        let mut total_h: f32 = 0.0;
        let mut baseline_y: f32 = 0.0;
        let mut glyph_count: usize = 0;

        for (idx, run) in buffer.layout_runs().enumerate() {
            if idx == 0 {
                baseline_y = run.line_y;
            }
            max_w = max_w.max(run.line_w);
            total_h = total_h.max(run.line_top + run.line_height);
            glyph_count += run.glyphs.len();
        }

        if total_h <= 0.0 && !text.is_empty() {
            total_h = line_height;
        }

        TextMetrics {
            width: max_w.ceil().max(0.0) as u32,
            height: total_h.ceil().max(0.0) as u32,
            baseline_y,
            line_height,
            glyph_count,
        }
    }

    /// Rasterizes `text` into an offscreen RGBA8 pixel buffer at physical `scale_factor`.
    pub fn rasterize_text(
        &mut self,
        text: &str,
        scale_factor: f32,
        hinting: TextHintingMode,
        color: [u8; 4],
    ) -> RasterizedText {
        let mut style = self.default_style.clone();
        style.hinting = hinting;
        self.rasterize_text_with_style(text, &style, scale_factor, color)
    }

    /// Rasterizes `text` using an explicit [`TextStyle`] into an offscreen RGBA8 pixel buffer.
    pub fn rasterize_text_with_style(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale_factor: f32,
        color: [u8; 4],
    ) -> RasterizedText {
        if text.is_empty() {
            return RasterizedText::empty();
        }

        let (buffer, line_height) = self.shape_buffer(text, style, scale_factor);

        let mut max_w: f32 = 0.0;
        let mut max_h: f32 = 0.0;
        let mut first_baseline_y: i32 = 0;

        struct PlacedGlyph {
            cache_key: CacheKey,
            x: i32,
            y: i32,
            glyph_color: [u8; 4],
        }

        let mut placed_glyphs = Vec::new();

        for (idx, run) in buffer.layout_runs().enumerate() {
            if idx == 0 {
                first_baseline_y = match style.hinting {
                    TextHintingMode::RigidGrid => run.line_y.round() as i32,
                    TextHintingMode::Smooth => run.line_y.floor() as i32,
                };
            }
            max_w = max_w.max(run.line_w);
            max_h = max_h.max(run.line_top + run.line_height);

            for glyph in run.glyphs.iter() {
                let x_offset = glyph.font_size * glyph.x_offset;
                let y_offset = glyph.font_size * glyph.y_offset;

                let (raw_x, raw_y) = (
                    glyph.x + x_offset,
                    run.line_y + glyph.y - y_offset,
                );

                // In RigidGrid mode, snap glyph positions to integer pixels so cosmic-text
                // selects SubpixelBin::Zero and avoids fractional subpixel blur.
                let (pos_x, pos_y) = match style.hinting {
                    TextHintingMode::RigidGrid => (raw_x.round(), raw_y.round()),
                    TextHintingMode::Smooth => (raw_x, raw_y.trunc()),
                };

                let (cache_key, phys_x, phys_y) = CacheKey::new(
                    glyph.font_id,
                    glyph.glyph_id,
                    glyph.font_size,
                    (pos_x, pos_y),
                    glyph.cache_key_flags,
                );

                let glyph_color = glyph
                    .color_opt
                    .map(|c| [c.r(), c.g(), c.b(), c.a()])
                    .unwrap_or(color);

                placed_glyphs.push(PlacedGlyph {
                    cache_key,
                    x: phys_x,
                    y: phys_y,
                    glyph_color,
                });
            }
        }

        if max_h <= 0.0 {
            max_h = line_height;
        }

        // Expand canvas bounds if any glyph overhang extends slightly beyond layout width/height.
        let mut width = max_w.ceil().max(0.0) as u32;
        let mut height = max_h.ceil().max(0.0) as u32;

        for placed in &placed_glyphs {
            if let Some(image) = self
                .swash_cache
                .get_image(&mut self.font_system, placed.cache_key)
            {
                let right = placed.x + image.placement.left + image.placement.width as i32;
                let bottom = placed.y - image.placement.top + image.placement.height as i32;
                if right > 0 {
                    width = width.max(right as u32);
                }
                if bottom > 0 {
                    height = height.max(bottom as u32);
                }
            }
        }

        if width == 0 || height == 0 {
            return RasterizedText::empty();
        }

        let mut pixels = vec![0u8; (width * height * 4) as usize];

        for placed in placed_glyphs {
            let Some(image) = self
                .swash_cache
                .get_image(&mut self.font_system, placed.cache_key)
                .as_ref()
            else {
                continue;
            };

            let gx = placed.x + image.placement.left;
            let gy = placed.y - image.placement.top;
            let gw = image.placement.width as i32;
            let gh = image.placement.height as i32;

            match image.content {
                SwashContent::Mask => {
                    for row in 0..gh {
                        let dst_y = gy + row;
                        if dst_y < 0 || dst_y >= height as i32 {
                            continue;
                        }
                        for col in 0..gw {
                            let dst_x = gx + col;
                            if dst_x < 0 || dst_x >= width as i32 {
                                continue;
                            }
                            let mask = image.data[(row * gw + col) as usize];
                            if mask == 0 {
                                continue;
                            }
                            let src_a = ((mask as u16 * placed.glyph_color[3] as u16 + 127) / 255)
                                as u8;
                            if src_a == 0 {
                                continue;
                            }
                            let idx = ((dst_y as u32 * width + dst_x as u32) * 4) as usize;
                            blend_rgba_over(
                                &mut pixels[idx..idx + 4],
                                [
                                    placed.glyph_color[0],
                                    placed.glyph_color[1],
                                    placed.glyph_color[2],
                                    src_a,
                                ],
                            );
                        }
                    }
                }
                SwashContent::Color => {
                    for row in 0..gh {
                        let dst_y = gy + row;
                        if dst_y < 0 || dst_y >= height as i32 {
                            continue;
                        }
                        for col in 0..gw {
                            let dst_x = gx + col;
                            if dst_x < 0 || dst_x >= width as i32 {
                                continue;
                            }
                            let src_i = ((row * gw + col) * 4) as usize;
                            let src_a = ((image.data[src_i + 3] as u16
                                * placed.glyph_color[3] as u16
                                + 127)
                                / 255) as u8;
                            if src_a == 0 {
                                continue;
                            }
                            let idx = ((dst_y as u32 * width + dst_x as u32) * 4) as usize;
                            blend_rgba_over(
                                &mut pixels[idx..idx + 4],
                                [
                                    image.data[src_i],
                                    image.data[src_i + 1],
                                    image.data[src_i + 2],
                                    src_a,
                                ],
                            );
                        }
                    }
                }
                SwashContent::SubpixelMask => {
                    for row in 0..gh {
                        let dst_y = gy + row;
                        if dst_y < 0 || dst_y >= height as i32 {
                            continue;
                        }
                        for col in 0..gw {
                            let dst_x = gx + col;
                            if dst_x < 0 || dst_x >= width as i32 {
                                continue;
                            }
                            let src_i = ((row * gw + col) * 3) as usize;
                            let lum = ((image.data[src_i] as u16
                                + image.data[src_i + 1] as u16
                                + image.data[src_i + 2] as u16)
                                / 3) as u8;
                            let src_a = ((lum as u16 * placed.glyph_color[3] as u16 + 127) / 255)
                                as u8;
                            if src_a == 0 {
                                continue;
                            }
                            let idx = ((dst_y as u32 * width + dst_x as u32) * 4) as usize;
                            blend_rgba_over(
                                &mut pixels[idx..idx + 4],
                                [
                                    placed.glyph_color[0],
                                    placed.glyph_color[1],
                                    placed.glyph_color[2],
                                    src_a,
                                ],
                            );
                        }
                    }
                }
            }
        }

        RasterizedText {
            width,
            height,
            baseline_y: first_baseline_y,
            pixels,
        }
    }

    fn shape_buffer(
        &mut self,
        text: &str,
        style: &TextStyle,
        scale_factor: f32,
    ) -> (Buffer, f32) {
        let raw_font_px = style.physical_font_px(scale_factor).max(1.0);
        let ratio = sanitize_positive(style.line_height_ratio, DEFAULT_LINE_HEIGHT_RATIO);
        let raw_line_height = (raw_font_px * ratio).max(1.0);

        let (font_px, line_height) = match style.hinting {
            TextHintingMode::RigidGrid => (
                raw_font_px.round().max(1.0),
                raw_line_height.round().max(1.0),
            ),
            TextHintingMode::Smooth => (raw_font_px, raw_line_height),
        };

        let metrics = Metrics::new(font_px, line_height);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_size(&mut self.font_system, None, None);

        let family_name = style.active_family().trim();
        let family = if family_name.is_empty() {
            if style.monospace {
                Family::Monospace
            } else {
                Family::SansSerif
            }
        } else {
            Family::Name(family_name)
        };

        let attrs = Attrs::new().family(family);
        buffer.set_text(&mut self.font_system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.font_system, false);

        (buffer, line_height)
    }
}

fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn sanitize_positive(value: f32, fallback: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        fallback
    }
}

fn blend_rgba_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3] as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);

    if out_a <= 0.0 {
        dst.copy_from_slice(&[0, 0, 0, 0]);
        return;
    }

    for i in 0..3 {
        let sc = src[i] as f32 / 255.0;
        let dc = dst[i] as f32 / 255.0;
        let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
        dst[i] = (out_c.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    dst[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count_non_zero_alpha(raster: &RasterizedText) -> usize {
        raster.pixels.chunks_exact(4).filter(|px| px[3] > 0).count()
    }

    #[test]
    fn style_derives_from_manifest() {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.text.font_family = "Inter".to_string();
        manifest.text.mono_family = "Fira Code".to_string();
        manifest.text.base_size_pt = 10.5;
        manifest.text.hinting_mode = TextHintingMode::Smooth;

        let ui_style = TextStyle::from_manifest(&manifest);
        assert_eq!(ui_style.active_family(), "Inter");
        assert!((ui_style.effective_pt() - 10.5).abs() < f32::EPSILON);
        assert_eq!(ui_style.hinting, TextHintingMode::Smooth);

        let mono_style = ui_style.clone().with_monospace(true).with_size_multiplier(1.2);
        assert_eq!(mono_style.active_family(), "Fira Code");
        assert!((mono_style.effective_pt() - 12.6).abs() < 1e-5);
    }

    #[test]
    fn offscreen_rasterization_scales_with_hidpi_factors() {
        let mut engine = TextEngine::new();
        let text = "KDE 3.5 Plastik";
        let color = [0x1A, 0x1D, 0x21, 0xFF];

        let m1 = engine.measure_text(text, 1.0, TextHintingMode::RigidGrid);
        let m15 = engine.measure_text(text, 1.5, TextHintingMode::RigidGrid);
        let m2 = engine.measure_text(text, 2.0, TextHintingMode::RigidGrid);

        let r1 = engine.rasterize_text(text, 1.0, TextHintingMode::RigidGrid, color);
        let r15 = engine.rasterize_text(text, 1.5, TextHintingMode::RigidGrid, color);
        let r2 = engine.rasterize_text(text, 2.0, TextHintingMode::RigidGrid, color);

        assert_eq!(r1.pixels.len(), (r1.width * r1.height * 4) as usize);
        assert_eq!(r15.pixels.len(), (r15.width * r15.height * 4) as usize);
        assert_eq!(r2.pixels.len(), (r2.width * r2.height * 4) as usize);

        assert!(r1.width > 0 && r1.height > 0);
        assert!(r15.width > r1.width && r15.height > r1.height);
        assert!(r2.width > r15.width && r2.height > r15.height);

        assert!(m1.glyph_count > 0);
        assert_eq!(m1.glyph_count, m15.glyph_count);
        assert_eq!(m15.glyph_count, m2.glyph_count);

        assert!(count_non_zero_alpha(&r1) > 0);
        assert!(count_non_zero_alpha(&r15) > count_non_zero_alpha(&r1));
        assert!(count_non_zero_alpha(&r2) > count_non_zero_alpha(&r15));
    }

    #[test]
    fn rigid_grid_vs_smooth_hinting_differs() {
        let mut engine = TextEngine::new();
        // Default 9.5pt at 1.0x is 12.6667px: RigidGrid snaps to 13px integer grid,
        // while Smooth preserves fractional font size and subpixel glyph binning.
        let text = "Frutiger Aero vs Plastik";
        let color = [0x10, 0x20, 0x30, 0xFF];

        let m_rigid = engine.measure_text(text, 1.0, TextHintingMode::RigidGrid);
        let m_smooth = engine.measure_text(text, 1.0, TextHintingMode::Smooth);

        assert!((m_rigid.line_height - m_rigid.line_height.round()).abs() < f32::EPSILON);
        assert!((m_rigid.line_height - m_smooth.line_height).abs() > 0.01);

        let r_rigid = engine.rasterize_text(text, 1.0, TextHintingMode::RigidGrid, color);
        let r_smooth = engine.rasterize_text(text, 1.0, TextHintingMode::Smooth, color);

        assert!(count_non_zero_alpha(&r_rigid) > 0);
        assert!(count_non_zero_alpha(&r_smooth) > 0);
        assert_ne!(r_rigid.pixels, r_smooth.pixels);
    }

    #[test]
    fn empty_text_produces_empty_buffer() {
        let mut engine = TextEngine::new();
        let raster = engine.rasterize_text("", 2.0, TextHintingMode::Smooth, [255, 255, 255, 255]);
        assert_eq!(raster.width, 0);
        assert_eq!(raster.height, 0);
        assert!(raster.pixels.is_empty());
    }
}
