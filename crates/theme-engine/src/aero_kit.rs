//! Reusable Frutiger Aero UI primitives and embedded Crystal SVG icon rendering.
//!
//! Used by `shell-kicker` (panel, Start Menu, dock) and desktop applications to share
//! a consistent 2006–2008 glass design system at 1×, 1.5×, and 2× HiDPI.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use resvg::{tiny_skia, usvg};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Mask, Paint, Path, PathBuilder, Pixmap,
    PixmapPaint, Point, Rect, SpreadMode, Stroke, Transform,
};

/// Embedded Crystal SVG icon identifiers bundled with `theme-engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconGlyph {
    Krate,
    Kadenza,
    Terminal,
    ControlCenter,
    AudioEq,
    Displays,
    Browser,
    Home,
    Documents,
    Pictures,
    Music,
    Network,
    Settings,
    Search,
    Power,
    UserAvatar,
    Wifi,
    Volume,
}

impl IconGlyph {
    /// Returns the embedded SVG source for this glyph.
    pub const fn svg_source(self) -> &'static str {
        match self {
            Self::Krate => include_str!("../../../assets/icons/krystal/apps/krate.svg"),
            Self::Kadenza => include_str!("../../../assets/icons/krystal/apps/kadenza.svg"),
            Self::Terminal => {
                include_str!("../../../assets/icons/krystal/apps/krystal-terminal.svg")
            }
            Self::ControlCenter => {
                include_str!("../../../assets/icons/krystal/apps/krystal-control.svg")
            }
            Self::AudioEq => include_str!("../../../assets/icons/krystal/apps/audio-eq.svg"),
            Self::Displays => include_str!("../../../assets/icons/krystal/apps/displays.svg"),
            Self::Browser => include_str!("../../../assets/icons/krystal/apps/browser.svg"),
            Self::Home => include_str!("../../../assets/icons/krystal/places/home.svg"),
            Self::Documents => include_str!("../../../assets/icons/krystal/places/documents.svg"),
            Self::Pictures => include_str!("../../../assets/icons/krystal/places/pictures.svg"),
            Self::Music => include_str!("../../../assets/icons/krystal/places/music.svg"),
            Self::Network => include_str!("../../../assets/icons/krystal/places/network.svg"),
            Self::Settings => include_str!("../../../assets/icons/krystal/places/settings.svg"),
            Self::Search => include_str!("../../../assets/icons/krystal/actions/search.svg"),
            Self::Power => include_str!("../../../assets/icons/krystal/actions/power.svg"),
            Self::UserAvatar => {
                include_str!("../../../assets/icons/krystal/actions/user-avatar.svg")
            }
            Self::Wifi => include_str!("../../../assets/icons/krystal/actions/wifi.svg"),
            Self::Volume => include_str!("../../../assets/icons/krystal/actions/volume.svg"),
        }
    }
}

fn svg_options() -> &'static usvg::Options<'static> {
    static OPTS: OnceLock<usvg::Options<'static>> = OnceLock::new();
    OPTS.get_or_init(usvg::Options::default)
}

/// Rasterizes an embedded [`IconGlyph`] to a square RGBA8 [`Pixmap`] (cached by `(glyph, size_px)`).
pub fn render_icon_glyph(glyph: IconGlyph, size_px: u32) -> Option<Pixmap> {
    let size = size_px.max(4);
    static CACHE: OnceLock<Mutex<HashMap<(IconGlyph, u32), Pixmap>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&(glyph, size))
    {
        return Some(hit.clone());
    }
    let tree = usvg::Tree::from_str(glyph.svg_source(), svg_options()).ok()?;
    let mut pixmap = Pixmap::new(size, size)?;
    let tree_size = tree.size();
    let sx = (size as f32) / tree_size.width().max(1.0);
    let sy = (size as f32) / tree_size.height().max(1.0);
    let scale = sx.min(sy);
    let tx = ((size as f32) - tree_size.width() * scale) * 0.5;
    let ty = ((size as f32) - tree_size.height() * scale) * 0.5;
    resvg::render(
        &tree,
        Transform::from_scale(scale, scale).post_translate(tx, ty),
        &mut pixmap.as_mut(),
    );
    if let Ok(mut guard) = cache.lock() {
        guard.insert((glyph, size), pixmap.clone());
    }
    Some(pixmap)
}

