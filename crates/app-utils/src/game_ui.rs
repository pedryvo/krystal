//! Shared HiDPI rendering, color derivation, and input helpers for classic KDE 3.5 games.

use theme_engine::{
    RenderContext, RenderRect, SemanticWidget, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, vector::parse_hex_color,
};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

// Standard XKB / X11 keysyms used by `WindowKeyEvent::keysym`.
pub const KEYSYM_LEFT: u32 = 0xFF51;
pub const KEYSYM_UP: u32 = 0xFF52;
pub const KEYSYM_RIGHT: u32 = 0xFF53;
pub const KEYSYM_DOWN: u32 = 0xFF54;
pub const KEYSYM_SPACE: u32 = 0x0020;
pub const KEYSYM_P_LOWER: u32 = 0x0070;
pub const KEYSYM_P_UPPER: u32 = 0x0050;
pub const KEYSYM_R_LOWER: u32 = 0x0072;
pub const KEYSYM_R_UPPER: u32 = 0x0052;
pub const KEYSYM_X_LOWER: u32 = 0x0078;
pub const KEYSYM_X_UPPER: u32 = 0x0058;
pub const KEYSYM_Z_LOWER: u32 = 0x007A;
pub const KEYSYM_Z_UPPER: u32 = 0x005A;
pub const KEYSYM_1: u32 = 0x0031;
pub const KEYSYM_2: u32 = 0x0032;
pub const KEYSYM_3: u32 = 0x0033;

/// Logical hit-test rectangle for UI buttons.
#[derive(Debug, Clone, Copy)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        let x = px as f32;
        let y = py as f32;
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }

    pub fn to_physical(self, scale_factor: f32) -> RenderRect {
        RenderRect {
            x: (self.x * scale_factor).round() as i32,
            y: (self.y * scale_factor).round() as i32,
            width: ((self.w * scale_factor).round() as u32).max(1),
            height: ((self.h * scale_factor).round() as u32).max(1),
        }
    }
}

/// Deterministic SplitMix64 PRNG so games have no external `rand` dependency and tests are reproducible.
#[derive(Debug, Clone)]
pub struct SimpleRng {
    state: u64,
}

impl SimpleRng {
    pub fn from_system_time() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9E37_79B9_7F4A_7C15);
        Self::with_seed(nanos ^ 0xA076_1D64_78BD_642F)
    }

    pub fn with_seed(seed: u64) -> Self {
        Self {
            state: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn gen_range(&mut self, upper_exclusive: usize) -> usize {
        if upper_exclusive <= 1 {
            return 0;
        }
        (self.next_u64() % upper_exclusive as u64) as usize
    }

    pub fn shuffle<T>(&mut self, slice: &mut [T]) {
        if slice.len() <= 1 {
            return;
        }
        for i in (1..slice.len()).rev() {
            let j = self.gen_range(i + 1);
            slice.swap(i, j);
        }
    }
}

/// Resolved palette colors extracted strictly from [`ThemeManifest`].
#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub surface: Color,
    pub panel: Color,
    pub titlebar_active: Color,
    pub accent: Color,
    pub text: Color,
    pub text_on_panel: Color,
    pub text_on_accent: Color,
    pub text_muted: Color,
    pub border: Color,
    pub highlight: Color,
    pub shadow: Color,
    pub status_success: Color,
    pub status_warning: Color,
    pub status_danger: Color,
}

impl ThemePalette {
    pub fn from_manifest(manifest: &ThemeManifest) -> Result<Self, ThemeError> {
        let c = &manifest.colors;
        Ok(Self {
            surface: parse_hex_color(&c.surface)?,
            panel: parse_hex_color(&c.panel)?,
            titlebar_active: parse_hex_color(&c.titlebar_active)?,
            accent: parse_hex_color(&c.accent)?,
            text: parse_hex_color(&c.text)?,
            text_on_panel: parse_hex_color(&c.text_on_panel)?,
            text_on_accent: parse_hex_color(&c.text_on_accent)?,
            text_muted: parse_hex_color(&c.text_muted)?,
            border: parse_hex_color(&c.border)?,
            highlight: parse_hex_color(&c.highlight)?,
            shadow: parse_hex_color(&c.shadow)?,
            status_success: parse_hex_color(&c.status_success)?,
            status_warning: parse_hex_color(&c.status_warning)?,
            status_danger: parse_hex_color(&c.status_danger)?,
        })
    }
}

