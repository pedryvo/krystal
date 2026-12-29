//! Shared theme-derived rendering and layout helpers for `app-utils` windows.

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget, TextEngine,
    TextStyle, ThemeError, ThemeManifest, VectorThemeRenderer,
};
use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};

pub const KEYSYM_BACKSPACE: u32 = 0xff08;
pub const KEYSYM_TAB: u32 = 0xff09;
pub const KEYSYM_RETURN: u32 = 0xff0d;
pub const KEYSYM_ESCAPE: u32 = 0xff1b;
pub const KEYSYM_DELETE: u32 = 0xffff;
pub const KEYSYM_UP: u32 = 0xff52;
pub const KEYSYM_DOWN: u32 = 0xff54;
pub const KEYSYM_KP_ENTER: u32 = 0xff8d;
pub const KEYSYM_SPACE: u32 = 0x0020;

/// Converts a theme hex color token into `[r, g, b, a]` bytes.
pub fn parse_rgba_bytes(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ])
}

/// Builds a rounded rectangle `tiny_skia::Path`.
pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 0.01 {
        return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Fills and optionally strokes a rounded rectangle.
pub fn draw_rounded_box(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    radius: f32,
    fill: Color,
    stroke: Option<(Color, f32)>,
) {
    let Some(path) = rounded_rect_path(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
        radius,
    ) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(fill);
    paint.anti_alias = true;
    pixmap.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );

    if let Some((stroke_color, stroke_w)) = stroke
        && stroke_w > 0.0
    {
        let mut sp = Paint::default();
        sp.set_color(stroke_color);
        sp.anti_alias = true;
        let st = Stroke {
            width: stroke_w,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &sp, &st, Transform::identity(), None);
    }
}

/// Composites a sub-pixmap onto `dst` at `(dst_x, dst_y)`.
pub fn composite_pixmap(dst: &mut Pixmap, src: &Pixmap, dst_x: i32, dst_y: i32) {
    dst.draw_pixmap(
        dst_x,
        dst_y,
        src.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// Renders the window frame and titlebar using `VectorThemeRenderer`, returning the content `RenderRect`.
pub fn render_window_chrome(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    title: &str,
) -> Result<RenderRect, ThemeError> {
    let metrics = ScaledMetrics::from_manifest(manifest, ctx);
    let full_rect = RenderRect {
        x: 0,
        y: 0,
        width: ctx.physical_width.max(1),
        height: ctx.physical_height.max(1),
    };
    let frame = renderer.render_surface_to_pixmap(
        ctx,
        SemanticSurface::WindowFrame { active: true },
        full_rect,
    )?;
    composite_pixmap(pixmap, &frame, 0, 0);

    let titlebar_h = (metrics.titlebar_height.round() as u32)
        .max(1)
        .min(full_rect.height);
    let titlebar_rect = RenderRect {
        x: 0,
        y: 0,
        width: full_rect.width,
        height: titlebar_h,
    };
    let titlebar = renderer.render_surface_to_pixmap(
        ctx,
        SemanticSurface::Titlebar { active: true },
        titlebar_rect,
    )?;
    composite_pixmap(pixmap, &titlebar, 0, 0);

    let title_rgba = parse_rgba_bytes(&manifest.colors.text_on_titlebar)?;
    let title_style = TextStyle::from_manifest(manifest).with_size_multiplier(
        manifest.text.type_scale.subtitle_pt / manifest.text.base_size_pt.max(1.0),
    );
    let title_raster =
        text_engine.rasterize_text_with_style(title, &title_style, ctx.scale_factor, title_rgba);
    if title_raster.width > 0 && title_raster.height > 0 {
        let pad = metrics.padding.round() as i32;
        let tx = pad;
        let ty = ((titlebar_h as i32 - title_raster.height as i32) / 2).max(0);
        blit_rgba_over(
            pixmap,
            &title_raster.pixels,
            title_raster.width,
            title_raster.height,
            tx,
            ty,
        );
    }

    let pad = metrics.padding.round() as i32;
    let content_x = pad;
    let content_y = titlebar_h as i32 + pad;
    let content_w = (full_rect.width as i32 - pad * 2).max(1) as u32;
    let content_h = (full_rect.height as i32 - content_y - pad).max(1) as u32;
    Ok(RenderRect {
        x: content_x,
        y: content_y,
        width: content_w,
        height: content_h,
    })
}

/// Renders a themed button via `VectorThemeRenderer::render_widget_to_pixmap` and `TextEngine`.
#[allow(clippy::too_many_arguments)]
pub fn render_themed_button(
    pixmap: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    bounds: RenderRect,
    label: &str,
    pressed: bool,
    hovered: bool,
    accent: bool,
) -> Result<(), ThemeError> {
    if bounds.width == 0 || bounds.height == 0 {
        return Ok(());
    }
    if accent {
        let accent_col = parse_hex_color(&manifest.colors.accent)?;
        let border_col = parse_hex_color(&manifest.colors.border)?;
        let fill = if pressed {
            Color::from_rgba(
                accent_col.red() * 0.85,
                accent_col.green() * 0.85,
                accent_col.blue() * 0.85,
                accent_col.alpha(),
            )
            .unwrap_or(accent_col)
        } else if hovered {
            Color::from_rgba(
                (accent_col.red() * 1.12).min(1.0),
                (accent_col.green() * 1.12).min(1.0),
                (accent_col.blue() * 1.12).min(1.0),
                accent_col.alpha(),
            )
            .unwrap_or(accent_col)
        } else {
            accent_col
        };
        let radius = ctx.scale_px(manifest.metrics.corner_radius);
        let bw = ctx.scale_px(manifest.metrics.border_width).max(1.0);
        draw_rounded_box(pixmap, bounds, radius, fill, Some((border_col, bw)));
    } else {
        let btn_px = renderer.render_widget_to_pixmap(
            ctx,
            SemanticWidget::Button {
                label: label.to_string(),
                pressed,
                hovered,
                focused: false,
            },
            bounds,
        )?;
        composite_pixmap(pixmap, &btn_px, bounds.x, bounds.y);
    }

    let text_rgba = if accent {
        parse_rgba_bytes(&manifest.colors.text_on_accent)?
    } else {
        parse_rgba_bytes(&manifest.colors.text)?
    };
    let style = TextStyle::from_manifest(manifest);
    draw_centered_text(
        pixmap,
        text_engine,
        label,
        &style,
        ctx.scale_factor,
        text_rgba,
        bounds,
    );
    Ok(())
}

/// Draws text at `(dst_x, dst_y)` in physical pixels.
#[allow(clippy::too_many_arguments)]
pub fn draw_text(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    dst_x: i32,
    dst_y: i32,
) {
    if text.is_empty() {
        return;
    }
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

/// Draws text centered within `bounds` in physical pixels.
pub fn draw_centered_text(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    bounds: RenderRect,
) {
    if text.is_empty() {
        return;
    }
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, rgba);
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    let dx = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let dy = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    blit_rgba_over(pixmap, &raster.pixels, raster.width, raster.height, dx, dy);
}

/// Alpha-blends straight-alpha RGBA8 pixels onto a premultiplied `tiny_skia::Pixmap`.
pub fn blit_rgba_over(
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

/// Checks whether `(px, py)` in physical pixels is inside `rect`.
pub fn rect_contains(rect: RenderRect, px: i32, py: i32) -> bool {
    px >= rect.x
        && px < rect.x + rect.width as i32
        && py >= rect.y
        && py < rect.y + rect.height as i32
}
