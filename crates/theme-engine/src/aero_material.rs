//! Aero/Aqua/Plastik material primitives and procedural SVG wallpaper generator.
//!
//! All colors, radii, borders, and shadow tokens are sourced from [`ThemeManifest`]
//! and scaled by [`RenderContext::scale_factor`].

use resvg::tiny_skia::{
    self, Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    RadialGradient, Rect, SpreadMode, Stroke, Transform,
};
use resvg::usvg;

use crate::error::ThemeError;
use crate::manifest::ThemeManifest;
use crate::renderer::{RenderContext, RenderRect};
use crate::vector::parse_hex_color;

/// Semantic elevation tiers for multi-layer drop shadows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ElevationSurface {
    /// Docked desktop panel or taskbar.
    Panel,
    /// Standard floating application window.
    FloatingWindow,
    /// Context menu, launcher popup, or dropdown.
    PopupMenu,
    /// High-priority modal dialog or confirmation sheet.
    ModalDialog,
}

fn validate_rect(ctx: &RenderContext, rect: RenderRect) -> Result<(), ThemeError> {
    if !ctx.scale_factor.is_finite() || ctx.scale_factor <= 0.0 {
        return Err(ThemeError::InvalidContext(
            "scale_factor must be finite and positive".to_string(),
        ));
    }
    if rect.width == 0 || rect.height == 0 {
        return Err(ThemeError::InvalidContext(
            "render rect width and height must be non-zero".to_string(),
        ));
    }
    Ok(())
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color::from_rgba(
        color.red(),
        color.green(),
        color.blue(),
        (color.alpha() * alpha).clamp(0.0, 1.0),
    )
    .unwrap_or(color)
}

fn blend_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    Color::from_rgba(
        (a.red() * inv + b.red() * t).clamp(0.0, 1.0),
        (a.green() * inv + b.green() * t).clamp(0.0, 1.0),
        (a.blue() * inv + b.blue() * t).clamp(0.0, 1.0),
        (a.alpha() * inv + b.alpha() * t).clamp(0.0, 1.0),
    )
    .unwrap_or(a)
}

fn build_rounded_rect_path(
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    radius: f32,
) -> Option<tiny_skia::Path> {
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (width * 0.5).min(height * 0.5));
    if r <= 0.01 {
        let rect = Rect::from_xywh(x, y, width, height)?;
        return Some(PathBuilder::from_rect(rect));
    }

    // Cubic Bezier approximation of quarter-circle arcs (kappa = 0.55228475).
    let k = r * 0.552_284_8;
    let right = x + width;
    let bottom = y + height;

    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(right - r, y);
    pb.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    pb.line_to(right, bottom - r);
    pb.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    pb.line_to(x + r, bottom);
    pb.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

/// Draws an Aero-style double rim: an outer crisp dark border (`1px` physical)
/// plus an inset `1px` specular inner bevel using [`ThemeManifest`] tokens.
pub fn draw_aero_double_rim(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_rect(ctx, rect)?;

    let border = parse_hex_color(&manifest.colors.border)?;
    let shadow = parse_hex_color(&manifest.colors.shadow)?;
    let text = parse_hex_color(&manifest.colors.text)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;

    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    let radius = ctx.scale_px(manifest.metrics.corner_radius);

    // Outer crisp 1px physical dark rim derived from border/text/shadow tokens.
    let outer_dark = blend_color(border, text, 0.55);
    let outer_color = Color::from_rgba(
        outer_dark.red(),
        outer_dark.green(),
        outer_dark.blue(),
        outer_dark.alpha().max(shadow.alpha()).clamp(0.65, 0.95),
    )
    .unwrap_or(outer_dark);

    if w >= 2.0
        && h >= 2.0
        && let Some(outer_path) =
            build_rounded_rect_path(x + 0.5, y + 0.5, w - 1.0, h - 1.0, radius)
    {
        let mut paint = Paint::default();
        paint.set_color(outer_color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(&outer_path, &paint, &stroke, Transform::identity(), None);
    }

    // Inset 1px physical specular inner bevel using highlight token.
    if w >= 4.0
        && h >= 4.0
        && let Some(inner_path) =
            build_rounded_rect_path(x + 1.5, y + 1.5, w - 3.0, h - 3.0, (radius - 1.0).max(0.0))
    {
        let mut inner_paint = Paint::default();
        inner_paint.set_color(with_alpha(highlight, 0.78));
        inner_paint.anti_alias = true;
        let stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &inner_path,
            &inner_paint,
            &stroke,
            Transform::identity(),
            None,
        );
    }

    Ok(())
}

