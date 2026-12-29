//! Built-in 100% vector procedural cursor themes for Krystal.
//!
//! Includes the signature vitrified Frutiger Aero glass cursor (`krystal-aero`) plus
//! classic nostalgic presets inspired by Windows 95/98, XP, Vista/7, macOS Aqua, and
//! modern macOS — all rasterized sharply at any HiDPI `scale_factor` via `tiny-skia`.

use resvg::tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, Path, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};
use serde::{Deserialize, Serialize};

/// Material finish for built-in cursors (translucent glass vs solid opaque).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorMaterial {
    /// Translucent vitrified glass with specular rim and soft halo.
    #[default]
    Vitrified,
    /// Solid high-contrast opaque finish.
    Opaque,
}

impl CursorMaterial {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Vitrified => "vitrified",
            Self::Opaque => "opaque",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Vitrified => "Vitrified (Glass)",
            Self::Opaque => "Opaque (Solid)",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Vitrified => Self::Opaque,
            Self::Opaque => Self::Vitrified,
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "opaque" | "solid" => Self::Opaque,
            _ => Self::Vitrified,
        }
    }
}

/// Built-in vector cursor theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorPreset {
    /// Signature Frutiger Aero vitrified sky-blue/white glass pointer.
    #[default]
    KrystalAero,
    /// Classic Windows 95/98 crisp white arrow with sharp black outline.
    Win95,
    /// Windows XP Luna smooth angled white arrow with soft drop shadow.
    WinXp,
    /// Windows Vista/7 Aero sleek translucent white/ice-cyan arrow with soft glow.
    WinVista,
    /// Classic Mac OS X Aqua glossy dark pointer with white halo.
    MacAqua,
    /// Modern macOS crisp obsidian pointer with subtle white ring.
    MacModern,
    /// Liquid Glass cyan-tinted translucent crystal arrow.
    LiquidOrb,
}

impl CursorPreset {
    /// All built-in cursor presets in cycle order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::KrystalAero,
            Self::Win95,
            Self::WinXp,
            Self::WinVista,
            Self::MacAqua,
            Self::MacModern,
            Self::LiquidOrb,
        ]
    }

    /// Canonical kebab-case identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KrystalAero => "krystal-aero",
            Self::Win95 => "win95",
            Self::WinXp => "win-xp",
            Self::WinVista => "win-vista",
            Self::MacAqua => "mac-aqua",
            Self::MacModern => "mac-modern",
            Self::LiquidOrb => "liquid-orb",
        }
    }

    /// Human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::KrystalAero => "Krystal Aero (Glass)",
            Self::Win95 => "Windows 95/98",
            Self::WinXp => "Windows XP",
            Self::WinVista => "Windows Vista/7 Aero",
            Self::MacAqua => "macOS Aqua",
            Self::MacModern => "macOS Modern",
            Self::LiquidOrb => "Liquid Glass Orb",
        }
    }

    /// Cycles to the next preset.
    pub const fn next(self) -> Self {
        match self {
            Self::KrystalAero => Self::Win95,
            Self::Win95 => Self::WinXp,
            Self::WinXp => Self::WinVista,
            Self::WinVista => Self::MacAqua,
            Self::MacAqua => Self::MacModern,
            Self::MacModern => Self::LiquidOrb,
            Self::LiquidOrb => Self::KrystalAero,
        }
    }

    /// Parses a preset from its identifier (defaults to `KrystalAero`).
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "win95" | "win98" | "windows-95" | "windows-98" => Self::Win95,
            "win-xp" | "xp" | "windows-xp" => Self::WinXp,
            "win-vista" | "win7" | "vista" | "windows-7" => Self::WinVista,
            "mac-aqua" | "aqua" | "osx" => Self::MacAqua,
            "mac-modern" | "macos" | "mac" => Self::MacModern,
            "liquid-orb" | "liquid" => Self::LiquidOrb,
            _ => Self::KrystalAero,
        }
    }
}

/// Rasterized RGBA cursor image with hotspot in physical pixels.
#[derive(Debug, Clone)]
pub struct CursorSprite {
    pub width: u32,
    pub height: u32,
    pub hotspot_x: u32,
    pub hotspot_y: u32,
    /// Premultiplied RGBA8 pixels (`width * height * 4`).
    pub pixels: Vec<u8>,
}