pub fn color_to_rgba8(c: Color) -> [u8; 4] {
    [
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

pub fn mix_colors(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color::from_rgba(
        a.red() * inv + b.red() * t,
        a.green() * inv + b.green() * t,
        a.blue() * inv + b.blue() * t,
        a.alpha() * inv + b.alpha() * t,
    )
    .unwrap_or(a)
}

pub fn with_alpha(c: Color, alpha: f32) -> Color {
    Color::from_rgba(c.red(), c.green(), c.blue(), alpha.clamp(0.0, 1.0)).unwrap_or(c)
}

pub fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

pub fn stroke_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    stroke_width: f32,
    color: Color,
) {
    if w <= 0.0 || h <= 0.0 || stroke_width <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    let half = stroke_width * 0.5;
    if let Some(rect) = Rect::from_xywh(
        x + half,
        y + half,
        (w - stroke_width).max(1.0),
        (h - stroke_width).max(1.0),
    ) {
        pb.push_rect(rect);
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_width,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

pub fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, color: Color) {
    if radius <= 0.0 {
        return;
    }
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, radius);
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        tiny_skia::FillRule::Winding,
        Transform::identity(),
        None,
    );
}

/// Blits straight-RGBA8 rasterized text onto a premultiplied-RGBA8 `Pixmap` with bounds clipping.
pub fn blit_rgba_clipped(
    canvas: &mut Pixmap,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    if src_w == 0 || src_h == 0 || src.len() < (src_w * src_h * 4) as usize {
        return;
    }
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let dst_data = canvas.data_mut();

    for sy in 0..src_h as i32 {
        let dy = dst_y + sy;
        if dy < 0 || dy >= ch {
            continue;
        }
        for sx in 0..src_w as i32 {
            let dx = dst_x + sx;
            if dx < 0 || dx >= cw {
                continue;
            }
            let s_idx = ((sy as u32 * src_w + sx as u32) * 4) as usize;
            let sa = src[s_idx + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let d_idx = ((dy as u32 * cw as u32 + dx as u32) * 4) as usize;
            let inv_a = 1.0 - sa;
            let sr = src[s_idx] as f32 * sa;
            let sg = src[s_idx + 1] as f32 * sa;
            let sb = src[s_idx + 2] as f32 * sa;

            dst_data[d_idx] = (sr + dst_data[d_idx] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 1] = (sg + dst_data[d_idx + 1] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 2] = (sb + dst_data[d_idx + 2] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 3] =
                (sa * 255.0 + dst_data[d_idx + 3] as f32 * inv_a).min(255.0) as u8;
        }
    }
}

/// Draws centered text inside a physical `RenderRect` using `TextEngine`.
pub fn draw_centered_text(
    canvas: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    color: [u8; 4],
    bounds: RenderRect,
) {
    if text.is_empty() {
        return;
    }
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, color);
    let tx = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let ty = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    blit_rgba_clipped(canvas, &raster.pixels, raster.width, raster.height, tx, ty);
}

/// Draws a themed button using `VectorThemeRenderer` and `TextEngine`.
#[allow(clippy::too_many_arguments)]
pub fn draw_themed_button(
    canvas: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    rect: LogicalRect,
    label: &str,
    active: bool,
    hovered: bool,
) -> Result<(), ThemeError> {
    let phys = rect.to_physical(ctx.scale_factor);
    let palette = ThemePalette::from_manifest(manifest)?;
    let btn_px = renderer.render_widget_to_pixmap(
        ctx,
        SemanticWidget::Button {
            label: String::new(),
            hovered,
            pressed: active,
            focused: active,
        },
        phys,
    )?;
    canvas.draw_pixmap(
        phys.x,
        phys.y,
        btn_px.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    if active {
        stroke_rect(
            canvas,
            phys.x as f32,
            phys.y as f32,
            phys.width as f32,
            phys.height as f32,
            (manifest.metrics.border_width * ctx.scale_factor).max(1.0),
            palette.accent,
        );
    }
    let style = TextStyle::from_manifest(manifest).with_size_multiplier(0.88);
    let text_col = if active {
        palette.accent
    } else {
        palette.text_on_panel
    };
    draw_centered_text(
        canvas,
        text_engine,
        label,
        &style,
        ctx.scale_factor,
        color_to_rgba8(text_col),
        phys,
    );
    Ok(())
}