/// Renders a smooth radial specular highlight centered at `pointer_x` inside a
/// button or taskbar item rect, modulated by `hover_intensity` (`0.0..=1.0`).
pub fn draw_cursor_tracking_glow(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    pointer_x: f32,
    hover_intensity: f32,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_rect(ctx, rect)?;

    let intensity = if hover_intensity.is_finite() {
        hover_intensity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if intensity <= 0.001 {
        return Ok(());
    }

    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let accent = parse_hex_color(&manifest.colors.accent)?;

    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    let radius = ctx.scale_px(manifest.metrics.corner_radius);

    let clamped_px = if pointer_x.is_finite() {
        pointer_x.clamp(x, x + w)
    } else {
        x + w * 0.5
    };
    let center_y = y + h * 0.55;
    let glow_radius = (w * 0.65).max(h * 1.15).max(1.0);

    let clip_path = build_rounded_rect_path(x, y, w, h, radius)
        .ok_or_else(|| ThemeError::Render("failed to build cursor glow clip path".to_string()))?;

    if let Some(shader) = RadialGradient::new(
        Point::from_xy(clamped_px, center_y),
        Point::from_xy(clamped_px, center_y),
        glow_radius,
        vec![
            GradientStop::new(0.0, with_alpha(highlight, 0.58 * intensity)),
            GradientStop::new(0.45, with_alpha(accent, 0.24 * intensity)),
            GradientStop::new(1.0, with_alpha(highlight, 0.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(
            &clip_path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    Ok(())
}

/// Renders a soft translucent halo behind titlebar or glass text to preserve
/// legibility over busy or high-contrast wallpapers.
pub fn draw_text_halo(
    pixmap: &mut Pixmap,
    text_rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_rect(ctx, text_rect)?;

    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let surface = parse_hex_color(&manifest.colors.surface)?;
    let halo_base = blend_color(highlight, surface, 0.25);

    let x = text_rect.x as f32;
    let y = text_rect.y as f32;
    let w = text_rect.width as f32;
    let h = text_rect.height as f32;
    let pad = ctx.scale_px(manifest.metrics.padding).max(2.0);
    let base_radius = ctx.scale_px(manifest.metrics.corner_radius).max(h * 0.4);

    // Feathered outer-to-inner halo rings.
    let layers = [
        (pad * 1.15, 0.10_f32),
        (pad * 0.70, 0.18_f32),
        (pad * 0.30, 0.28_f32),
    ];
    for (expand, alpha) in layers {
        if let Some(path) = build_rounded_rect_path(
            x - expand,
            y - expand * 0.65,
            w + expand * 2.0,
            h + expand * 1.3,
            base_radius + expand * 0.5,
        ) {
            let mut paint = Paint::default();
            paint.set_color(with_alpha(halo_base, alpha));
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

    // Soft elliptical radial bloom centered on the text box.
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let rx = (w * 0.5 + pad).max(1.0);
    let ry = (h * 0.5 + pad * 0.75).max(1.0);
    let r = rx.max(ry);
    if let Some(outer_path) =
        build_rounded_rect_path(x - pad, y - pad * 0.75, w + pad * 2.0, h + pad * 1.5, r)
        && let Some(shader) = RadialGradient::new(
            Point::from_xy(cx, cy),
            Point::from_xy(cx, cy),
            r,
            vec![
                GradientStop::new(0.0, with_alpha(halo_base, 0.36)),
                GradientStop::new(0.65, with_alpha(halo_base, 0.14)),
                GradientStop::new(1.0, with_alpha(halo_base, 0.0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
    {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(
            &outer_path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    Ok(())
}

/// Renders ambient + directional key shadow layers for elevated surfaces.
pub fn draw_multi_layer_shadow(
    pixmap: &mut Pixmap,
    surface_rect: RenderRect,
    elevation: ElevationSurface,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_rect(ctx, surface_rect)?;

    let shadow = parse_hex_color(&manifest.colors.shadow)?;
    let x = surface_rect.x as f32;
    let y = surface_rect.y as f32;
    let w = surface_rect.width as f32;
    let h = surface_rect.height as f32;
    let radius = ctx.scale_px(manifest.metrics.corner_radius);

    let (ambient_spread, key_offset_y, key_spread, strength) = match elevation {
        ElevationSurface::Panel => (
            ctx.scale_px(3.0),
            ctx.scale_px(1.5),
            ctx.scale_px(2.0),
            0.55,
        ),
        ElevationSurface::PopupMenu => (
            ctx.scale_px(6.0),
            ctx.scale_px(3.0),
            ctx.scale_px(4.5),
            0.78,
        ),
        ElevationSurface::FloatingWindow => (
            ctx.scale_px(10.0),
            ctx.scale_px(5.0),
            ctx.scale_px(7.0),
            0.92,
        ),
        ElevationSurface::ModalDialog => (
            ctx.scale_px(14.0),
            ctx.scale_px(7.5),
            ctx.scale_px(10.0),
            1.05,
        ),
    };

    // Ambient omni-directional shadow (3 feathered passes).
    for (step, factor) in [(1.0_f32, 0.22_f32), (0.65, 0.34), (0.35, 0.46)] {
        let s = ambient_spread * step;
        if let Some(path) =
            build_rounded_rect_path(x - s, y - s, w + s * 2.0, h + s * 2.0, radius + s * 0.6)
        {
            let mut paint = Paint::default();
            paint.set_color(with_alpha(shadow, factor * strength));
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

    // Directional key shadow (offset downward along +Y).
    for (step, factor) in [(1.0_f32, 0.30_f32), (0.55, 0.50)] {
        let s = key_spread * step;
        let dy = key_offset_y * step;
        if let Some(path) = build_rounded_rect_path(
            x - s * 0.65,
            y + dy - s * 0.25,
            w + s * 1.3,
            h + s * 1.1,
            radius + s * 0.5,
        ) {
            let mut paint = Paint::default();
            paint.set_color(with_alpha(shadow, factor * strength));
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

    Ok(())
}

/// Renders a Krystal / Aero vertical scrollbar track and draggable thumb using
/// [`ThemeManifest`] tokens.
pub fn draw_classic_scrollbar(
    pixmap: &mut Pixmap,
    track_rect: RenderRect,
    thumb_offset_ratio: f32,
    thumb_size_ratio: f32,
    hovered: bool,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_rect(ctx, track_rect)?;

    let panel = parse_hex_color(&manifest.colors.panel)?;
    let surface = parse_hex_color(&manifest.colors.surface)?;
    let accent = parse_hex_color(&manifest.colors.accent)?;
    let border = parse_hex_color(&manifest.colors.border)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;

    let x = track_rect.x as f32;
    let y = track_rect.y as f32;
    let w = track_rect.width as f32;
    let h = track_rect.height as f32;
    let border_w = ctx.scale_px(manifest.metrics.border_width).max(1.0);
    let track_radius = ctx.scale_px(manifest.metrics.corner_radius * 0.5);

    // 1. Track recessed background + border.
    let track_path = build_rounded_rect_path(x, y, w, h, track_radius)
        .ok_or_else(|| ThemeError::Render("failed to build scrollbar track path".to_string()))?;

    let track_left = blend_color(panel, border, 0.25);
    let track_right = blend_color(surface, panel, 0.5);
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x + w, y),
        vec![
            GradientStop::new(0.0, track_left),
            GradientStop::new(1.0, track_right),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(
            &track_path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    let mut border_paint = Paint::default();
    border_paint.set_color(border);
    border_paint.anti_alias = true;
    let stroke = Stroke {
        width: border_w,
        ..Stroke::default()
    };
    pixmap.stroke_path(
        &track_path,
        &border_paint,
        &stroke,
        Transform::identity(),
        None,
    );

    // 2. Thumb geometry.
    let inset = border_w.max(1.0);
    let inner_x = x + inset;
    let inner_y = y + inset;
    let inner_w = (w - inset * 2.0).max(2.0);
    let inner_h = (h - inset * 2.0).max(2.0);

    let size_ratio = if thumb_size_ratio.is_finite() {
        thumb_size_ratio.clamp(0.08, 1.0)
    } else {
        0.25
    };
    let offset_ratio = if thumb_offset_ratio.is_finite() {
        thumb_offset_ratio.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let min_thumb_h = ctx.scale_px(16.0).min(inner_h);
    let thumb_h = (inner_h * size_ratio).max(min_thumb_h).min(inner_h);
    let travel = (inner_h - thumb_h).max(0.0);
    let thumb_y = inner_y + travel * offset_ratio;
    let thumb_radius = ctx.scale_px(manifest.metrics.corner_radius * 0.65);

    if let Some(thumb_path) =
        build_rounded_rect_path(inner_x, thumb_y, inner_w, thumb_h, thumb_radius)
    {
        let thumb_base = if hovered {
            blend_color(surface, accent, 0.42)
        } else {
            blend_color(surface, accent, 0.16)
        };
        let thumb_edge = if hovered {
            blend_color(panel, accent, 0.55)
        } else {
            blend_color(panel, border, 0.30)
        };

        if let Some(shader) = LinearGradient::new(
            Point::from_xy(inner_x, thumb_y),
            Point::from_xy(inner_x + inner_w, thumb_y),
            vec![
                GradientStop::new(0.0, blend_color(thumb_base, highlight, 0.35)),
                GradientStop::new(0.45, thumb_base),
                GradientStop::new(1.0, thumb_edge),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            pixmap.fill_path(
                &thumb_path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }

        let mut thumb_border = Paint::default();
        thumb_border.set_color(blend_color(
            border,
            accent,
            if hovered { 0.45 } else { 0.15 },
        ));
        thumb_border.anti_alias = true;
        pixmap.stroke_path(
            &thumb_path,
            &thumb_border,
            &stroke,
            Transform::identity(),
            None,
        );

        // Classic Krystal / Aero center grip ridges.
        let grip_half_w = (inner_w * 0.28).max(2.0);
        let grip_cx = inner_x + inner_w * 0.5;
        let grip_cy = thumb_y + thumb_h * 0.5;
        let ridge_gap = ctx.scale_px(3.0).max(2.0);
        if thumb_h >= ridge_gap * 4.0 {
            let mut ridge_dark = Paint::default();
            ridge_dark.set_color(with_alpha(border, 0.85));
            ridge_dark.anti_alias = false;
            let mut ridge_light = Paint::default();
            ridge_light.set_color(with_alpha(highlight, 0.85));
            ridge_light.anti_alias = false;
            let ridge_stroke = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            for idx in -1..=1 {
                let ry = grip_cy + idx as f32 * ridge_gap;
                let mut pb = PathBuilder::new();
                pb.move_to(grip_cx - grip_half_w, ry);
                pb.line_to(grip_cx + grip_half_w, ry);
                if let Some(p) = pb.finish() {
                    pixmap.stroke_path(&p, &ridge_dark, &ridge_stroke, Transform::identity(), None);
                }
                let mut pb_hl = PathBuilder::new();
                pb_hl.move_to(grip_cx - grip_half_w, ry + 1.0);
                pb_hl.line_to(grip_cx + grip_half_w, ry + 1.0);
                if let Some(p_hl) = pb_hl.finish() {
                    pixmap.stroke_path(
                        &p_hl,
                        &ridge_light,
                        &ridge_stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }
    }

    Ok(())
}

/// Converts a `tiny_skia::Color` into an SVG `#RRGGBB` hex string and `0.0..=1.0` alpha.
fn color_to_svg_rgb_alpha(color: Color) -> (String, f32) {
    let r = (color.red() * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (color.green() * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (color.blue() * 255.0).round().clamp(0.0, 255.0) as u8;
    (format!("#{r:02x}{g:02x}{b:02x}"), color.alpha())
}

fn token_svg(hex: &str, fallback: Color) -> (String, f32) {
    let c = parse_hex_color(hex).unwrap_or(fallback);
    color_to_svg_rgb_alpha(c)
}

/// Procedural SVG wallpaper generator for all `krystal` theme presets.
pub struct WallpaperGenerator;

impl WallpaperGenerator {
    /// Generates an authentic SVG wallpaper string tailored to `manifest.preset`
    /// using colors exclusively from `manifest.colors`.
    pub fn generate_svg(manifest: &ThemeManifest, width: u32, height: u32) -> String {
        let w = width.max(1);
        let h = height.max(1);
        let preset = manifest.preset.to_ascii_lowercase();

        let fallback = Color::from_rgba8(58, 110, 165, 255);
        let (title_active, _) = token_svg(&manifest.colors.titlebar_active, fallback);
        let (title_inactive, _) = token_svg(&manifest.colors.titlebar_inactive, fallback);
        let (surface, _) = token_svg(&manifest.colors.surface, fallback);
        let (panel, _) = token_svg(&manifest.colors.panel, fallback);
        let (accent, _) = token_svg(&manifest.colors.accent, fallback);
        let (highlight, _) = token_svg(&manifest.colors.highlight, fallback);
        let (border, _) = token_svg(&manifest.colors.border, fallback);
        let (shadow, _) = token_svg(&manifest.colors.shadow, fallback);

        if preset.contains("frutiger") || preset.contains("aero") {
            Self::generate_frutiger_aero_svg(
                w,
                h,
                &title_active,
                &title_inactive,
                &panel,
                &accent,
                &highlight,
                &surface,
            )
        } else if preset.contains("aqua") {
            Self::generate_aqua_fruit_svg(
                w,
                h,
                &title_active,
                &title_inactive,
                &surface,
                &panel,
                &accent,
                &highlight,
                &border,
            )
        } else if preset.contains("liquid") {
            Self::generate_liquid_glass_svg(
                w,
                h,
                &title_active,
                &title_inactive,
                &surface,
                &panel,
                &accent,
                &highlight,
            )
        } else {
            Self::generate_plastik_svg(
                w,
                h,
                &title_active,
                &title_inactive,
                &surface,
                &panel,
                &accent,
                &highlight,
                &border,
                &shadow,
            )
        }
    }

    /// Decodes a PNG wallpaper file into a `tiny_skia::Pixmap`.
    pub fn decode_png_bytes(bytes: &[u8]) -> Result<Pixmap, ThemeError> {
        Pixmap::decode_png(bytes)
            .map_err(|err| ThemeError::InvalidContext(format!("decode PNG wallpaper: {err}")))
    }

    /// Parses and rasterizes a generated wallpaper SVG into a `tiny_skia::Pixmap`.
    pub fn rasterize_wallpaper(
        manifest: &ThemeManifest,
        width: u32,
        height: u32,
    ) -> Result<Pixmap, ThemeError> {
        if width == 0 || height == 0 {
            return Err(ThemeError::InvalidContext(
                "wallpaper width and height must be non-zero".to_string(),
            ));
        }
        let svg = Self::generate_svg(manifest, width, height);
        Self::rasterize_svg(&svg, width, height)
    }

    /// Rasterizes an arbitrary SVG string into a `tiny_skia::Pixmap` of `width x height`.
    pub fn rasterize_svg(svg: &str, width: u32, height: u32) -> Result<Pixmap, ThemeError> {
        if width == 0 || height == 0 {
            return Err(ThemeError::InvalidContext(
                "wallpaper width and height must be non-zero".to_string(),
            ));
        }
        let options = usvg::Options::default();
        let tree = usvg::Tree::from_data(svg.as_bytes(), &options)
            .map_err(|e| ThemeError::Render(format!("failed to parse wallpaper SVG: {e}")))?;

        let mut pixmap = Pixmap::new(width, height).ok_or_else(|| {
            ThemeError::Render(format!(
                "failed to allocate {width}x{height} wallpaper pixmap"
            ))
        })?;

        let svg_size = tree.size();
        let sx = width as f32 / svg_size.width().max(1.0);
        let sy = height as f32 / svg_size.height().max(1.0);
        let transform = Transform::from_scale(sx, sy);
        resvg::render(&tree, transform, &mut pixmap.as_mut());

        Ok(pixmap)
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_frutiger_aero_svg(
        w: u32,
        h: u32,
        title_active: &str,
        title_inactive: &str,
        panel: &str,
        accent: &str,
        highlight: &str,
        surface: &str,
    ) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="aeroSky" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="{panel}" stop-opacity="1"/>
      <stop offset="45%" stop-color="{title_active}" stop-opacity="1"/>
      <stop offset="85%" stop-color="{accent}" stop-opacity="1"/>
      <stop offset="100%" stop-color="{title_inactive}" stop-opacity="1"/>
    </linearGradient>
    <linearGradient id="auroraWave1" x1="0%" y1="0%" x2="100%" y2="50%">
      <stop offset="0%" stop-color="{highlight}" stop-opacity="0.55"/>
      <stop offset="50%" stop-color="{accent}" stop-opacity="0.35"/>
      <stop offset="100%" stop-color="{surface}" stop-opacity="0.05"/>
    </linearGradient>
    <linearGradient id="auroraWave2" x1="100%" y1="0%" x2="0%" y2="100%">
      <stop offset="0%" stop-color="{surface}" stop-opacity="0.48"/>
      <stop offset="60%" stop-color="{title_inactive}" stop-opacity="0.22"/>
      <stop offset="100%" stop-color="{panel}" stop-opacity="0.0"/>
    </linearGradient>
    <radialGradient id="glassBubble" cx="35%" cy="30%" r="65%">
      <stop offset="0%" stop-color="{highlight}" stop-opacity="0.85"/>
      <stop offset="45%" stop-color="{accent}" stop-opacity="0.25"/>
      <stop offset="85%" stop-color="{title_active}" stop-opacity="0.18"/>
      <stop offset="100%" stop-color="{highlight}" stop-opacity="0.65"/>
    </radialGradient>
    <radialGradient id="lensFlare" cx="50%" cy="50%" r="50%">
      <stop offset="0%" stop-color="{highlight}" stop-opacity="0.95"/>
      <stop offset="35%" stop-color="{surface}" stop-opacity="0.45"/>
      <stop offset="100%" stop-color="{accent}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#aeroSky)"/>
  <!-- Aurora waves -->
  <path d="M 0 {h70} C {w25} {h45}, {w55} {h85}, {w} {h50} L {w} {h} L 0 {h} Z" fill="url(#auroraWave1)"/>
  <path d="M 0 {h55} C {w30} {h75}, {w70} {h25}, {w} {h62} L {w} {h} L 0 {h} Z" fill="url(#auroraWave2)"/>
  <path d="M 0 {h35} Q {w45} {h15} {w} {h42} L {w} {h58} Q {w50} {h30} 0 {h52} Z" fill="{highlight}" fill-opacity="0.16"/>
  <!-- Floating glass bubbles -->
  <circle cx="{w18}" cy="{h28}" r="{r_lg}" fill="url(#glassBubble)" stroke="{highlight}" stroke-opacity="0.55" stroke-width="1.5"/>
  <circle cx="{w78}" cy="{h24}" r="{r_md}" fill="url(#glassBubble)" stroke="{highlight}" stroke-opacity="0.5" stroke-width="1.2"/>
  <circle cx="{w62}" cy="{h68}" r="{r_sm}" fill="url(#glassBubble)" stroke="{highlight}" stroke-opacity="0.6" stroke-width="1"/>
  <circle cx="{w32}" cy="{h64}" r="{r_xs}" fill="url(#glassBubble)" stroke="{highlight}" stroke-opacity="0.5" stroke-width="1"/>
  <!-- Lens-flare sparkles -->
  <circle cx="{w72}" cy="{h20}" r="{r_flare}" fill="url(#lensFlare)"/>
  <path d="M {w72} {h20_top} L {w72} {h20_bot} M {w72_left} {h20} L {w72_right} {h20}" stroke="{highlight}" stroke-opacity="0.8" stroke-width="1.5"/>
  <circle cx="{w24}" cy="{h18}" r="{r_sm_flare}" fill="url(#lensFlare)"/>
</svg>"##,
            w = w,
            h = h,
            w18 = (w as f32 * 0.18) as u32,
            w24 = (w as f32 * 0.24) as u32,
            w25 = (w as f32 * 0.25) as u32,
            w30 = (w as f32 * 0.30) as u32,
            w32 = (w as f32 * 0.32) as u32,
            w45 = (w as f32 * 0.45) as u32,
            w50 = (w as f32 * 0.50) as u32,
            w55 = (w as f32 * 0.55) as u32,
            w62 = (w as f32 * 0.62) as u32,
            w70 = (w as f32 * 0.70) as u32,
            w72 = (w as f32 * 0.72) as u32,
            w72_left = (w as f32 * 0.72 - w.min(h) as f32 * 0.08).max(0.0) as u32,
            w72_right = (w as f32 * 0.72 + w.min(h) as f32 * 0.08) as u32,
            w78 = (w as f32 * 0.78) as u32,
            h15 = (h as f32 * 0.15) as u32,
            h18 = (h as f32 * 0.18) as u32,
            h20 = (h as f32 * 0.20) as u32,
            h20_top = (h as f32 * 0.20 - w.min(h) as f32 * 0.08).max(0.0) as u32,
            h20_bot = (h as f32 * 0.20 + w.min(h) as f32 * 0.08) as u32,
            h24 = (h as f32 * 0.24) as u32,
            h25 = (h as f32 * 0.25) as u32,
            h28 = (h as f32 * 0.28) as u32,
            h30 = (h as f32 * 0.30) as u32,
            h35 = (h as f32 * 0.35) as u32,
            h42 = (h as f32 * 0.42) as u32,
            h45 = (h as f32 * 0.45) as u32,
            h50 = (h as f32 * 0.50) as u32,
            h52 = (h as f32 * 0.52) as u32,
            h55 = (h as f32 * 0.55) as u32,
            h58 = (h as f32 * 0.58) as u32,
            h62 = (h as f32 * 0.62) as u32,
            h64 = (h as f32 * 0.64) as u32,
            h68 = (h as f32 * 0.68) as u32,
            h70 = (h as f32 * 0.70) as u32,
            h75 = (h as f32 * 0.75) as u32,
            h85 = (h as f32 * 0.85) as u32,
            r_lg = (w.min(h) as f32 * 0.14).max(8.0) as u32,
            r_md = (w.min(h) as f32 * 0.09).max(6.0) as u32,
            r_sm = (w.min(h) as f32 * 0.06).max(4.0) as u32,
            r_xs = (w.min(h) as f32 * 0.04).max(3.0) as u32,
            r_flare = (w.min(h) as f32 * 0.12).max(6.0) as u32,
            r_sm_flare = (w.min(h) as f32 * 0.07).max(4.0) as u32,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_aqua_fruit_svg(
        w: u32,
        h: u32,
        title_active: &str,
        title_inactive: &str,
        surface: &str,
        panel: &str,
        accent: &str,
        highlight: &str,
        border: &str,
    ) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <pattern id="aquaPinstripe" width="4" height="4" patternUnits="userSpaceOnUse">
      <rect width="4" height="2" fill="{surface}" fill-opacity="0.95"/>
      <rect y="2" width="4" height="2" fill="{panel}" fill-opacity="0.88"/>
    </pattern>
    <radialGradient id="bondiGlow" cx="28%" cy="32%" r="55%">
      <stop offset="0%" stop-color="{title_active}" stop-opacity="0.72"/>
      <stop offset="55%" stop-color="{title_inactive}" stop-opacity="0.28"/>
      <stop offset="100%" stop-color="{surface}" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="tangerineGlow" cx="76%" cy="68%" r="50%">
      <stop offset="0%" stop-color="{accent}" stop-opacity="0.68"/>
      <stop offset="60%" stop-color="{highlight}" stop-opacity="0.22"/>
      <stop offset="100%" stop-color="{panel}" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="aquaRibbon" x1="0%" y1="0%" x2="100%" y2="0%">
      <stop offset="0%" stop-color="{title_active}" stop-opacity="0.35"/>
      <stop offset="50%" stop-color="{highlight}" stop-opacity="0.55"/>
      <stop offset="100%" stop-color="{accent}" stop-opacity="0.35"/>
    </linearGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#aquaPinstripe)"/>
  <rect width="{w}" height="{h}" fill="url(#bondiGlow)"/>
  <rect width="{w}" height="{h}" fill="url(#tangerineGlow)"/>
  <path d="M 0 {h48} Q {w50} {h22} {w} {h52} L {w} {h66} Q {w50} {h36} 0 {h62} Z" fill="url(#aquaRibbon)"/>
  <circle cx="{w28}" cy="{h32}" r="{r_orb}" fill="{highlight}" fill-opacity="0.18" stroke="{border}" stroke-opacity="0.4" stroke-width="1.5"/>
</svg>"##,
            w = w,
            h = h,
            w28 = (w as f32 * 0.28) as u32,
            w50 = (w as f32 * 0.50) as u32,
            h22 = (h as f32 * 0.22) as u32,
            h32 = (h as f32 * 0.32) as u32,
            h36 = (h as f32 * 0.36) as u32,
            h48 = (h as f32 * 0.48) as u32,
            h52 = (h as f32 * 0.52) as u32,
            h62 = (h as f32 * 0.62) as u32,
            h66 = (h as f32 * 0.66) as u32,
            r_orb = (w.min(h) as f32 * 0.16).max(8.0) as u32,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_liquid_glass_svg(
        w: u32,
        h: u32,
        title_active: &str,
        title_inactive: &str,
        surface: &str,
        panel: &str,
        accent: &str,
        highlight: &str,
    ) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="liquidBase" x1="0%" y1="0%" x2="0%" y2="100%">
      <stop offset="0%" stop-color="{title_active}" stop-opacity="1"/>
      <stop offset="55%" stop-color="{title_inactive}" stop-opacity="1"/>
      <stop offset="100%" stop-color="{panel}" stop-opacity="1"/>
    </linearGradient>
    <radialGradient id="gelOrb" cx="40%" cy="35%" r="60%">
      <stop offset="0%" stop-color="{highlight}" stop-opacity="0.82"/>
      <stop offset="50%" stop-color="{accent}" stop-opacity="0.32"/>
      <stop offset="100%" stop-color="{surface}" stop-opacity="0"/>
    </radialGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#liquidBase)"/>
  <path d="M 0 {h60} C {w35} {h35}, {w65} {h80}, {w} {h45} L {w} {h} L 0 {h} Z" fill="{surface}" fill-opacity="0.32"/>
  <circle cx="{w35}" cy="{h38}" r="{r_gel}" fill="url(#gelOrb)"/>
  <circle cx="{w72}" cy="{h58}" r="{r_gel2}" fill="url(#gelOrb)"/>
</svg>"##,
            w = w,
            h = h,
            w35 = (w as f32 * 0.35) as u32,
            w65 = (w as f32 * 0.65) as u32,
            w72 = (w as f32 * 0.72) as u32,
            h35 = (h as f32 * 0.35) as u32,
            h38 = (h as f32 * 0.38) as u32,
            h45 = (h as f32 * 0.45) as u32,
            h58 = (h as f32 * 0.58) as u32,
            h60 = (h as f32 * 0.60) as u32,
            h80 = (h as f32 * 0.80) as u32,
            r_gel = (w.min(h) as f32 * 0.22).max(10.0) as u32,
            r_gel2 = (w.min(h) as f32 * 0.16).max(8.0) as u32,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn generate_plastik_svg(
        w: u32,
        h: u32,
        title_active: &str,
        title_inactive: &str,
        surface: &str,
        panel: &str,
        accent: &str,
        highlight: &str,
        border: &str,
        shadow: &str,
    ) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">
  <defs>
    <linearGradient id="plastikSlate" x1="0%" y1="0%" x2="100%" y2="100%">
      <stop offset="0%" stop-color="{title_active}" stop-opacity="1"/>
      <stop offset="52%" stop-color="{accent}" stop-opacity="1"/>
      <stop offset="100%" stop-color="{title_inactive}" stop-opacity="1"/>
    </linearGradient>
    <linearGradient id="plastikSheen" x1="0%" y1="0%" x2="0%" y2="100%">
      <stop offset="0%" stop-color="{highlight}" stop-opacity="0.28"/>
      <stop offset="50%" stop-color="{surface}" stop-opacity="0.06"/>
      <stop offset="100%" stop-color="{shadow}" stop-opacity="0.24"/>
    </linearGradient>
  </defs>
  <rect width="{w}" height="{h}" fill="url(#plastikSlate)"/>
  <polygon points="0,0 {w68},0 {w38},{h} 0,{h}" fill="url(#plastikSheen)"/>
  <rect x="{w10}" y="{h15}" width="{w80}" height="{h70}" rx="4" fill="{panel}" fill-opacity="0.10" stroke="{border}" stroke-opacity="0.35" stroke-width="1"/>
</svg>"##,
            w = w,
            h = h,
            w10 = (w as f32 * 0.10) as u32,
            w38 = (w as f32 * 0.38) as u32,
            w68 = (w as f32 * 0.68) as u32,
            w80 = (w as f32 * 0.80) as u32,
            h15 = (h as f32 * 0.15) as u32,
            h70 = (h as f32 * 0.70) as u32,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn non_zero_pixels(pixmap: &Pixmap) -> usize {
        pixmap.data().chunks_exact(4).filter(|px| px[3] > 0).count()
    }

    fn load_theme_preset(filename: &str) -> ThemeManifest {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../themes")
            .join(filename);
        let raw = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        ThemeManifest::from_toml_str(&raw)
            .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
    }

    #[test]
    fn primitives_render_non_empty_at_1x_and_2x() {
        let manifest = load_theme_preset("frutiger-aero.toml");

        for scale in [1.0_f32, 2.0_f32] {
            let w = (240.0 * scale) as u32;
            let h = (180.0 * scale) as u32;
            let ctx = RenderContext::new(scale, w, h);

            // 1. draw_aero_double_rim
            let mut pix_rim = Pixmap::new(w, h).unwrap();
            let rect = RenderRect {
                x: (12.0 * scale) as i32,
                y: (12.0 * scale) as i32,
                width: (180.0 * scale) as u32,
                height: (48.0 * scale) as u32,
            };
            draw_aero_double_rim(&mut pix_rim, rect, &manifest, &ctx).unwrap();
            assert!(
                non_zero_pixels(&pix_rim) > 0,
                "draw_aero_double_rim produced empty buffer at {scale}x"
            );

            // 2. draw_cursor_tracking_glow
            let mut pix_glow = Pixmap::new(w, h).unwrap();
            draw_cursor_tracking_glow(
                &mut pix_glow,
                rect,
                rect.x as f32 + rect.width as f32 * 0.65,
                0.85,
                &manifest,
                &ctx,
            )
            .unwrap();
            assert!(
                non_zero_pixels(&pix_glow) > 0,
                "draw_cursor_tracking_glow produced empty buffer at {scale}x"
            );

            // 3. draw_text_halo
            let mut pix_halo = Pixmap::new(w, h).unwrap();
            let text_rect = RenderRect {
                x: (24.0 * scale) as i32,
                y: (24.0 * scale) as i32,
                width: (120.0 * scale) as u32,
                height: (18.0 * scale) as u32,
            };
            draw_text_halo(&mut pix_halo, text_rect, &manifest, &ctx).unwrap();
            assert!(
                non_zero_pixels(&pix_halo) > 0,
                "draw_text_halo produced empty buffer at {scale}x"
            );

            // 4. draw_multi_layer_shadow across all ElevationSurface variants
            for elevation in [
                ElevationSurface::Panel,
                ElevationSurface::FloatingWindow,
                ElevationSurface::PopupMenu,
                ElevationSurface::ModalDialog,
            ] {
                let mut pix_shadow = Pixmap::new(w, h).unwrap();
                let surface_rect = RenderRect {
                    x: (24.0 * scale) as i32,
                    y: (24.0 * scale) as i32,
                    width: (140.0 * scale) as u32,
                    height: (90.0 * scale) as u32,
                };
                draw_multi_layer_shadow(&mut pix_shadow, surface_rect, elevation, &manifest, &ctx)
                    .unwrap();
                assert!(
                    non_zero_pixels(&pix_shadow) > 0,
                    "draw_multi_layer_shadow({elevation:?}) produced empty buffer at {scale}x"
                );
            }

            // 5. draw_classic_scrollbar
            let mut pix_sb = Pixmap::new(w, h).unwrap();
            let track_rect = RenderRect {
                x: (16.0 * scale) as i32,
                y: (12.0 * scale) as i32,
                width: (16.0 * scale) as u32,
                height: (140.0 * scale) as u32,
            };
            draw_classic_scrollbar(&mut pix_sb, track_rect, 0.35, 0.28, true, &manifest, &ctx)
                .unwrap();
            assert!(
                non_zero_pixels(&pix_sb) > 0,
                "draw_classic_scrollbar produced empty buffer at {scale}x"
            );
        }
    }

    #[test]
    fn wallpaper_generator_produces_valid_svgs_and_pixmaps_for_all_presets() {
        let presets = [
            ("frutiger-aero.toml", "aeroSky"),
            ("aqua-fruit-2000.toml", "aquaPinstripe"),
            ("liquid-glass.toml", "liquidBase"),
            ("plastik.toml", "plastikSlate"),
        ];

        for (file, expected_marker) in presets {
            let manifest = load_theme_preset(file);
            let svg = WallpaperGenerator::generate_svg(&manifest, 320, 180);
            assert!(svg.contains("<svg"), "{file}: missing <svg root");
            assert!(
                svg.contains(expected_marker),
                "{file}: expected marker '{expected_marker}' in generated SVG"
            );

            let pixmap = WallpaperGenerator::rasterize_wallpaper(&manifest, 320, 180)
                .unwrap_or_else(|e| panic!("{file}: rasterize failed: {e}"));
            assert_eq!(pixmap.width(), 320);
            assert_eq!(pixmap.height(), 180);
            assert_eq!(
                non_zero_pixels(&pixmap),
                320 * 180,
                "{file}: expected fully opaque/filled wallpaper pixmap"
            );
        }
    }
}