fn build_arrow_path(size: f32, preset: CursorPreset, offset_x: f32, offset_y: f32) -> Option<Path> {
    // Sleeker, more refined proportions (smaller footprint within the canvas).
    let s = size / 28.0;
    let pts: &[(f32, f32)] = match preset {
        CursorPreset::Win95 => &[
            (2.0, 2.0),
            (2.0, 18.5),
            (6.2, 14.3),
            (9.4, 20.8),
            (11.6, 19.8),
            (8.5, 13.3),
            (13.8, 13.3),
        ],
        CursorPreset::MacAqua | CursorPreset::MacModern => &[
            (2.5, 2.0),
            (2.5, 19.2),
            (6.6, 15.2),
            (9.6, 21.0),
            (11.8, 19.9),
            (8.9, 14.1),
            (14.6, 13.8),
        ],
        _ => &[
            (2.2, 1.8),
            (2.2, 18.8),
            (6.6, 14.5),
            (9.8, 21.0),
            (11.9, 19.9),
            (8.8, 13.4),
            (14.8, 13.1),
        ],
    };
    let mut pb = PathBuilder::new();
    let (fx, fy) = pts[0];
    pb.move_to(fx * s + offset_x, fy * s + offset_y);
    for &(x, y) in &pts[1..] {
        pb.line_to(x * s + offset_x, y * s + offset_y);
    }
    pb.close();
    pb.finish()
}

/// Renders a crisp vector cursor sprite using the default [`CursorMaterial::Vitrified`] finish.
pub fn render_cursor_sprite(preset: CursorPreset, logical_size: u32, scale: f64) -> CursorSprite {
    render_cursor_sprite_with_material(preset, CursorMaterial::Vitrified, logical_size, scale)
}