/// Draws an embedded [`IconGlyph`] centered inside `(x, y, size, size)`.
pub fn draw_icon_glyph(dst: &mut Pixmap, glyph: IconGlyph, x: f32, y: f32, size_px: u32) {
    let Some(icon) = render_icon_glyph(glyph, size_px) else {
        return;
    };
    dst.draw_pixmap(
        x.round() as i32,
        y.round() as i32,
        icon.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

/// Builds a rounded-rectangle [`Path`] clamped to half the minimum dimension.
pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    if r <= 0.5 {
        pb.push_rect(Rect::from_xywh(x, y, w, h)?);
    } else {
        let k = 0.552_284_8_f32 * r;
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
    }
    pb.finish()
}

/// Draws a rounded rectangle with a vertical gradient fill and optional border.
#[allow(clippy::too_many_arguments)]
pub fn fill_vertical_gradient_rect(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    top: Color,
    bottom: Color,
    border: Option<(Color, f32)>,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    if let Some(grad) = LinearGradient::new(
        Point::from_xy(x, y),
        Point::from_xy(x, y + h),
        vec![GradientStop::new(0.0, top), GradientStop::new(1.0, bottom)],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        paint.shader = grad;
    } else {
        paint.set_color(top);
    }
    dst.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    if let Some((color, width)) = border {
        let mut bp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        bp.set_color(color);
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        dst.stroke_path(&path, &bp, &stroke, Transform::identity(), None);
    }
}

/// Draws a properly clipped diagonal Aero glass reflection inside a rounded region.
pub fn draw_clipped_glass_sheen(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    alpha: u8,
) {
    let Some(clip_path) = rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let Some(mut mask) = Mask::new(dst.width(), dst.height()) else {
        return;
    };
    mask.fill_path(&clip_path, FillRule::Winding, true, Transform::identity());

    let mut pb = PathBuilder::new();
    pb.move_to(x + w * 0.04, y);
    pb.line_to(x + w * 0.44, y);
    pb.line_to(x + w * 0.18, y + h * 0.72);
    pb.line_to(x - w * 0.04, y + h * 0.56);
    pb.close();
    if let Some(sheen) = pb.finish() {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(grad) = LinearGradient::new(
            Point::from_xy(x, y),
            Point::from_xy(x + w * 0.4, y + h * 0.65),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, alpha)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = grad;
        }
        dst.fill_path(
            &sheen,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            Some(&mask),
        );
    }

    // Secondary crisp upper-right ribbon reflection.
    let mut pb2 = PathBuilder::new();
    pb2.move_to(x + w * 0.58, y);
    pb2.line_to(x + w * 0.72, y);
    pb2.line_to(x + w * 0.48, y + h * 0.62);
    pb2.line_to(x + w * 0.36, y + h * 0.52);
    pb2.close();
    if let Some(sheen2) = pb2.finish() {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(grad) = LinearGradient::new(
            Point::from_xy(x + w * 0.58, y),
            Point::from_xy(x + w * 0.42, y + h * 0.56),
            vec![
                GradientStop::new(
                    0.0,
                    Color::from_rgba8(255, 255, 255, (alpha as f32 * 0.48) as u8),
                ),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            paint.shader = grad;
        }
        dst.fill_path(
            &sheen2,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            Some(&mask),
        );
    }
}

/// Draws a refined Aero glass outer frame with double rim (dark outer + luminous inner bevel).
#[allow(clippy::too_many_arguments)]
pub fn draw_aero_frame(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    top: Color,
    bottom: Color,
    scale: f32,
    sheen_alpha: u8,
) {
    fill_vertical_gradient_rect(
        dst,
        x,
        y,
        w,
        h,
        radius,
        top,
        bottom,
        Some((Color::from_rgba8(14, 34, 58, 220), (1.2 * scale).max(1.0))),
    );
    if sheen_alpha > 0 {
        draw_clipped_glass_sheen(dst, x, y, w, h, radius, sheen_alpha);
    }
    let inset = (1.2 * scale).max(1.0);
    if let Some(inner) = rounded_rect_path(
        x + inset,
        y + inset,
        w - inset * 2.0,
        h - inset * 2.0,
        (radius - inset).max(1.0),
    ) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color(Color::from_rgba8(255, 255, 255, 138));
        dst.stroke_path(
            &inner,
            &p,
            &Stroke {
                width: (1.0 * scale).max(1.0),
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }
}

/// Draws a glossy double-gradient beveled Aero button with a bright top specular dome.
#[allow(clippy::too_many_arguments)]
pub fn draw_aero_bevel_button(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    top: Color,
    bottom: Color,
    border: Color,
    scale: f32,
) {
    fill_vertical_gradient_rect(
        dst,
        x,
        y,
        w,
        h,
        radius,
        top,
        bottom,
        Some((border, (1.0 * scale).max(1.0))),
    );
    // Upper specular half-gloss dome.
    let inset = (1.2 * scale).max(1.0);
    fill_vertical_gradient_rect(
        dst,
        x + inset,
        y + inset,
        (w - inset * 2.0).max(1.0),
        (h * 0.48).max(1.0),
        (radius - inset).max(1.0),
        Color::from_rgba8(255, 255, 255, 118),
        Color::from_rgba8(255, 255, 255, 16),
        None,
    );
}

/// Draws a multi-layer soft ambient shadow around a rounded rectangle.
#[allow(clippy::too_many_arguments)]
pub fn draw_soft_shadow(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    spread: f32,
    alpha: u8,
) {
    let layers = 5u32;
    for i in (1..=layers).rev() {
        let frac = i as f32 / layers as f32;
        let pad = spread * frac;
        let layer_alpha = ((alpha as f32) * (1.0 - frac * 0.72) / (layers as f32 * 0.55))
            .round()
            .clamp(2.0, 90.0) as u8;
        if let Some(path) = rounded_rect_path(
            x - pad,
            y - pad * 0.4 + pad * 0.55,
            w + pad * 2.0,
            h + pad * 1.4,
            radius + pad * 0.65,
        ) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color(Color::from_rgba8(4, 14, 28, layer_alpha));
            dst.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
        }
    }
}

/// Applies subtle deterministic frosted-glass grain over a region to eliminate banding.
pub fn draw_frosted_grain(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    intensity: f32,
) {
    if intensity <= 0.001 {
        return;
    }
    let Some(clip_path) = rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let Some(mask) = Mask::new(dst.width(), dst.height()) else {
        return;
    };
    let mut mask = mask;
    mask.fill_path(&clip_path, FillRule::Winding, true, Transform::identity());
    let dw = dst.width() as i32;
    let dh = dst.height() as i32;
    let x0 = x.floor().max(0.0) as i32;
    let y0 = y.floor().max(0.0) as i32;
    let x1 = (x + w).ceil().min(dw as f32) as i32;
    let y1 = (y + h).ceil().min(dh as f32) as i32;
    let mask_data = mask.data();
    let pixels = dst.pixels_mut();
    let amp = (intensity.clamp(0.0, 0.08) * 255.0).round() as i32;

    for py in y0..y1 {
        let row = (py as usize) * (dw as usize);
        for px in x0..x1 {
            let idx = row + px as usize;
            if mask_data[idx] == 0 {
                continue;
            }
            let hval = ((px.wrapping_mul(374_761_393) ^ py.wrapping_mul(668_265_263))
                .wrapping_mul(1_274_126_177)
                >> 24)
                & 0xFF;
            let delta = ((hval - 128) * amp) / 128;
            let p = pixels[idx];
            if p.alpha() == 0 {
                continue;
            }
            let r = (p.red() as i32 + delta).clamp(0, p.alpha() as i32) as u8;
            let g = (p.green() as i32 + delta).clamp(0, p.alpha() as i32) as u8;
            let b = (p.blue() as i32 + delta).clamp(0, p.alpha() as i32) as u8;
            if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, p.alpha()) {
                pixels[idx] = pm;
            }
        }
    }
}

/// Draws an embedded [`IconGlyph`] tinted by `rgb` while preserving its alpha silhouette.
pub fn draw_tinted_icon_glyph(
    dst: &mut Pixmap,
    glyph: IconGlyph,
    x: f32,
    y: f32,
    size_px: u32,
    rgb: [u8; 3],
) {
    let Some(mut icon) = render_icon_glyph(glyph, size_px) else {
        return;
    };
    for p in icon.pixels_mut() {
        let a = p.alpha();
        if a == 0 {
            continue;
        }
        let af = a as f32 / 255.0;
        let nr = (rgb[0] as f32 * af).round().clamp(0.0, a as f32) as u8;
        let ng = (rgb[1] as f32 * af).round().clamp(0.0, a as f32) as u8;
        let nb = (rgb[2] as f32 * af).round().clamp(0.0, a as f32) as u8;
        if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(nr, ng, nb, a) {
            *p = pm;
        }
    }
    dst.draw_pixmap(
        x.round() as i32,
        y.round() as i32,
        icon.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}
