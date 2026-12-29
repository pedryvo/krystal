//! Shared HiDPI vector rendering and layout helpers for `app-utils`.

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, SemanticWidget, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer,
};
use tiny_skia::{
    Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};

/// Logical-pixel rectangle used for layout and hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn to_physical(self, ctx: &RenderContext) -> RenderRect {
        RenderRect {
            x: ctx.scale_px(self.x).round() as i32,
            y: ctx.scale_px(self.y).round() as i32,
            width: ctx.scale_px_rounded(self.w).max(1),
            height: ctx.scale_px_rounded(self.h).max(1),
        }
    }
}

/// Parsed semantic colors from [`ThemeManifest`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct ThemeColors {
    pub surface: Color,
    pub panel: Color,
    pub accent: Color,
    pub text: Color,
    pub text_on_panel: Color,
    pub text_on_titlebar: Color,
    pub text_on_accent: Color,
    pub text_muted: Color,
    pub border: Color,
    pub highlight: Color,
    pub status_success: Color,
    pub status_danger: Color,
}

impl ThemeColors {
    pub fn from_manifest(manifest: &ThemeManifest) -> Result<Self, ThemeError> {
        let c = &manifest.colors;
        Ok(Self {
            surface: parse_hex_color(&c.surface)?,
            panel: parse_hex_color(&c.panel)?,
            accent: parse_hex_color(&c.accent)?,
            text: parse_hex_color(&c.text)?,
            text_on_panel: parse_hex_color(&c.text_on_panel)?,
            text_on_titlebar: parse_hex_color(&c.text_on_titlebar)?,
            text_on_accent: parse_hex_color(&c.text_on_accent)?,
            text_muted: parse_hex_color(&c.text_muted)?,
            border: parse_hex_color(&c.border)?,
            highlight: parse_hex_color(&c.highlight)?,
            status_success: parse_hex_color(&c.status_success)?,
            status_danger: parse_hex_color(&c.status_danger)?,
        })
    }
}

