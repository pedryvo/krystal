//! KDE Color Chooser (`ColorChooserApp`) with RGB/HSL/Hex sliders, active theme palette
//! swatches, and live WCAG contrast checker using `theme_engine::contrast_ratio`.

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind, contrast_ratio,
};
use tiny_skia::{Color, Pixmap};

use crate::common::{
    LogicalRect, ThemeColors, color_to_rgba, draw_button, draw_centered_text, draw_surface_rect,
    draw_text_at, draw_titlebar, fill_logical_rect, fill_physical_circle, sanitize_scale,
    stroke_logical_rect,
};

/// RGB/HSL channel slider identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorSlider {
    Red,
    Green,
    Blue,
    Hue,
    Saturation,
    Lightness,
}

impl ColorSlider {
    pub const ALL: [Self; 6] = [
        Self::Red,
        Self::Green,
        Self::Blue,
        Self::Hue,
        Self::Saturation,
        Self::Lightness,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Red => "R",
            Self::Green => "G",
            Self::Blue => "B",
            Self::Hue => "H",
            Self::Saturation => "S",
            Self::Lightness => "L",
        }
    }
}

/// Converts RGB (`0..=255`) to HSL (`h` in `0..360`, `s` in `0..=1`, `l` in `0..=1`).
pub fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let l = (max + min) * 0.5;

    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, l);
    }

    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };

    let mut h = if (max - rf).abs() < f32::EPSILON {
        (gf - bf) / d + if gf < bf { 6.0 } else { 0.0 }
    } else if (max - gf).abs() < f32::EPSILON {
        (bf - rf) / d + 2.0
    } else {
        (rf - gf) / d + 4.0
    };
    h *= 60.0;
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

