use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use resvg::tiny_skia::{
    self, Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    PremultipliedColorU8, Rect, SpreadMode, Stroke, Transform,
};
use resvg::usvg;

use crate::error::ThemeError;
use crate::manifest::{ThemeManifest, WindowButtonLayout, WindowButtonStyle};
use crate::renderer::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget, ThemeRenderer,
};
use crate::text::{RasterizedText, TextEngine};

/// Parses a `#RGB`, `#RRGGBB`, or `#RRGGBBAA` hex color string into a `tiny_skia::Color`.
pub fn parse_hex_color(hex: &str) -> Result<Color, ThemeError> {
    let trimmed = hex.trim();
    let raw = trimmed.strip_prefix('#').unwrap_or(trimmed);

    let parse_byte = |s: &str| {
        u8::from_str_radix(s, 16)
            .map_err(|_| ThemeError::InvalidContext(format!("invalid hex color token: {hex}")))
    };

    let (r, g, b, a) = match raw.len() {
        3 => {
            let r = parse_byte(&raw[0..1])? * 17;
            let g = parse_byte(&raw[1..2])? * 17;
            let b = parse_byte(&raw[2..3])? * 17;
            (r, g, b, 255)
        }
        6 => {
            let r = parse_byte(&raw[0..2])?;
            let g = parse_byte(&raw[2..4])?;
            let b = parse_byte(&raw[4..6])?;
            (r, g, b, 255)
        }
        8 => {
            let r = parse_byte(&raw[0..2])?;
            let g = parse_byte(&raw[2..4])?;
            let b = parse_byte(&raw[4..6])?;
            let a = parse_byte(&raw[6..8])?;
            (r, g, b, a)
        }
        _ => {
            return Err(ThemeError::InvalidContext(format!(
                "unsupported hex color length: {hex}"
            )));
        }
    };

    Ok(Color::from_rgba8(r, g, b, a))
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

fn scale_rgb(color: Color, factor: f32) -> Color {
    Color::from_rgba(
        (color.red() * factor).clamp(0.0, 1.0),
        (color.green() * factor).clamp(0.0, 1.0),
        (color.blue() * factor).clamp(0.0, 1.0),
        color.alpha(),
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

fn validate_bounds(ctx: &RenderContext, bounds: RenderRect) -> Result<(), ThemeError> {
    if !ctx.scale_factor.is_finite() || ctx.scale_factor <= 0.0 {
        return Err(ThemeError::InvalidContext(
            "scale_factor must be finite and positive".to_string(),
        ));
    }
    if bounds.width == 0 || bounds.height == 0 {
        return Err(ThemeError::InvalidContext(
            "render bounds width and height must be non-zero".to_string(),
        ));
    }
    Ok(())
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

    // Approximate circular arcs with cubic Beziers (kappa = 0.55228475).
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

fn stroke_line(pixmap: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width.max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

/// HiDPI-aware SVG/SVGZ icon rasterization cache backed by `resvg` and `tiny-skia::Pixmap`.
///
/// Icons are cached by `(icon_id, physical_px)` so `16x16`..`96x96` logical sizes multiplied
/// by any `scale_factor` are rasterized once at exact physical pixel resolution.
#[derive(Debug, Default)]
pub struct IconCache {
    cache: HashMap<(String, u32), Arc<Pixmap>>,
    manifest_paths: HashMap<String, PathBuf>,
}

impl IconCache {
    /// Creates an empty `IconCache` with built-in fallback SVG shapes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates an `IconCache` and indexes scalable SVG/SVGZ paths from `assets/manifest.json`
    /// under `workspace_root/reference/` when present.
    pub fn from_workspace_root(workspace_root: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let root = workspace_root.as_ref();
        let mut cache = Self::new();
        let manifest_path = root.join("assets").join("manifest.json");
        if !manifest_path.exists() {
            return Ok(cache);
        }

        let raw = fs::read_to_string(&manifest_path).map_err(|e| {
            ThemeError::Render(format!("failed to read {}: {e}", manifest_path.display()))
        })?;
        let parsed: serde_json::Value = serde_json::from_str(&raw).map_err(|e| {
            ThemeError::Render(format!("failed to parse {}: {e}", manifest_path.display()))
        })?;

        let reference_dir = root.join("reference");
        if let Some(crystal_obj) = parsed.get("crystal_svg").and_then(|v| v.as_object()) {
            cache.index_icon_group(crystal_obj, root, &reference_dir);
        }
        if let Some(icons_obj) = parsed.get("icons").and_then(|v| v.as_object()) {
            cache.index_icon_group(icons_obj, root, &reference_dir);
        }

        Ok(cache)
    }

    fn index_icon_group(
        &mut self,
        group: &serde_json::Map<String, serde_json::Value>,
        root: &Path,
        reference_dir: &Path,
    ) {
        for (key, value) in group {
            let Some(obj) = value.as_object() else {
                continue;
            };
            if let Some(paths_obj) = obj.get("paths").and_then(|v| v.as_object()) {
                if let Some(sc_list) = paths_obj.get("sc").and_then(|v| v.as_array())
                    && let Some(rel_path) = sc_list.first().and_then(|v| v.as_str())
                {
                    let vendored_path = root.join(rel_path);
                    let full_path = if vendored_path.exists() {
                        vendored_path
                    } else {
                        reference_dir.join(rel_path)
                    };
                    if full_path.exists() {
                        self.manifest_paths.insert(key.clone(), full_path.clone());
                        if let Some(icon_id) = obj.get("icon_id").and_then(|v| v.as_str()) {
                            self.manifest_paths.insert(icon_id.to_string(), full_path);
                        }
                    }
                }
            } else {
                self.index_icon_group(obj, root, reference_dir);
            }
        }
    }

    /// Returns the number of cached rasterized icon entries.
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Returns `true` if no icons have been rasterized yet.
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    /// Clears all cached `Pixmap` entries.
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    /// Computes exact physical pixel dimension for a logical icon size and `scale_factor`.
    pub fn physical_icon_size(logical_size: u32, scale_factor: f32) -> u32 {
        let safe_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let clamped_logical = logical_size.clamp(16, 96) as f32;
        (clamped_logical * safe_scale).round().max(1.0) as u32
    }

    /// Rasterizes `svg_data` (plain SVG or gzipped SVGZ) at `logical_size * scale_factor`
    /// and caches the resulting `Pixmap`.
    pub fn get_or_rasterize_svg(
        &mut self,
        icon_id: &str,
        svg_data: &[u8],
        logical_size: u32,
        scale_factor: f32,
    ) -> Result<Arc<Pixmap>, ThemeError> {
        let physical_px = Self::physical_icon_size(logical_size, scale_factor);
        let key = (icon_id.to_string(), physical_px);
        if let Some(existing) = self.cache.get(&key) {
            return Ok(Arc::clone(existing));
        }

        let options = usvg::Options::default();
        let tree = usvg::Tree::from_data(svg_data, &options)
            .map_err(|e| ThemeError::Render(format!("failed to parse SVG '{icon_id}': {e}")))?;

        let mut pixmap = Pixmap::new(physical_px, physical_px).ok_or_else(|| {
            ThemeError::Render(format!(
                "failed to allocate {physical_px}x{physical_px} icon pixmap"
            ))
        })?;

        let svg_size = tree.size();
        let sx = physical_px as f32 / svg_size.width().max(1.0);
        let sy = physical_px as f32 / svg_size.height().max(1.0);
        let scale = sx.min(sy);
        let tx = (physical_px as f32 - svg_size.width() * scale) * 0.5;
        let ty = (physical_px as f32 - svg_size.height() * scale) * 0.5;
        let transform = Transform::from_translate(tx, ty).pre_scale(scale, scale);

        resvg::render(&tree, transform, &mut pixmap.as_mut());

        let arc = Arc::new(pixmap);
        self.cache.insert(key, Arc::clone(&arc));
        Ok(arc)
    }

    /// Loads an icon from indexed `assets/manifest.json` / `reference/` SVG/SVGZ files if present,
    /// or falls back to a built-in vector SVG shape.
    pub fn get_or_load_icon(
        &mut self,
        icon_id: &str,
        logical_size: u32,
        scale_factor: f32,
    ) -> Result<Arc<Pixmap>, ThemeError> {
        let physical_px = Self::physical_icon_size(logical_size, scale_factor);
        let key = (icon_id.to_string(), physical_px);
        if let Some(existing) = self.cache.get(&key) {
            return Ok(Arc::clone(existing));
        }

        if let Some(path) = self.manifest_paths.get(icon_id).cloned()
            && let Ok(bytes) = fs::read(&path)
            && let Ok(pixmap) =
                self.get_or_rasterize_svg(icon_id, &bytes, logical_size, scale_factor)
        {
            return Ok(pixmap);
        }

        let fallback = fallback_svg_for_icon(icon_id);
        self.get_or_rasterize_svg(icon_id, fallback.as_bytes(), logical_size, scale_factor)
    }
}

fn fallback_svg_for_icon(icon_id: &str) -> &'static str {
    let lower = icon_id.to_ascii_lowercase();
    if lower.contains("folder") || lower.contains("dir") {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <path d="M6 14h20l6 6h26a4 4 0 0 1 4 4v26a4 4 0 0 1-4 4H6a4 4 0 0 1-4-4V18a4 4 0 0 1 4-4z" fill="#4A90D9" stroke="#1F4E79" stroke-width="2"/>
  <path d="M4 22h56v26a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V22z" fill="#6BB0F0"/>
</svg>"##
    } else if lower.contains("close") {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <circle cx="32" cy="32" r="26" fill="#D94A4A" stroke="#7A1C1C" stroke-width="3"/>
  <path d="M21 21 L43 43 M43 21 L21 43" stroke="#FFFFFF" stroke-width="5" stroke-linecap="round"/>
</svg>"##
    } else if lower.contains("file") || lower.contains("doc") {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <path d="M14 6h24l12 12v40H14z" fill="#F4F6F9" stroke="#5A6878" stroke-width="2.5"/>
  <path d="M38 6v12h12z" fill="#CBD3DC"/>
  <path d="M20 28h24M20 36h24M20 44h16" stroke="#7A8694" stroke-width="3" stroke-linecap="round"/>
</svg>"##
    } else {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64">
  <rect x="8" y="8" width="48" height="48" rx="10" fill="#3A6EA5" stroke="#1E3F66" stroke-width="3"/>
  <circle cx="32" cy="32" r="12" fill="#FFFFFF" fill-opacity="0.88"/>
</svg>"##
    }
}

/// Draws a Krystal Plastik-style surface or button with a subtle vertical gradient and 1px physical 3D bevels.
pub fn draw_plastik_bevel(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    pressed: bool,
) -> Result<(), ThemeError> {
    validate_bounds(ctx, rect)?;

    let surface = parse_hex_color(&manifest.colors.surface)?;
    let panel = parse_hex_color(&manifest.colors.panel)?;
    let border = parse_hex_color(&manifest.colors.border)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let shadow = parse_hex_color(&manifest.colors.shadow)?;

    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    let radius = ctx.scale_px(manifest.metrics.corner_radius);
    let border_w = ctx.scale_px(manifest.metrics.border_width).max(1.0);

    let path = build_rounded_rect_path(x, y, w, h, radius)
        .ok_or_else(|| ThemeError::Render("failed to build plastik bevel path".to_string()))?;

    let (top_color, bottom_color) = if pressed {
        (scale_rgb(panel, 0.90), surface)
    } else {
        (blend_color(surface, highlight, 0.35), panel)
    };

    if let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x, y + h),
        vec![
            GradientStop::new(0.0, top_color),
            GradientStop::new(1.0, bottom_color),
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
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // 1px physical 3D inner bevels (top/left vs bottom/right).
    let inset = border_w.max(1.0);
    let (bevel_tl, bevel_br) = if pressed {
        (with_alpha(shadow, 0.55), with_alpha(highlight, 0.65))
    } else {
        (with_alpha(highlight, 0.80), with_alpha(shadow, 0.45))
    };

    if w > inset * 2.0 && h > inset * 2.0 {
        stroke_line(
            pixmap,
            x + inset,
            y + inset,
            x + w - inset,
            y + inset,
            bevel_tl,
            1.0,
        );
        stroke_line(
            pixmap,
            x + inset,
            y + inset,
            x + inset,
            y + h - inset,
            bevel_tl,
            1.0,
        );
        stroke_line(
            pixmap,
            x + inset,
            y + h - inset,
            x + w - inset,
            y + h - inset,
            bevel_br,
            1.0,
        );
        stroke_line(
            pixmap,
            x + w - inset,
            y + inset,
            x + w - inset,
            y + h - inset,
            bevel_br,
            1.0,
        );
    }

    let mut border_paint = Paint::default();
    border_paint.set_color(border);
    border_paint.anti_alias = true;
    let stroke = Stroke {
        width: border_w,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &border_paint, &stroke, Transform::identity(), None);
    Ok(())
}

/// Draws an Aqua-style specular pill button (Bondi/Tangerine/etc. from `manifest.colors.accent`)
/// with an upper glossy highlight and optional horizontal pinstripe texture.
pub fn draw_aqua_pill(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    pinstripe: bool,
    pressed: bool,
) -> Result<(), ThemeError> {
    validate_bounds(ctx, rect)?;

    let accent = parse_hex_color(&manifest.colors.accent)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let border = parse_hex_color(&manifest.colors.border)?;

    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    let pill_radius = (h * 0.5).max(ctx.scale_px(manifest.metrics.corner_radius));
    let border_w = ctx.scale_px(manifest.metrics.border_width).max(1.0);

    let pill_path = build_rounded_rect_path(x, y, w, h, pill_radius)
        .ok_or_else(|| ThemeError::Render("failed to build aqua pill path".to_string()))?;

    let (top_col, mid_col, bot_col) = if pressed {
        (
            scale_rgb(accent, 0.72),
            accent,
            blend_color(accent, highlight, 0.35),
        )
    } else {
        (
            blend_color(accent, highlight, 0.55),
            accent,
            blend_color(accent, highlight, 0.25),
        )
    };

    if let Some(shader) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x, y + h),
        vec![
            GradientStop::new(0.0, top_col),
            GradientStop::new(0.48, mid_col),
            GradientStop::new(1.0, bot_col),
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
            &pill_path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    if pinstripe && h >= 6.0 {
        let step = ctx.scale_px(2.0).max(2.0);
        let stripe_color = with_alpha(highlight, 0.14);
        let mut py = y + step;
        while py < y + h - 1.0 {
            stroke_line(
                pixmap,
                x + pill_radius * 0.35,
                py,
                x + w - pill_radius * 0.35,
                py,
                stripe_color,
                1.0,
            );
            py += step;
        }
    }

    // Specular upper capsule gloss.
    let gloss_w = (w - border_w * 4.0).max(2.0);
    let gloss_h = (h * 0.44).max(2.0);
    if let Some(gloss_path) = build_rounded_rect_path(
        x + border_w * 2.0,
        y + border_w,
        gloss_w,
        gloss_h,
        gloss_h * 0.5,
    ) && let Some(gloss_shader) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x, y + gloss_h),
        vec![
            GradientStop::new(0.0, with_alpha(highlight, 0.78)),
            GradientStop::new(1.0, with_alpha(highlight, 0.08)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let gloss_paint = Paint {
            shader: gloss_shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(
            &gloss_path,
            &gloss_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    let mut border_paint = Paint::default();
    border_paint.set_color(blend_color(border, accent, 0.45));
    border_paint.anti_alias = true;
    let stroke = Stroke {
        width: border_w,
        ..Stroke::default()
    };
    pixmap.stroke_path(
        &pill_path,
        &border_paint,
        &stroke,
        Transform::identity(),
        None,
    );
    Ok(())
}

/// Draws an Aero-style translucent glass surface with a diagonal glossy reflection and crisp outer rim.
pub fn draw_aero_glass_highlight(
    pixmap: &mut Pixmap,
    rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> Result<(), ThemeError> {
    validate_bounds(ctx, rect)?;

    let panel = parse_hex_color(&manifest.colors.panel)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let border = parse_hex_color(&manifest.colors.border)?;

    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    let radius = ctx.scale_px(manifest.metrics.corner_radius);
    let border_w = ctx.scale_px(manifest.metrics.border_width).max(1.0);
    let glass_alpha = manifest.blur.opacity.clamp(0.25, 0.96);

    let base_path = build_rounded_rect_path(x, y, w, h, radius)
        .ok_or_else(|| ThemeError::Render("failed to build aero glass path".to_string()))?;

    let mut base_paint = Paint::default();
    base_paint.set_color(with_alpha(panel, glass_alpha));
    base_paint.anti_alias = true;
    pixmap.fill_path(
        &base_path,
        &base_paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );

    // Diagonal glossy glass reflection band.
    let mut pb = PathBuilder::new();
    pb.move_to(x + border_w, y + border_w);
    pb.line_to(x + w * 0.72, y + border_w);
    pb.line_to(x + w * 0.42, y + h - border_w);
    pb.line_to(x + border_w, y + h * 0.65);
    pb.close();
    if let Some(refl_path) = pb.finish()
        && let Some(shader) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w * 0.6, y + h * 0.8),
            vec![
                GradientStop::new(0.0, with_alpha(highlight, 0.42)),
                GradientStop::new(1.0, with_alpha(highlight, 0.04)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        )
    {
        let refl_paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pixmap.fill_path(
            &refl_path,
            &refl_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // Inner bright rim + outer border rim.
    if let Some(inner_path) = build_rounded_rect_path(
        x + border_w,
        y + border_w,
        (w - border_w * 2.0).max(1.0),
        (h - border_w * 2.0).max(1.0),
        (radius - border_w).max(0.0),
    ) {
        let mut inner_paint = Paint::default();
        inner_paint.set_color(with_alpha(highlight, 0.55));
        inner_paint.anti_alias = true;
        let inner_stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &inner_path,
            &inner_paint,
            &inner_stroke,
            Transform::identity(),
            None,
        );
    }

    let mut outer_paint = Paint::default();
    outer_paint.set_color(border);
    outer_paint.anti_alias = true;
    let outer_stroke = Stroke {
        width: border_w,
        ..Stroke::default()
    };
    pixmap.stroke_path(
        &base_path,
        &outer_paint,
        &outer_stroke,
        Transform::identity(),
        None,
    );
    Ok(())
}

#[derive(Clone, Copy)]
enum WindowBtnKind {
    Minimize,
    Maximize,
    Close,
}

fn draw_window_btn_glyph(
    pixmap: &mut Pixmap,
    kind: WindowBtnKind,
    rect: Rect,
    glyph_color: Color,
    stroke_w: f32,
) {
    let mx = rect.width() * 0.28;
    let my = rect.height() * 0.28;
    let left = rect.x() + mx;
    let right = rect.x() + rect.width() - mx;
    let top = rect.y() + my;
    let bottom = rect.y() + rect.height() - my;

    match kind {
        WindowBtnKind::Minimize => {
            stroke_line(pixmap, left, bottom, right, bottom, glyph_color, stroke_w);
        }
        WindowBtnKind::Maximize => {
            if let Some(box_rect) =
                Rect::from_ltrb(left, top, right.max(left + 1.0), bottom.max(top + 1.0))
            {
                let path = PathBuilder::from_rect(box_rect);
                let mut paint = Paint::default();
                paint.set_color(glyph_color);
                paint.anti_alias = true;
                let stroke = Stroke {
                    width: stroke_w,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
        }
        WindowBtnKind::Close => {
            stroke_line(pixmap, left, top, right, bottom, glyph_color, stroke_w);
            stroke_line(pixmap, right, top, left, bottom, glyph_color, stroke_w);
        }
    }
}

fn fill_rounded_rect_with_border(
    pixmap: &mut Pixmap,
    rect: Rect,
    radius: f32,
    fill_color: Color,
    border_color: Color,
    border_width: f32,
) {
    let Some(path) =
        build_rounded_rect_path(rect.x(), rect.y(), rect.width(), rect.height(), radius)
    else {
        return;
    };
    let mut fill = Paint::default();
    fill.set_color(fill_color);
    fill.anti_alias = true;
    pixmap.fill_path(&path, &fill, FillRule::Winding, Transform::identity(), None);

    if border_width > 0.0 {
        let mut stroke_paint = Paint::default();
        stroke_paint.set_color(border_color);
        stroke_paint.anti_alias = true;
        let stroke = Stroke {
            width: border_width,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &stroke_paint, &stroke, Transform::identity(), None);
    }
}

/// Draws titlebar window control buttons respecting `manifest.window_button_layout`
/// (`Left` or `Right`) and `manifest.window_button_style` (`PlastikBevel`, `AquaDots`,
/// `AeroGlass`, `LiquidOrb`, `LonghornTabs`, `MinimalPill`).
pub fn draw_window_buttons(
    pixmap: &mut Pixmap,
    titlebar_rect: RenderRect,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    active: bool,
) -> Result<(), ThemeError> {
    validate_bounds(ctx, titlebar_rect)?;

    let accent = parse_hex_color(&manifest.colors.accent)?;
    let highlight = parse_hex_color(&manifest.colors.highlight)?;
    let surface = parse_hex_color(&manifest.colors.surface)?;
    let panel = parse_hex_color(&manifest.colors.panel)?;
    let border = parse_hex_color(&manifest.colors.border)?;
    let shadow = parse_hex_color(&manifest.colors.shadow)?;
    let text = parse_hex_color(&manifest.colors.text)?;
    let text_on_titlebar = parse_hex_color(&manifest.colors.text_on_titlebar)?;

    let pad = ctx.scale_px(manifest.metrics.padding).max(2.0);
    let h = titlebar_rect.height as f32;
    let btn_size = (h - pad * 0.75).clamp(ctx.scale_px(10.0), h * 0.75);
    let gap = ctx.scale_px(4.0).max(2.0);
    let y_center = titlebar_rect.y as f32 + h * 0.5;
    let y_top = y_center - btn_size * 0.5;
    let stroke_w = ctx.scale_px(1.25).max(1.0);

    let (kinds, start_x, step_x) = match manifest.window_button_layout {
        WindowButtonLayout::Left => (
            [
                WindowBtnKind::Close,
                WindowBtnKind::Minimize,
                WindowBtnKind::Maximize,
            ],
            titlebar_rect.x as f32 + pad,
            btn_size + gap,
        ),
        WindowButtonLayout::Right => {
            let total_w = 3.0 * btn_size + 2.0 * gap;
            (
                [
                    WindowBtnKind::Minimize,
                    WindowBtnKind::Maximize,
                    WindowBtnKind::Close,
                ],
                (titlebar_rect.x as f32 + titlebar_rect.width as f32 - pad - total_w)
                    .max(titlebar_rect.x as f32 + 2.0),
                btn_size + gap,
            )
        }
    };

    match manifest.window_button_style {
        WindowButtonStyle::PlastikBevel => {
            let btn_stroke = (stroke_w * 1.35).max(1.5);
            let close_top = parse_hex_color("#EB5757")?;
            let close_bot = parse_hex_color("#C0322B")?;
            let close_border = parse_hex_color("#8C1D18")?;
            for (idx, kind) in kinds.iter().enumerate() {
                let bx = start_x + idx as f32 * step_x;
                let btn_rect = RenderRect {
                    x: bx.round() as i32,
                    y: y_top.round() as i32,
                    width: btn_size.round().max(6.0) as u32,
                    height: btn_size.round().max(6.0) as u32,
                };
                let is_close = matches!(kind, WindowBtnKind::Close);
                if is_close && active {
                    if let Some(rect) = Rect::from_xywh(bx, y_top, btn_size, btn_size) {
                        fill_rounded_rect_with_border(
                            pixmap,
                            rect,
                            ctx.scale_px(3.0).max(2.0),
                            blend_color(close_top, close_bot, 0.35),
                            close_border,
                            1.2,
                        );
                        if let Some(gloss) = Rect::from_xywh(
                            bx + 1.0,
                            y_top + 1.0,
                            (btn_size - 2.0).max(1.0),
                            (btn_size * 0.45).max(1.0),
                        ) {
                            fill_rounded_rect_with_border(
                                pixmap,
                                gloss,
                                ctx.scale_px(2.0).max(1.0),
                                with_alpha(highlight, 0.38),
                                Color::TRANSPARENT,
                                0.0,
                            );
                        }
                        draw_window_btn_glyph(pixmap, *kind, rect, Color::WHITE, btn_stroke);
                    }
                } else {
                    draw_plastik_bevel(pixmap, btn_rect, manifest, ctx, false)?;
                    if let Some(rect) = Rect::from_xywh(bx, y_top, btn_size, btn_size) {
                        fill_rounded_rect_with_border(
                            pixmap,
                            rect,
                            ctx.scale_px(2.5).max(1.5),
                            with_alpha(surface, if active { 0.35 } else { 0.18 }),
                            with_alpha(shadow, if active { 0.58 } else { 0.32 }),
                            1.0,
                        );
                        let glyph_color = if active { text } else { with_alpha(text, 0.55) };
                        draw_window_btn_glyph(pixmap, *kind, rect, glyph_color, btn_stroke);
                    }
                }
            }
        }
        WindowButtonStyle::AquaDots => {
            // macOS Aqua traffic lights: Close (#ED6A5F), Minimize (#F6BE50), Maximize (#61C555).
            let inactive_dot = parse_hex_color("#D1D0D2")?;
            let r = btn_size * 0.5;
            for (idx, kind) in kinds.iter().enumerate() {
                let cx = start_x + r + idx as f32 * step_x;
                let (top_c, bot_c, rim_c) = if active {
                    match kind {
                        WindowBtnKind::Close => (
                            parse_hex_color("#ED6A5F")?,
                            parse_hex_color("#D33F31")?,
                            parse_hex_color("#A14239")?,
                        ),
                        WindowBtnKind::Minimize => (
                            parse_hex_color("#F6BE50")?,
                            parse_hex_color("#D99B26")?,
                            parse_hex_color("#A67F36")?,
                        ),
                        WindowBtnKind::Maximize => (
                            parse_hex_color("#61C555")?,
                            parse_hex_color("#359B2E")?,
                            parse_hex_color("#428234")?,
                        ),
                    }
                } else {
                    (inactive_dot, scale_rgb(inactive_dot, 0.88), border)
                };

                if let Some(circle) = PathBuilder::from_circle(cx, y_center, r) {
                    let mut fill = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    if let Some(shader) = LinearGradient::new(
                        Point::from_xy(cx, y_center - r),
                        Point::from_xy(cx, y_center + r),
                        vec![GradientStop::new(0.0, top_c), GradientStop::new(1.0, bot_c)],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        fill.shader = shader;
                    } else {
                        fill.set_color(top_c);
                    }
                    pixmap.fill_path(
                        &circle,
                        &fill,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );

                    let mut rim_paint = Paint::default();
                    rim_paint.set_color(rim_c);
                    rim_paint.anti_alias = true;
                    let rim = Stroke {
                        width: 1.0,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&circle, &rim_paint, &rim, Transform::identity(), None);
                }

                // Specular dome highlight in upper half.
                if let Some(spec) = PathBuilder::from_circle(cx, y_center - r * 0.34, r * 0.40) {
                    let mut spec_paint = Paint::default();
                    spec_paint.set_color(with_alpha(highlight, if active { 0.72 } else { 0.42 }));
                    spec_paint.anti_alias = true;
                    pixmap.fill_path(
                        &spec,
                        &spec_paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }
        WindowButtonStyle::AeroGlass => {
            // Connected Windows Vista/7 Aero Glass pills with glowing red Close highlight.
            let close_top = parse_hex_color("#E85D4E")?;
            let close_bot = parse_hex_color("#B7261C")?;
            let glyph_color = if active {
                text_on_titlebar
            } else {
                with_alpha(text_on_titlebar, 0.55)
            };
            let btn_w = (btn_size * 1.18).max(ctx.scale_px(12.0));
            let tight_gap = ctx.scale_px(1.5).max(1.0);
            let group_w = 3.0 * btn_w + 2.0 * tight_gap;
            let group_x = match manifest.window_button_layout {
                WindowButtonLayout::Left => titlebar_rect.x as f32 + pad,
                WindowButtonLayout::Right => {
                    (titlebar_rect.x as f32 + titlebar_rect.width as f32 - pad - group_w)
                        .max(titlebar_rect.x as f32 + 2.0)
                }
            };
            let btn_h = (btn_size * 0.90).max(ctx.scale_px(10.0));
            let by = y_center - btn_h * 0.5;
            let radius = ctx.scale_px(3.5).max(2.0);

            for (idx, kind) in kinds.iter().enumerate() {
                let bx = group_x + idx as f32 * (btn_w + tight_gap);
                let Some(rect) = Rect::from_xywh(bx, by, btn_w, btn_h) else {
                    continue;
                };
                let is_close = matches!(kind, WindowBtnKind::Close);
                let base_fill = if !active {
                    with_alpha(panel, 0.45)
                } else if is_close {
                    blend_color(close_top, close_bot, 0.35)
                } else {
                    with_alpha(blend_color(surface, accent, 0.30), 0.62)
                };
                fill_rounded_rect_with_border(
                    pixmap,
                    rect,
                    radius,
                    base_fill,
                    with_alpha(shadow, 0.65),
                    1.0,
                );
                // Inner 1px bright glass rim.
                if let Some(inner_rect) = Rect::from_xywh(
                    bx + 1.0,
                    by + 1.0,
                    (btn_w - 2.0).max(1.0),
                    (btn_h - 2.0).max(1.0),
                ) {
                    fill_rounded_rect_with_border(
                        pixmap,
                        inner_rect,
                        (radius - 1.0).max(0.5),
                        Color::TRANSPARENT,
                        with_alpha(highlight, if active { 0.68 } else { 0.32 }),
                        1.0,
                    );
                }
                // Top-half glossy reflection band.
                if let Some(gloss_rect) = Rect::from_xywh(
                    bx + 1.0,
                    by + 1.0,
                    (btn_w - 2.0).max(1.0),
                    (btn_h * 0.48).max(1.0),
                ) {
                    fill_rounded_rect_with_border(
                        pixmap,
                        gloss_rect,
                        (radius - 1.0).max(0.5),
                        with_alpha(highlight, if active { 0.44 } else { 0.22 }),
                        Color::TRANSPARENT,
                        0.0,
                    );
                }
                // `7.css`-inspired 54° diagonal specular glass sheen across the pill.
                if active {
                    stroke_line(
                        pixmap,
                        bx + btn_w * 0.18,
                        by + btn_h - 1.0,
                        bx + btn_w * 0.62,
                        by + 1.0,
                        with_alpha(highlight, 0.26),
                        ctx.scale_px(2.0).max(1.5),
                    );
                }
                draw_window_btn_glyph(pixmap, *kind, rect, glyph_color, stroke_w);
            }
        }
        WindowButtonStyle::LiquidOrb => {
            // Theme-tinted translucent gel orbs with double specular highlight (Mosfet Liquid).
            let r = btn_size * 0.5;
            let tints = if active {
                [
                    blend_color(accent, highlight, 0.15),
                    blend_color(surface, accent, 0.35),
                    blend_color(panel, accent, 0.55),
                ]
            } else {
                [panel, panel, panel]
            };
            for (idx, tint) in tints.iter().enumerate() {
                let cx = start_x + r + idx as f32 * step_x;
                if let Some(circle) = PathBuilder::from_circle(cx, y_center, r) {
                    let mut fill = Paint::default();
                    fill.set_color(*tint);
                    fill.anti_alias = true;
                    pixmap.fill_path(
                        &circle,
                        &fill,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );

                    let mut stroke_paint = Paint::default();
                    stroke_paint.set_color(border);
                    stroke_paint.anti_alias = true;
                    let stroke = Stroke {
                        width: 1.0,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &circle,
                        &stroke_paint,
                        &stroke,
                        Transform::identity(),
                        None,
                    );
                }
                if let Some(spec) = PathBuilder::from_circle(cx, y_center - r * 0.35, r * 0.38) {
                    let mut spec_paint = Paint::default();
                    spec_paint.set_color(with_alpha(highlight, 0.65));
                    spec_paint.anti_alias = true;
                    pixmap.fill_path(
                        &spec,
                        &spec_paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
            }
        }
        WindowButtonStyle::LonghornTabs => {
            // Frosted rounded tabs anchored flush with the upper titlebar edge.
            let tab_h = (btn_size * 0.96).max(ctx.scale_px(10.0));
            let tab_y = titlebar_rect.y as f32 + 1.0;
            let tab_w = btn_size;
            let radius = ctx.scale_px(4.0).max(2.0);
            let close_tint = parse_hex_color("#D84A3E")?;
            let glyph_color = if active {
                text_on_titlebar
            } else {
                with_alpha(text_on_titlebar, 0.5)
            };
            for (idx, kind) in kinds.iter().enumerate() {
                let bx = start_x + idx as f32 * step_x;
                let Some(rect) = Rect::from_xywh(bx, tab_y, tab_w, tab_h) else {
                    continue;
                };
                let is_close = matches!(kind, WindowBtnKind::Close);
                let fill_color = if !active {
                    with_alpha(panel, 0.5)
                } else if is_close {
                    with_alpha(close_tint, 0.85)
                } else {
                    with_alpha(blend_color(panel, highlight, 0.25), 0.72)
                };
                fill_rounded_rect_with_border(
                    pixmap,
                    rect,
                    radius,
                    fill_color,
                    with_alpha(highlight, 0.6),
                    1.0,
                );
                draw_window_btn_glyph(pixmap, *kind, rect, glyph_color, stroke_w);
            }
        }
        WindowButtonStyle::MinimalPill => {
            // Single sleek translucent glass capsule housing thin crisp glyphs.
            let capsule_h = (btn_size * 0.92).max(ctx.scale_px(10.0));
            let capsule_y = y_center - capsule_h * 0.5;
            let capsule_w = 3.0 * btn_size + 2.0 * gap;
            if let Some(capsule) = Rect::from_xywh(start_x, capsule_y, capsule_w, capsule_h) {
                fill_rounded_rect_with_border(
                    pixmap,
                    capsule,
                    capsule_h * 0.5,
                    with_alpha(if active { surface } else { panel }, 0.34),
                    with_alpha(highlight, 0.55),
                    1.0,
                );
            }
            let glyph_color = if active {
                text_on_titlebar
            } else {
                with_alpha(text_on_titlebar, 0.5)
            };
            let thin_stroke = ctx.scale_px(1.0).max(1.0);
            for (idx, kind) in kinds.iter().enumerate() {
                let bx = start_x + idx as f32 * step_x;
                if let Some(glyph_rect) = Rect::from_xywh(bx, capsule_y, btn_size, capsule_h) {
                    draw_window_btn_glyph(pixmap, *kind, glyph_rect, glyph_color, thin_stroke);
                }
            }
        }
        WindowButtonStyle::MetroFlat => {
            // Sharp 0px rectangular Windows 8 Metro controls; close button uses solid #E81123.
            let cell_h = (btn_size * 1.1).max(ctx.scale_px(12.0));
            let cell_y = y_center - cell_h * 0.5;
            let stroke_w = ctx.scale_px(1.25).max(1.0);
            for (idx, kind) in kinds.iter().enumerate() {
                let bx = start_x + idx as f32 * step_x;
                if let Some(rect) = Rect::from_xywh(bx, cell_y, btn_size, cell_h) {
                    let is_close = matches!(kind, WindowBtnKind::Close);
                    let fill_col = if is_close && active {
                        Color::from_rgba8(232, 17, 35, 255)
                    } else if active {
                        with_alpha(surface, 0.22)
                    } else {
                        with_alpha(panel, 0.25)
                    };
                    fill_rounded_rect_with_border(
                        pixmap,
                        rect,
                        0.0,
                        fill_col,
                        with_alpha(highlight, 0.18),
                        0.0,
                    );
                    let glyph_color = if active {
                        text_on_titlebar
                    } else {
                        with_alpha(text_on_titlebar, 0.55)
                    };
                    draw_window_btn_glyph(pixmap, *kind, rect, glyph_color, stroke_w);
                }
            }
        }
    }

    Ok(())
}

/// Concrete `tiny-skia` + `resvg` vector implementation of `ThemeRenderer`.
pub struct VectorThemeRenderer {
    manifest: ThemeManifest,
    icon_cache: Mutex<IconCache>,
    text_engine: Mutex<TextEngine>,
}

impl fmt::Debug for VectorThemeRenderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VectorThemeRenderer")
            .field("manifest", &self.manifest)
            .field("icon_cache", &self.icon_cache)
            .finish_non_exhaustive()
    }
}

impl VectorThemeRenderer {
    /// Creates a new `VectorThemeRenderer` for `manifest` with an empty `IconCache`.
    pub fn new(manifest: ThemeManifest) -> Self {
        let text_engine = Mutex::new(TextEngine::from_manifest(&manifest));
        Self {
            manifest,
            icon_cache: Mutex::new(IconCache::new()),
            text_engine,
        }
    }

    /// Creates a `VectorThemeRenderer` with a pre-populated `IconCache`.
    pub fn with_icon_cache(manifest: ThemeManifest, icon_cache: IconCache) -> Self {
        let text_engine = Mutex::new(TextEngine::from_manifest(&manifest));
        Self {
            manifest,
            icon_cache: Mutex::new(icon_cache),
            text_engine,
        }
    }

    /// Returns a reference to the thread-safe `IconCache`.
    pub fn icon_cache(&self) -> &Mutex<IconCache> {
        &self.icon_cache
    }

    /// Renders a `SemanticSurface` into a newly allocated physical-pixel `Pixmap`.
    pub fn render_surface_to_pixmap(
        &self,
        ctx: &RenderContext,
        surface: SemanticSurface,
        bounds: RenderRect,
    ) -> Result<Pixmap, ThemeError> {
        validate_bounds(ctx, bounds)?;
        let mut pixmap = Pixmap::new(bounds.width, bounds.height).ok_or_else(|| {
            ThemeError::Render(format!(
                "failed to allocate {}x{} surface pixmap",
                bounds.width, bounds.height
            ))
        })?;

        let local_rect = RenderRect {
            x: 0,
            y: 0,
            width: bounds.width,
            height: bounds.height,
        };
        let preset = self.manifest.preset.to_ascii_lowercase();

        match surface {
            SemanticSurface::Titlebar { active } => {
                let base_hex = if active {
                    &self.manifest.colors.titlebar_active
                } else {
                    &self.manifest.colors.titlebar_inactive
                };
                let base = parse_hex_color(base_hex)?;
                let highlight = parse_hex_color(&self.manifest.colors.highlight)?;
                let border = parse_hex_color(&self.manifest.colors.border)?;
                let radius = ctx.scale_px(self.manifest.metrics.corner_radius);
                let w = bounds.width as f32;
                let h = bounds.height as f32;

                if let Some(path) = build_rounded_rect_path(0.0, 0.0, w, h, radius) {
                    if let Some(shader) = LinearGradient::new(
                        Point::from_xy(0.0, 0.0),
                        Point::from_xy(0.0, h),
                        vec![
                            GradientStop::new(0.0, blend_color(base, highlight, 0.28)),
                            GradientStop::new(1.0, scale_rgb(base, 0.86)),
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
                            &path,
                            &paint,
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                    stroke_line(&mut pixmap, 0.0, h - 1.0, w, h - 1.0, border, 1.0);
                }

                draw_window_buttons(&mut pixmap, local_rect, &self.manifest, ctx, active)?;
            }
            SemanticSurface::WindowFrame { active } => {
                if preset.contains("aero") || preset.contains("glass") {
                    draw_aero_glass_highlight(&mut pixmap, local_rect, &self.manifest, ctx)?;
                } else {
                    draw_plastik_bevel(&mut pixmap, local_rect, &self.manifest, ctx, false)?;
                }
                if active {
                    let accent = parse_hex_color(&self.manifest.colors.accent)?;
                    let border_w = ctx.scale_px(self.manifest.metrics.border_width).max(1.0);
                    let radius = ctx.scale_px(self.manifest.metrics.corner_radius);
                    if let Some(path) = build_rounded_rect_path(
                        0.0,
                        0.0,
                        bounds.width as f32,
                        bounds.height as f32,
                        radius,
                    ) {
                        let mut paint = Paint::default();
                        paint.set_color(with_alpha(accent, 0.65));
                        paint.anti_alias = true;
                        let stroke = Stroke {
                            width: border_w,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                }
            }
            SemanticSurface::Panel | SemanticSurface::Menu | SemanticSurface::Tooltip => {
                if preset.contains("aero") || preset.contains("glass") {
                    draw_aero_glass_highlight(&mut pixmap, local_rect, &self.manifest, ctx)?;
                } else {
                    draw_plastik_bevel(&mut pixmap, local_rect, &self.manifest, ctx, false)?;
                }
            }
            SemanticSurface::Card => {
                draw_plastik_bevel(&mut pixmap, local_rect, &self.manifest, ctx, false)?;
            }
        }

        Ok(pixmap)
    }

    /// Renders a `SemanticWidget` into a newly allocated physical-pixel `Pixmap`.
    pub fn render_widget_to_pixmap(
        &self,
        ctx: &RenderContext,
        widget: SemanticWidget,
        bounds: RenderRect,
    ) -> Result<Pixmap, ThemeError> {
        validate_bounds(ctx, bounds)?;
        let mut pixmap = Pixmap::new(bounds.width, bounds.height).ok_or_else(|| {
            ThemeError::Render(format!(
                "failed to allocate {}x{} widget pixmap",
                bounds.width, bounds.height
            ))
        })?;

        let local_rect = RenderRect {
            x: 0,
            y: 0,
            width: bounds.width,
            height: bounds.height,
        };
        let preset = self.manifest.preset.to_ascii_lowercase();
        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);

        match widget {
            SemanticWidget::Button {
                label,
                pressed,
                hovered,
                focused,
            } => {
                let is_aqua = preset.contains("aqua");
                if is_aqua {
                    draw_aqua_pill(
                        &mut pixmap,
                        local_rect,
                        &self.manifest,
                        ctx,
                        hovered,
                        pressed,
                    )?;
                } else {
                    draw_plastik_bevel(&mut pixmap, local_rect, &self.manifest, ctx, pressed)?;
                }
                if !label.is_empty() {
                    let text_hex = if is_aqua {
                        &self.manifest.colors.text_on_accent
                    } else {
                        &self.manifest.colors.text
                    };
                    let rgba = color_to_rgba_u8(parse_hex_color(text_hex)?);
                    if let Ok(mut engine) = self.text_engine.lock() {
                        let raster = engine.rasterize_text(
                            &label,
                            ctx.scale_factor,
                            self.manifest.text.hinting_mode,
                            rgba,
                        );
                        let dst_x = ((bounds.width as i32 - raster.width as i32) / 2).max(0);
                        let dst_y = ((bounds.height as i32 - raster.height as i32) / 2).max(0);
                        composite_rasterized_text(&mut pixmap, &raster, dst_x, dst_y);
                    }
                }
                if focused {
                    let accent = parse_hex_color(&self.manifest.colors.accent)?;
                    if let Some(path) = build_rounded_rect_path(
                        1.0,
                        1.0,
                        (bounds.width as f32 - 2.0).max(1.0),
                        (bounds.height as f32 - 2.0).max(1.0),
                        (metrics.corner_radius - 1.0).max(0.0),
                    ) {
                        let mut paint = Paint::default();
                        paint.set_color(with_alpha(accent, 0.85));
                        paint.anti_alias = true;
                        let stroke = Stroke {
                            width: metrics.border_width.max(1.0),
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
                    }
                }
            }
            SemanticWidget::ProgressBar { progress } => {
                draw_plastik_bevel(&mut pixmap, local_rect, &self.manifest, ctx, true)?;
                let clamped = progress.clamp(0.0, 1.0);
                let fill_w = (bounds.width as f32 * clamped).round().max(0.0);
                if fill_w >= 2.0 {
                    let fill_rect = RenderRect {
                        x: 0,
                        y: 0,
                        width: fill_w as u32,
                        height: bounds.height,
                    };
                    draw_aqua_pill(&mut pixmap, fill_rect, &self.manifest, ctx, false, false)?;
                }
            }
            SemanticWidget::Label { text, muted } => {
                let text_col = parse_hex_color(&self.manifest.colors.text)?;
                let tint = if muted {
                    with_alpha(text_col, 0.06)
                } else {
                    with_alpha(text_col, 0.12)
                };
                if let Some(path) = build_rounded_rect_path(
                    0.0,
                    0.0,
                    bounds.width as f32,
                    bounds.height as f32,
                    metrics.corner_radius,
                ) {
                    let mut paint = Paint::default();
                    paint.set_color(tint);
                    paint.anti_alias = true;
                    pixmap.fill_path(
                        &path,
                        &paint,
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                }
                if !text.is_empty() {
                    let ink_hex = if muted {
                        &self.manifest.colors.text_muted
                    } else {
                        &self.manifest.colors.text
                    };
                    let rgba = color_to_rgba_u8(parse_hex_color(ink_hex)?);
                    if let Ok(mut engine) = self.text_engine.lock() {
                        let raster = engine.rasterize_text(
                            &text,
                            ctx.scale_factor,
                            self.manifest.text.hinting_mode,
                            rgba,
                        );
                        let pad = metrics.padding.round() as i32;
                        let dst_x = pad.min((bounds.width as i32 - raster.width as i32).max(0));
                        let dst_y = ((bounds.height as i32 - raster.height as i32) / 2).max(0);
                        composite_rasterized_text(&mut pixmap, &raster, dst_x, dst_y);
                    }
                }
            }
            SemanticWidget::Separator => {
                let shadow = parse_hex_color(&self.manifest.colors.shadow)?;
                let highlight = parse_hex_color(&self.manifest.colors.highlight)?;
                let mid_y = bounds.height as f32 * 0.5;
                stroke_line(
                    &mut pixmap,
                    0.0,
                    mid_y,
                    bounds.width as f32,
                    mid_y,
                    shadow,
                    1.0,
                );
                if mid_y + 1.0 < bounds.height as f32 {
                    stroke_line(
                        &mut pixmap,
                        0.0,
                        mid_y + 1.0,
                        bounds.width as f32,
                        mid_y + 1.0,
                        with_alpha(highlight, 0.75),
                        1.0,
                    );
                }
            }
        }

        Ok(pixmap)
    }
}

impl ThemeRenderer for VectorThemeRenderer {
    fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    fn render_surface(
        &self,
        ctx: &RenderContext,
        surface: SemanticSurface,
        bounds: RenderRect,
    ) -> Result<(), ThemeError> {
        self.render_surface_to_pixmap(ctx, surface, bounds)
            .map(|_| ())
    }

    fn render_widget(
        &self,
        ctx: &RenderContext,
        widget: SemanticWidget,
        bounds: RenderRect,
    ) -> Result<(), ThemeError> {
        self.render_widget_to_pixmap(ctx, widget, bounds)
            .map(|_| ())
    }
}

fn color_to_rgba_u8(color: Color) -> [u8; 4] {
    [
        (color.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (color.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

fn composite_rasterized_text(pixmap: &mut Pixmap, raster: &RasterizedText, dst_x: i32, dst_y: i32) {
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let pixels = pixmap.pixels_mut();
    for sy in 0..raster.height as i32 {
        let py = dst_y + sy;
        if py < 0 || py >= ph {
            continue;
        }
        for sx in 0..raster.width as i32 {
            let px = dst_x + sx;
            if px < 0 || px >= pw {
                continue;
            }
            let src_idx = ((sy as u32 * raster.width + sx as u32) * 4) as usize;
            let a = raster.pixels[src_idx + 3];
            if a == 0 {
                continue;
            }
            let alpha = a as f32 / 255.0;
            let r = (raster.pixels[src_idx] as f32 * alpha).round() as u8;
            let g = (raster.pixels[src_idx + 1] as f32 * alpha).round() as u8;
            let b = (raster.pixels[src_idx + 2] as f32 * alpha).round() as u8;
            if let Some(src_pm) = PremultipliedColorU8::from_rgba(r, g, b, a) {
                let dst_idx = (py * pw + px) as usize;
                let dst_pm = pixels[dst_idx];
                let inv_a = 1.0 - alpha;
                let out_r = (src_pm.red() as f32 + dst_pm.red() as f32 * inv_a)
                    .round()
                    .min(255.0) as u8;
                let out_g = (src_pm.green() as f32 + dst_pm.green() as f32 * inv_a)
                    .round()
                    .min(255.0) as u8;
                let out_b = (src_pm.blue() as f32 + dst_pm.blue() as f32 * inv_a)
                    .round()
                    .min(255.0) as u8;
                let out_a = (src_pm.alpha() as f32 + dst_pm.alpha() as f32 * inv_a)
                    .round()
                    .min(255.0) as u8;
                if let Some(out_pm) = PremultipliedColorU8::from_rgba(out_r, out_g, out_b, out_a) {
                    pixels[dst_idx] = out_pm;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_non_zero_pixels(pixmap: &Pixmap) -> bool {
        pixmap.data().iter().any(|&b| b != 0)
    }

    #[test]
    fn svg_rasterization_at_16_48_96_px() {
        let mut cache = IconCache::new();
        let sample_svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">
            <rect x="2" y="2" width="20" height="20" rx="4" fill="#3A6EA5"/>
            <circle cx="12" cy="12" r="5" fill="#FFFFFF"/>
        </svg>"##;

        for size in [16u32, 48, 96] {
            let pix_1x = cache
                .get_or_rasterize_svg("test-icon", sample_svg, size, 1.0)
                .expect("rasterize 1x");
            assert_eq!(pix_1x.width(), size);
            assert_eq!(pix_1x.height(), size);
            assert!(has_non_zero_pixels(&pix_1x));

            let pix_2x = cache
                .get_or_rasterize_svg("test-icon", sample_svg, size, 2.0)
                .expect("rasterize 2x");
            assert_eq!(pix_2x.width(), size * 2);
            assert_eq!(pix_2x.height(), size * 2);
            assert!(has_non_zero_pixels(&pix_2x));
        }

        // Fallback icons should also rasterize cleanly without external files.
        let folder_48 = cache
            .get_or_load_icon("folder", 48, 1.0)
            .expect("rasterize fallback folder icon");
        assert_eq!(folder_48.width(), 48);
        assert_eq!(folder_48.height(), 48);
        assert!(has_non_zero_pixels(&folder_48));
    }

    #[test]
    fn procedural_helpers_at_1x_and_2x() {
        let manifest = ThemeManifest::plastik_2026();
        for scale in [1.0f32, 2.0] {
            let ctx = RenderContext::new(scale, (1920.0 * scale) as u32, (1080.0 * scale) as u32);
            let w = ctx.scale_px_rounded(160.0);
            let h = ctx.scale_px_rounded(32.0);
            let rect = RenderRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            };

            let mut plastik = Pixmap::new(w, h).expect("plastik pixmap");
            draw_plastik_bevel(&mut plastik, rect, &manifest, &ctx, false).expect("plastik");
            assert!(has_non_zero_pixels(&plastik));

            let mut aqua = Pixmap::new(w, h).expect("aqua pixmap");
            draw_aqua_pill(&mut aqua, rect, &manifest, &ctx, true, false).expect("aqua");
            assert!(has_non_zero_pixels(&aqua));

            let mut aero = Pixmap::new(w, h).expect("aero pixmap");
            draw_aero_glass_highlight(&mut aero, rect, &manifest, &ctx).expect("aero");
            assert!(has_non_zero_pixels(&aero));

            let mut left_manifest = manifest.clone();
            left_manifest.window_button_layout = WindowButtonLayout::Left;
            let mut left_btns = Pixmap::new(w, h).expect("left buttons pixmap");
            draw_window_buttons(&mut left_btns, rect, &left_manifest, &ctx, true)
                .expect("left window buttons");
            assert!(has_non_zero_pixels(&left_btns));

            let mut right_btns = Pixmap::new(w, h).expect("right buttons pixmap");
            draw_window_buttons(&mut right_btns, rect, &manifest, &ctx, true)
                .expect("right window buttons");
            assert!(has_non_zero_pixels(&right_btns));
        }
    }

    #[test]
    fn vector_theme_renderer_surfaces_and_widgets() {
        let renderer = VectorThemeRenderer::new(ThemeManifest::plastik_2026());
        for scale in [1.0f32, 2.0] {
            let ctx = RenderContext::new(scale, 1920, 1080);
            let bounds = RenderRect {
                x: 0,
                y: 0,
                width: ctx.scale_px_rounded(220.0),
                height: ctx.scale_px_rounded(40.0),
            };

            let titlebar = renderer
                .render_surface_to_pixmap(&ctx, SemanticSurface::Titlebar { active: true }, bounds)
                .expect("render titlebar");
            assert!(has_non_zero_pixels(&titlebar));

            let button = renderer
                .render_widget_to_pixmap(
                    &ctx,
                    SemanticWidget::Button {
                        label: "Apply".to_string(),
                        pressed: false,
                        hovered: true,
                        focused: true,
                    },
                    bounds,
                )
                .expect("render button");
            assert!(has_non_zero_pixels(&button));

            let progress = renderer
                .render_widget_to_pixmap(
                    &ctx,
                    SemanticWidget::ProgressBar { progress: 0.65 },
                    bounds,
                )
                .expect("render progress bar");
            assert!(has_non_zero_pixels(&progress));
        }
    }
}