/// Renders a crisp vector cursor sprite for the given preset, material finish, logical size, and HiDPI scale.
pub fn render_cursor_sprite_with_material(
    preset: CursorPreset,
    material: CursorMaterial,
    logical_size: u32,
    scale: f64,
) -> CursorSprite {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let px = ((logical_size.max(16) as f64) * scale).round().max(16.0) as u32;
    let size = px as f32;
    let mut pixmap = Pixmap::new(px, px).expect("valid cursor pixmap");
    let aa = !matches!(preset, CursorPreset::Win95);
    let glass = matches!(material, CursorMaterial::Vitrified);
    let body_a: u8 = if glass { 155 } else { 255 };
    let rim_a: u8 = if glass { 215 } else { 255 };
    let glow_a: u8 = if glass { 65 } else { 88 };

    // 1. Soft drop shadow / Aero cyan halo
    if !matches!(preset, CursorPreset::Win95)
        && let Some(shadow_path) = build_arrow_path(size, preset, size * 0.04, size * 0.055)
    {
        let shadow_color = match preset {
            CursorPreset::KrystalAero | CursorPreset::LiquidOrb => {
                Color::from_rgba8(14, 165, 233, glow_a)
            }
            CursorPreset::WinVista => Color::from_rgba8(56, 189, 248, glow_a),
            _ => Color::from_rgba8(0, 0, 0, glow_a),
        };
        let mut sp = Paint {
            anti_alias: aa,
            ..Paint::default()
        };
        sp.set_color(shadow_color);
        pixmap.fill_path(
            &shadow_path,
            &sp,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }

    // 2. Main arrow body fill & stroke
    if let Some(body) = build_arrow_path(size, preset, 0.0, 0.0) {
        let mut fill = Paint {
            anti_alias: aa,
            ..Paint::default()
        };
        let (stops, border_color, border_w) = match preset {
            CursorPreset::KrystalAero => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(245, 253, 255, body_a.saturating_add(30)),
                    ),
                    GradientStop::new(0.45, Color::from_rgba8(105, 212, 255, body_a)),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(14, 116, 196, body_a.saturating_add(20)),
                    ),
                ],
                Color::from_rgba8(255, 255, 255, rim_a),
                (size / 26.0).max(1.0),
            ),
            CursorPreset::LiquidOrb => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(224, 247, 255, body_a.saturating_add(20)),
                    ),
                    GradientStop::new(0.5, Color::from_rgba8(56, 189, 248, body_a)),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(2, 102, 168, body_a.saturating_add(25)),
                    ),
                ],
                Color::from_rgba8(186, 230, 253, rim_a),
                (size / 26.0).max(1.0),
            ),
            CursorPreset::WinVista => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(255, 255, 255, body_a.saturating_add(35)),
                    ),
                    GradientStop::new(0.6, Color::from_rgba8(222, 242, 255, body_a)),
                    GradientStop::new(1.0, Color::from_rgba8(168, 216, 246, body_a)),
                ],
                Color::from_rgba8(28, 72, 112, rim_a),
                (size / 28.0).max(0.9),
            ),
            CursorPreset::WinXp => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(255, 255, 255, body_a.saturating_add(45)),
                    ),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(232, 238, 245, body_a.saturating_add(35)),
                    ),
                ],
                Color::from_rgba8(20, 20, 20, rim_a),
                (size / 28.0).max(0.9),
            ),
            CursorPreset::Win95 => (
                vec![
                    GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 255)),
                    GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 255)),
                ],
                Color::from_rgba8(0, 0, 0, 255),
                (size / 24.0).max(1.0),
            ),
            CursorPreset::MacAqua => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(68, 76, 92, body_a.saturating_add(45)),
                    ),
                    GradientStop::new(
                        0.5,
                        Color::from_rgba8(20, 24, 32, body_a.saturating_add(55)),
                    ),
                    GradientStop::new(1.0, Color::from_rgba8(6, 8, 12, body_a.saturating_add(65))),
                ],
                Color::from_rgba8(255, 255, 255, rim_a),
                (size / 22.0).max(1.1),
            ),
            CursorPreset::MacModern => (
                vec![
                    GradientStop::new(
                        0.0,
                        Color::from_rgba8(18, 20, 24, body_a.saturating_add(60)),
                    ),
                    GradientStop::new(
                        1.0,
                        Color::from_rgba8(10, 12, 16, body_a.saturating_add(70)),
                    ),
                ],
                Color::from_rgba8(255, 255, 255, rim_a),
                (size / 22.0).max(1.1),
            ),
        };

        if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(size * 0.72, size * 0.85),
            stops,
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            fill.shader = shader;
        }
        pixmap.fill_path(&body, &fill, FillRule::Winding, Transform::identity(), None);

        let mut stroke_paint = Paint {
            anti_alias: aa,
            ..Paint::default()
        };
        stroke_paint.set_color(border_color);
        let stroke = Stroke {
            width: border_w,
            ..Stroke::default()
        };
        pixmap.stroke_path(&body, &stroke_paint, &stroke, Transform::identity(), None);
    }

    // 3. Signature upper specular glass streak for Aero / Liquid cursors
    if matches!(
        preset,
        CursorPreset::KrystalAero | CursorPreset::LiquidOrb | CursorPreset::WinVista
    ) && let Some(glint) = PathBuilder::from_circle(size * 0.24, size * 0.28, size * 0.085)
    {
        let mut gp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        gp.set_color(Color::from_rgba8(255, 255, 255, 195));
        pixmap.fill_path(&glint, &gp, FillRule::Winding, Transform::identity(), None);
    }

    let hotspot = ((2.5 * (size / 24.0)).round() as u32).min(px.saturating_sub(1));
    CursorSprite {
        width: px,
        height: px,
        hotspot_x: hotspot,
        hotspot_y: hotspot,
        pixels: pixmap.data().to_vec(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_cursor_presets_render_non_empty_at_hidpi() {
        for preset in CursorPreset::all() {
            assert_eq!(CursorPreset::from_id(preset.as_str()), *preset);
            for scale in [1.0, 1.5, 2.0] {
                let sprite = render_cursor_sprite(*preset, 24, scale);
                assert!(sprite.width >= 24);
                assert_eq!(
                    sprite.pixels.len(),
                    (sprite.width * sprite.height * 4) as usize
                );
                assert!(
                    sprite.pixels.iter().any(|&b| b != 0),
                    "empty cursor for {preset:?} at {scale}x"
                );
            }
        }
    }
}