/// Converts HSL (`h` in `0..360`, `s` in `0..=1`, `l` in `0..=1`) to RGB (`0..=255`).
pub fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(360.0) / 360.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);

    if s.abs() < f32::EPSILON {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }

    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;

    let r = hue_to_rgb(p, q, h + 1.0 / 3.0);
    let g = hue_to_rgb(p, q, h);
    let b = hue_to_rgb(p, q, h - 1.0 / 3.0);

    (
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

fn hue_to_rgb(p: f32, q: f32, mut t: f32) -> f32 {
    if t < 0.0 {
        t += 1.0;
    }
    if t > 1.0 {
        t -= 1.0;
    }
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    p
}

/// Formats RGB as `#RRGGBB`.
pub fn rgb_to_hex(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// Parses `#RRGGBB` or `RRGGBB` into `(r, g, b)`.
pub fn hex_to_rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
    let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
    let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
    Some((r, g, b))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorTarget {
    Slider(ColorSlider),
    Swatch(usize),
    ToggleContrastTarget,
}

#[derive(Debug, Clone)]
struct ColorLayout {
    left_card: LogicalRect,
    preview_box: LogicalRect,
    hex_box: LogicalRect,
    sliders: [(ColorSlider, LogicalRect); 6],
    right_card: LogicalRect,
    swatches: Vec<LogicalRect>,
    contrast_card: LogicalRect,
    btn_toggle_bg: LogicalRect,
    status_bar: LogicalRect,
}

/// KDE Color Chooser application implementing [`WindowApp`].
pub struct ColorChooserApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    r: u8,
    g: u8,
    b: u8,
    h: f32,
    s: f32,
    l: f32,
    hex_input: String,
    compare_against_text: bool,
    status_message: String,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered: Option<ColorTarget>,
    dragging_slider: Option<ColorSlider>,
}

impl ColorChooserApp {
    /// Creates a new [`ColorChooserApp`] initialized to the active theme's accent color.
    pub fn new(manifest: ThemeManifest) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let (r, g, b) = hex_to_rgb(&manifest.colors.accent).unwrap_or((43, 108, 176));
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let hex_input = rgb_to_hex(r, g, b);
        Self {
            manifest,
            renderer,
            text_engine,
            r,
            g,
            b,
            h,
            s,
            l,
            hex_input,
            compare_against_text: false,
            status_message: "Click/drag sliders, pick a theme swatch, or type Hex".to_string(),
            logical_width: 720,
            logical_height: 480,
            scale_factor: 1.0,
            hovered: None,
            dragging_slider: None,
        }
    }

    /// Sets the selected color from RGB values.
    pub fn set_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.r = r;
        self.g = g;
        self.b = b;
        let (h, s, l) = rgb_to_hsl(r, g, b);
        self.h = h;
        self.s = s;
        self.l = l;
        self.hex_input = rgb_to_hex(r, g, b);
    }

    /// Sets the selected color from HSL values (`h` 0..360, `s` 0..1, `l` 0..1).
    pub fn set_hsl(&mut self, h: f32, s: f32, l: f32) {
        self.h = h.rem_euclid(360.0);
        self.s = s.clamp(0.0, 1.0);
        self.l = l.clamp(0.0, 1.0);
        let (r, g, b) = hsl_to_rgb(self.h, self.s, self.l);
        self.r = r;
        self.g = g;
        self.b = b;
        self.hex_input = rgb_to_hex(r, g, b);
    }

    /// Sets the selected color from a `#RRGGBB` hex string if valid.
    pub fn set_hex(&mut self, hex: &str) -> bool {
        if let Some((r, g, b)) = hex_to_rgb(hex) {
            self.set_rgb(r, g, b);
            true
        } else {
            false
        }
    }

    /// Returns the currently selected `#RRGGBB` hex string.
    pub fn hex(&self) -> String {
        rgb_to_hex(self.r, self.g, self.b)
    }

    /// Returns the current RGB tuple.
    pub fn rgb(&self) -> (u8, u8, u8) {
        (self.r, self.g, self.b)
    }

    /// Returns the current HSL tuple.
    pub fn hsl(&self) -> (f32, f32, f32) {
        (self.h, self.s, self.l)
    }

    /// Returns the active theme palette swatches `(label, hex)` from `ThemeManifest`.
    pub fn theme_swatches(&self) -> [(&'static str, &str); 10] {
        let c = &self.manifest.colors;
        [
            ("Titlebar", &c.titlebar_active),
            ("Surface", &c.surface),
            ("Panel", &c.panel),
            ("Accent", &c.accent),
            ("Text", &c.text),
            ("Muted", &c.text_muted),
            ("Success", &c.status_success),
            ("Warning", &c.status_warning),
            ("Danger", &c.status_danger),
            ("Highlight", &c.highlight),
        ]
    }

    /// Returns the comparison target `(label, hex)` for WCAG contrast checking.
    pub fn contrast_target(&self) -> (&'static str, &str) {
        if self.compare_against_text {
            ("Theme Text", &self.manifest.colors.text)
        } else {
            ("Theme Surface", &self.manifest.colors.surface)
        }
    }

    /// Computes the live WCAG contrast ratio against the active comparison target.
    pub fn current_contrast_ratio(&self) -> f32 {
        let (_, target_hex) = self.contrast_target();
        contrast_ratio(&self.hex(), target_hex)
    }

    fn slider_normalized(&self, slider: ColorSlider) -> f32 {
        match slider {
            ColorSlider::Red => f32::from(self.r) / 255.0,
            ColorSlider::Green => f32::from(self.g) / 255.0,
            ColorSlider::Blue => f32::from(self.b) / 255.0,
            ColorSlider::Hue => self.h / 360.0,
            ColorSlider::Saturation => self.s,
            ColorSlider::Lightness => self.l,
        }
    }

    fn apply_slider_normalized(&mut self, slider: ColorSlider, norm: f32) {
        let norm = norm.clamp(0.0, 1.0);
        match slider {
            ColorSlider::Red => self.set_rgb((norm * 255.0).round() as u8, self.g, self.b),
            ColorSlider::Green => self.set_rgb(self.r, (norm * 255.0).round() as u8, self.b),
            ColorSlider::Blue => self.set_rgb(self.r, self.g, (norm * 255.0).round() as u8),
            ColorSlider::Hue => self.set_hsl(norm * 360.0, self.s, self.l),
            ColorSlider::Saturation => self.set_hsl(self.h, norm, self.l),
            ColorSlider::Lightness => self.set_hsl(self.h, self.s, norm),
        }
    }

    fn compute_layout(&self) -> ColorLayout {
        let w = self.logical_width.max(480) as f32;
        let h = self.logical_height.max(360) as f32;
        let pad = self.manifest.metrics.padding.max(6.0);
        let title_h = self.manifest.metrics.titlebar_height.max(26.0);
        let status_h = 26.0;

        let content_y = title_h + pad;
        let content_h = (h - content_y - status_h - pad).max(160.0);
        let col_w = ((w - pad * 3.0) * 0.5).max(180.0);

        let left_card = LogicalRect::new(pad, content_y, col_w, content_h);
        let lx = left_card.x + pad;
        let lw = (left_card.w - pad * 2.0).max(100.0);

        let preview_box = LogicalRect::new(lx, content_y + pad, 92.0, 64.0);
        let hex_box = LogicalRect::new(
            preview_box.x + preview_box.w + pad,
            content_y + pad + 18.0,
            (lw - preview_box.w - pad).max(60.0),
            28.0,
        );

        let slider_top = preview_box.y + preview_box.h + 18.0;
        let slider_h = 26.0;
        let slider_gap = 8.0;
        let track_x = lx + 24.0;
        let track_w = (lw - 78.0).max(60.0);

        let sliders = [
            (
                ColorSlider::Red,
                LogicalRect::new(track_x, slider_top, track_w, slider_h),
            ),
            (
                ColorSlider::Green,
                LogicalRect::new(
                    track_x,
                    slider_top + (slider_h + slider_gap),
                    track_w,
                    slider_h,
                ),
            ),
            (
                ColorSlider::Blue,
                LogicalRect::new(
                    track_x,
                    slider_top + (slider_h + slider_gap) * 2.0,
                    track_w,
                    slider_h,
                ),
            ),
            (
                ColorSlider::Hue,
                LogicalRect::new(
                    track_x,
                    slider_top + (slider_h + slider_gap) * 3.0 + 6.0,
                    track_w,
                    slider_h,
                ),
            ),
            (
                ColorSlider::Saturation,
                LogicalRect::new(
                    track_x,
                    slider_top + (slider_h + slider_gap) * 4.0 + 6.0,
                    track_w,
                    slider_h,
                ),
            ),
            (
                ColorSlider::Lightness,
                LogicalRect::new(
                    track_x,
                    slider_top + (slider_h + slider_gap) * 5.0 + 6.0,
                    track_w,
                    slider_h,
                ),
            ),
        ];

        let rx = pad * 2.0 + col_w;
        let palette_h = (content_h * 0.48).max(120.0);
        let right_card = LogicalRect::new(rx, content_y, col_w, palette_h);

        let mut swatches = Vec::with_capacity(10);
        let cols = 5;
        let sw_pad = 8.0;
        let sw_w = ((col_w - pad * 2.0 - sw_pad * (cols as f32 - 1.0)) / cols as f32).max(20.0);
        let sw_h = 34.0;
        for i in 0..10 {
            let row = i / cols;
            let col = i % cols;
            swatches.push(LogicalRect::new(
                rx + pad + (col as f32) * (sw_w + sw_pad),
                content_y + 32.0 + (row as f32) * (sw_h + 18.0),
                sw_w,
                sw_h,
            ));
        }

        let contrast_y = content_y + palette_h + pad;
        let contrast_h = (content_h - palette_h - pad).max(100.0);
        let contrast_card = LogicalRect::new(rx, contrast_y, col_w, contrast_h);
        let btn_toggle_bg = LogicalRect::new(rx + pad, contrast_y + 8.0, col_w - pad * 2.0, 26.0);

        let status_bar = LogicalRect::new(0.0, h - status_h, w, status_h);

        ColorLayout {
            left_card,
            preview_box,
            hex_box,
            sliders,
            right_card,
            swatches,
            contrast_card,
            btn_toggle_bg,
            status_bar,
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<ColorTarget> {
        let l = self.compute_layout();
        for (slider, rect) in l.sliders {
            if rect.contains(x, y) {
                return Some(ColorTarget::Slider(slider));
            }
        }
        for (idx, rect) in l.swatches.iter().enumerate() {
            if rect.contains(x, y) {
                return Some(ColorTarget::Swatch(idx));
            }
        }
        if l.btn_toggle_bg.contains(x, y) {
            return Some(ColorTarget::ToggleContrastTarget);
        }
        None
    }
}

impl WindowApp for ColorChooserApp {
    fn title(&self) -> &str {
        "KColorChooser — Palette & WCAG Contrast"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let scale = sanitize_scale(ctx.scale_factor);
        self.scale_factor = scale;
        self.logical_width = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        self.logical_height = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;

        let mut pixmap = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| {
                ThemeError::Render("failed to allocate ColorChooserApp pixmap".to_string())
            })?;

        let colors = ThemeColors::from_manifest(&self.manifest)?;
        pixmap.fill(colors.surface);

        let title = self.title().to_string();
        draw_titlebar(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            &title,
            self.logical_width,
        )?;

        let layout = self.compute_layout();
        let pad = self.manifest.metrics.padding.max(6.0);
        let label_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.9);
        let mono_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.9);

        // Left card: Preview + Hex + Sliders
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.left_card,
        )?;

        let selected_color = Color::from_rgba8(self.r, self.g, self.b, 255);
        fill_logical_rect(&mut pixmap, ctx, layout.preview_box, selected_color);
        stroke_logical_rect(&mut pixmap, ctx, layout.preview_box, colors.border, 1.5);

        fill_logical_rect(&mut pixmap, ctx, layout.hex_box, colors.surface);
        stroke_logical_rect(&mut pixmap, ctx, layout.hex_box, colors.border, 1.0);
        draw_centered_text(
            &mut pixmap,
            &mut self.text_engine,
            &self.hex_input,
            &mono_style,
            ctx.scale_factor,
            color_to_rgba(colors.text),
            layout.hex_box.to_physical(ctx),
        );

        for (slider, track_rect) in layout.sliders {
            let norm = self.slider_normalized(slider);
            draw_text_at(
                &mut pixmap,
                &mut self.text_engine,
                slider.label(),
                &label_style,
                ctx.scale_factor,
                color_to_rgba(colors.text),
                ctx.scale_px(track_rect.x - 18.0).round() as i32,
                ctx.scale_px(track_rect.y + 4.0).round() as i32,
            );

            let bar = LogicalRect::new(
                track_rect.x,
                track_rect.y + track_rect.h * 0.5 - 3.0,
                track_rect.w,
                6.0,
            );
            fill_logical_rect(&mut pixmap, ctx, bar, colors.panel);
            stroke_logical_rect(&mut pixmap, ctx, bar, colors.border, 1.0);

            let filled = LogicalRect::new(bar.x, bar.y, (bar.w * norm).max(1.0), bar.h);
            fill_logical_rect(&mut pixmap, ctx, filled, colors.accent);

            let thumb_cx = ctx.scale_px(bar.x + bar.w * norm);
            let thumb_cy = ctx.scale_px(track_rect.y + track_rect.h * 0.5);
            fill_physical_circle(
                &mut pixmap,
                thumb_cx,
                thumb_cy,
                ctx.scale_px(6.5),
                colors.highlight,
            );
            fill_physical_circle(
                &mut pixmap,
                thumb_cx,
                thumb_cy,
                ctx.scale_px(4.5),
                colors.accent,
            );

            let val_str = match slider {
                ColorSlider::Red => format!("{}", self.r),
                ColorSlider::Green => format!("{}", self.g),
                ColorSlider::Blue => format!("{}", self.b),
                ColorSlider::Hue => format!("{}°", self.h.round() as u16),
                ColorSlider::Saturation => format!("{}%", (self.s * 100.0).round() as u8),
                ColorSlider::Lightness => format!("{}%", (self.l * 100.0).round() as u8),
            };
            draw_text_at(
                &mut pixmap,
                &mut self.text_engine,
                &val_str,
                &mono_style,
                ctx.scale_factor,
                color_to_rgba(colors.text_muted),
                ctx.scale_px(track_rect.x + track_rect.w + 8.0).round() as i32,
                ctx.scale_px(track_rect.y + 4.0).round() as i32,
            );
        }

        // Right top card: Active Theme Palette Swatches
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.right_card,
        )?;
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            "Active Theme Palette",
            &label_style,
            ctx.scale_factor,
            color_to_rgba(colors.text),
            ctx.scale_px(layout.right_card.x + pad).round() as i32,
            ctx.scale_px(layout.right_card.y + 8.0).round() as i32,
        );

        let swatches: Vec<(&'static str, String)> = self
            .theme_swatches()
            .into_iter()
            .map(|(n, h)| (n, h.to_string()))
            .collect();
        let small_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.75);
        for (idx, rect) in layout.swatches.iter().enumerate() {
            if let Some((name, hex)) = swatches.get(idx) {
                let sw_color = parse_hex_color(hex).unwrap_or(colors.surface);
                fill_logical_rect(&mut pixmap, ctx, *rect, sw_color);
                let is_hovered = self.hovered == Some(ColorTarget::Swatch(idx));
                let border_c = if is_hovered {
                    colors.accent
                } else {
                    colors.border
                };
                stroke_logical_rect(
                    &mut pixmap,
                    ctx,
                    *rect,
                    border_c,
                    if is_hovered { 2.0 } else { 1.0 },
                );
                draw_text_at(
                    &mut pixmap,
                    &mut self.text_engine,
                    name,
                    &small_style,
                    ctx.scale_factor,
                    color_to_rgba(colors.text_muted),
                    ctx.scale_px(rect.x).round() as i32,
                    ctx.scale_px(rect.y + rect.h + 2.0).round() as i32,
                );
            }
        }

        // Right bottom card: Live WCAG Contrast Checker
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.contrast_card,
        )?;
        let (target_name, target_hex) = self.contrast_target();
        let toggle_label = format!("WCAG vs {target_name} ({target_hex})");
        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_toggle_bg,
            &toggle_label,
            false,
            self.hovered == Some(ColorTarget::ToggleContrastTarget),
            false,
        )?;

        let ratio = self.current_contrast_ratio();
        let ratio_str = format!("Contrast Ratio: {ratio:.2}:1");
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &ratio_str,
            &label_style,
            ctx.scale_factor,
            color_to_rgba(colors.text),
            ctx.scale_px(layout.contrast_card.x + pad).round() as i32,
            ctx.scale_px(layout.contrast_card.y + 44.0).round() as i32,
        );

        let checks = [
            ("AA Normal (>= 4.5)", ratio >= 4.5),
            ("AA Large  (>= 3.0)", ratio >= 3.0),
            ("AAA Normal(>= 7.0)", ratio >= 7.0),
        ];
        for (i, (label, pass)) in checks.iter().enumerate() {
            let y = layout.contrast_card.y + 68.0 + (i as f32) * 20.0;
            let badge = if *pass { "PASS" } else { "FAIL" };
            let badge_color = if *pass {
                colors.status_success
            } else {
                colors.status_danger
            };
            draw_text_at(
                &mut pixmap,
                &mut self.text_engine,
                &format!("{label}: {badge}"),
                &mono_style,
                ctx.scale_factor,
                color_to_rgba(badge_color),
                ctx.scale_px(layout.contrast_card.x + pad).round() as i32,
                ctx.scale_px(y).round() as i32,
            );
        }

        // Status bar
        fill_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.panel);
        stroke_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.border, 1.0);
        let status_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.85);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &self.status_message,
            &status_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_on_panel),
            ctx.scale_px(pad).round() as i32,
            ctx.scale_px(layout.status_bar.y + 6.0).round() as i32,
        );

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let x = event.x as f32;
        let y = event.y as f32;
        match event.kind {
            WindowPointerKind::Motion | WindowPointerKind::Enter => {
                if let Some(slider) = self.dragging_slider {
                    let l = self.compute_layout();
                    if let Some((_, rect)) = l.sliders.iter().find(|(s, _)| *s == slider) {
                        let norm = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                        self.apply_slider_normalized(slider, norm);
                        return true;
                    }
                }
                let next = self.hit_test(x, y);
                if next != self.hovered {
                    self.hovered = next;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                self.dragging_slider = None;
                let changed = self.hovered.is_some();
                self.hovered = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                match self.hit_test(x, y) {
                    Some(ColorTarget::Slider(slider)) => {
                        self.dragging_slider = Some(slider);
                        let l = self.compute_layout();
                        if let Some((_, rect)) = l.sliders.iter().find(|(s, _)| *s == slider) {
                            let norm = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
                            self.apply_slider_normalized(slider, norm);
                        }
                        true
                    }
                    Some(ColorTarget::Swatch(idx)) => {
                        let hex = self.theme_swatches().get(idx).map(|(_, h)| (*h).to_string());
                        if let Some(hex) = hex
                            && self.set_hex(&hex)
                        {
                            self.status_message = format!("Picked theme swatch {hex}");
                            return true;
                        }
                        false
                    }
                    Some(ColorTarget::ToggleContrastTarget) => {
                        self.compare_against_text = !self.compare_against_text;
                        true
                    }
                    None => false,
                }
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => self.dragging_slider.take().is_some(),
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        if event.keysym == 0xff08 {
            if self.hex_input.len() > 1 {
                self.hex_input.pop();
            }
            return true;
        }
        if let Some(ref text) = event.utf8 {
            let mut changed = false;
            for ch in text.chars() {
                if ch.is_ascii_hexdigit() {
                    if self.hex_input.len() >= 7 {
                        self.hex_input = "#".to_string();
                    }
                    self.hex_input.push(ch.to_ascii_uppercase());
                    if self.hex_input.len() == 7 {
                        let _ = self.set_hex(&self.hex_input.clone());
                    }
                    changed = true;
                }
            }
            return changed;
        }
        false
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = sanitize_scale(scale_factor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    #[test]
    fn rgb_hsl_hex_roundtrip() {
        let (h, s, l) = rgb_to_hsl(43, 108, 176);
        let (r, g, b) = hsl_to_rgb(h, s, l);
        assert!((i16::from(r) - 43).abs() <= 1);
        assert!((i16::from(g) - 108).abs() <= 1);
        assert!((i16::from(b) - 176).abs() <= 1);
        assert_eq!(rgb_to_hex(43, 108, 176), "#2B6CB0");
        assert_eq!(hex_to_rgb("#2B6CB0"), Some((43, 108, 176)));
    }

    #[test]
    fn wcag_contrast_checker_uses_theme_engine() {
        let manifest = ThemeManifest::plastik_2026();
        let mut app = ColorChooserApp::new(manifest.clone());
        app.set_rgb(0, 0, 0);
        let expected = contrast_ratio("#000000", &manifest.colors.surface);
        assert!((app.current_contrast_ratio() - expected).abs() < 1e-4);
        assert!(app.current_contrast_ratio() > 15.0);
    }

    #[test]
    fn colors_headless_render_1x_and_1_5x() {
        let mut app = ColorChooserApp::new(ThemeManifest::plastik_2026());
        let pix_1x = WindowHost::render_once_headless(&mut app, 720, 480, 1.0).unwrap();
        assert_eq!((pix_1x.width(), pix_1x.height()), (720, 480));

        let pix_15x = WindowHost::render_once_headless(&mut app, 720, 480, 1.5).unwrap();
        assert_eq!((pix_15x.width(), pix_15x.height()), (1080, 720));
    }
}