pub(crate) fn color_to_rgba(color: Color) -> [u8; 4] {
    [
        (color.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

pub(crate) fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

pub(crate) fn draw_surface_rect(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    ctx: &RenderContext,
    surface: SemanticSurface,
    rect: LogicalRect,
) -> Result<(), ThemeError> {
    let phys = rect.to_physical(ctx);
    let rendered = renderer.render_surface_to_pixmap(ctx, surface, phys)?;
    pixmap.draw_pixmap(
        phys.x,
        phys.y,
        rendered.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(())
}

pub(crate) fn draw_widget_rect(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    ctx: &RenderContext,
    widget: SemanticWidget,
    rect: LogicalRect,
) -> Result<(), ThemeError> {
    let phys = rect.to_physical(ctx);
    let rendered = renderer.render_widget_to_pixmap(ctx, widget, phys)?;
    pixmap.draw_pixmap(
        phys.x,
        phys.y,
        rendered.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_button(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    rect: LogicalRect,
    label: &str,
    active: bool,
    hovered: bool,
    pressed: bool,
) -> Result<(), ThemeError> {
    draw_widget_rect(
        pixmap,
        renderer,
        ctx,
        SemanticWidget::Button {
            label: label.to_string(),
            pressed: pressed || active,
            hovered,
            focused: active,
        },
        rect,
    )?;

    let colors = ThemeColors::from_manifest(manifest)?;
    if active {
        stroke_logical_rect(pixmap, ctx, rect, colors.accent, 1.5);
    }

    let style = TextStyle::from_manifest(manifest).with_size_multiplier(0.92);
    let rgba = if active {
        color_to_rgba(colors.accent)
    } else {
        color_to_rgba(colors.text)
    };
    draw_centered_text(
        pixmap,
        text_engine,
        label,
        &style,
        ctx.scale_factor,
        rgba,
        rect.to_physical(ctx),
    );
    Ok(())
}

pub(crate) fn draw_titlebar(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    title: &str,
    logical_w: u32,
) -> Result<f32, ThemeError> {
    let title_h = manifest.metrics.titlebar_height.max(26.0);
    let title_rect = LogicalRect::new(0.0, 0.0, logical_w as f32, title_h);
    draw_surface_rect(
        pixmap,
        renderer,
        ctx,
        SemanticSurface::Titlebar { active: true },
        title_rect,
    )?;

    let colors = ThemeColors::from_manifest(manifest)?;
    let style = TextStyle::from_manifest(manifest).with_size_multiplier(1.0);
    let pad = ctx.scale_px(manifest.metrics.padding);
    let phys_h = ctx.scale_px(title_h);
    let metrics = text_engine.measure_text_with_style(title, &style, ctx.scale_factor);
    let text_y = ((phys_h - metrics.height as f32) * 0.5).round().max(0.0) as i32;
    draw_text_at(
        pixmap,
        text_engine,
        title,
        &style,
        ctx.scale_factor,
        color_to_rgba(colors.text_on_titlebar),
        pad.round() as i32,
        text_y,
    );
    Ok(title_h)
}

pub(crate) fn fill_logical_rect(
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    rect: LogicalRect,
    color: Color,
) {
    let x = ctx.scale_px(rect.x);
    let y = ctx.scale_px(rect.y);
    let w = ctx.scale_px(rect.w).max(1.0);
    let h = ctx.scale_px(rect.h).max(1.0);
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        let mut paint = Paint::default();
        paint.set_color(color);
        pixmap.fill_rect(r, &paint, Transform::identity(), None);
    }
}

pub(crate) fn stroke_logical_rect(
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    rect: LogicalRect,
    color: Color,
    logical_width: f32,
) {
    let x = ctx.scale_px(rect.x);
    let y = ctx.scale_px(rect.y);
    let w = ctx.scale_px(rect.w).max(1.0);
    let h = ctx.scale_px(rect.h).max(1.0);
    if let Some(r) = Rect::from_xywh(x, y, w, h) {
        let path = PathBuilder::from_rect(r);
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: ctx.scale_px(logical_width).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

pub(crate) fn fill_physical_circle(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Color,
) {
    if let Some(path) = PathBuilder::from_circle(cx, cy, radius.max(1.0)) {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_text_at(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    dst_x: i32,
    dst_y: i32,
) {
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, rgba);
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    blit_rgba_over(
        pixmap,
        &raster.pixels,
        raster.width,
        raster.height,
        dst_x,
        dst_y,
    );
}

pub(crate) fn draw_centered_text(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    bounds: RenderRect,
) {
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, rgba);
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    let dx = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let dy = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    blit_rgba_over(pixmap, &raster.pixels, raster.width, raster.height, dx, dy);
}

pub(crate) fn blit_rgba_over(
    dst: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let dst_data = dst.data_mut();

    for sy in 0..src_h as i32 {
        let ty = dst_y + sy;
        if ty < 0 || ty >= dst_h {
            continue;
        }
        for sx in 0..src_w as i32 {
            let tx = dst_x + sx;
            if tx < 0 || tx >= dst_w {
                continue;
            }
            let s_idx = ((sy as u32 * src_w + sx as u32) * 4) as usize;
            let a = src_rgba[s_idx + 3] as u32;
            if a == 0 {
                continue;
            }
            let d_idx = ((ty as u32 * dst_w as u32 + tx as u32) * 4) as usize;
            let inv_a = 255 - a;
            let sr = (src_rgba[s_idx] as u32 * a + 127) / 255;
            let sg = (src_rgba[s_idx + 1] as u32 * a + 127) / 255;
            let sb = (src_rgba[s_idx + 2] as u32 * a + 127) / 255;
            dst_data[d_idx] = (sr + (dst_data[d_idx] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 1] =
                (sg + (dst_data[d_idx + 1] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 2] =
                (sb + (dst_data[d_idx + 2] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 3] =
                (a + (dst_data[d_idx + 3] as u32 * inv_a + 127) / 255).min(255) as u8;
        }
    }
}
