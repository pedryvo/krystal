//! Multi-profile vitrified Start Menu & Dock renderers (`docs/specs/menu-and-dock-sdd.md`).
//!
//! Renders all 6 selectable [`MenuShellStyle`] layouts using `tiny-skia` + `theme-engine`
//! tokens (`krystal-kicker`, `win95`, `win-xp`, `win-vista`, `win8-start`, `macos-dock`).

use std::path::PathBuf;

use anyhow::Result;
use serde::Deserialize;
use theme_engine::{MenuAnimationStyle, MenuShellStyle, TextEngine, ThemeManifest};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, Rect,
    SpreadMode, Stroke, Transform,
};

/// Persisted subset of `~/.config/krystal/control_center.toml` consumed by `shell-kicker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(default)]
pub struct ShellMenuConfig {
    pub menu_shell_style: MenuShellStyle,
    pub menu_animation_style: MenuAnimationStyle,
}

/// Loads the configured [`MenuShellStyle`] and [`MenuAnimationStyle`] from
/// `KRYSTAL_MENU_STYLE` or `~/.config/krystal/control_center.toml`.
pub fn load_shell_menu_config() -> ShellMenuConfig {
    let mut cfg = read_config_file().unwrap_or_default();
    if let Ok(override_style) = std::env::var("KRYSTAL_MENU_STYLE") {
        cfg.menu_shell_style = match override_style.trim().to_ascii_lowercase().as_str() {
            "win95" | "win98" => MenuShellStyle::Win95,
            "win-xp" | "xp" => MenuShellStyle::WinXp,
            "win-vista" | "vista" | "win7" => MenuShellStyle::WinVista,
            "win8" | "win8-start" => MenuShellStyle::Win8Start,
            "macos-dock" | "dock" | "macos" => MenuShellStyle::MacOsDock,
            _ => MenuShellStyle::KrystalKicker,
        };
    }
    cfg
}

fn read_config_file() -> Option<ShellMenuConfig> {
    let path = if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        PathBuf::from(xdg).join("krystal/control_center.toml")
    } else {
        let home = std::env::var_os("HOME")?;
        PathBuf::from(home).join(".config/krystal/control_center.toml")
    };
    let text = std::fs::read_to_string(path).ok()?;
    let mut cfg = ShellMenuConfig::default();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim().trim_matches('"').trim_matches('\'');
        match key {
            "menu_shell_style" => {
                cfg.menu_shell_style = parse_menu_shell_style(val);
            }
            "menu_animation_style" => {
                cfg.menu_animation_style = match val.to_ascii_lowercase().as_str() {
                    "zoom-tiles" | "zoom_tiles" => MenuAnimationStyle::ZoomTiles,
                    "spring-bounce" | "spring_bounce" => MenuAnimationStyle::SpringBounce,
                    "instant" => MenuAnimationStyle::Instant,
                    _ => MenuAnimationStyle::Slide,
                };
            }
            _ => {}
        }
    }
    Some(cfg)
}

fn parse_menu_shell_style(raw: &str) -> MenuShellStyle {
    match raw.trim().to_ascii_lowercase().as_str() {
        "win95" | "win98" => MenuShellStyle::Win95,
        "win-xp" | "win_xp" | "xp" => MenuShellStyle::WinXp,
        "win-vista" | "win_vista" | "vista" | "win7" => MenuShellStyle::WinVista,
        "win8" | "win8-start" | "win8_start" => MenuShellStyle::Win8Start,
        "macos-dock" | "macos_dock" | "dock" | "macos" => MenuShellStyle::MacOsDock,
        _ => MenuShellStyle::KrystalKicker,
    }
}

/// Returns the logical `(width, height)` for the selected menu/dock style.
pub const fn menu_logical_size(style: MenuShellStyle) -> (u32, u32) {
    match style {
        MenuShellStyle::KrystalKicker => (340, 440),
        MenuShellStyle::Win95 => (240, 360),
        MenuShellStyle::WinXp => (380, 440),
        MenuShellStyle::WinVista => (420, 490),
        MenuShellStyle::Win8Start => (860, 520),
        MenuShellStyle::MacOsDock => (560, 82),
    }
}

/// Computes parabolic macOS Dock magnification factor (`1.0..=1.45`) for an icon
/// at `distance_px` from the pointer.
pub fn dock_magnification(distance_px: f32) -> f32 {
    let sigma = 54.0_f32;
    let boost = (-distance_px * distance_px / (2.0 * sigma * sigma)).exp();
    1.0 + 0.45 * boost
}

/// Computes normalized tile entrance scale for Windows 8 `ZoomTiles` staggered animation.
pub fn win8_tile_stagger_scale(progress: f32, column_index: usize, reduce_motion: bool) -> f32 {
    if reduce_motion {
        return 1.0;
    }
    let delay = (column_index as f32) * 0.08;
    let t = ((progress - delay) / (1.0 - delay).max(0.1)).clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    0.92 + 0.08 * eased
}

#[allow(clippy::too_many_arguments)]
fn fill_round_rect(
    dst: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: Color,
    border: Option<(Color, f32)>,
) {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    if r <= 0.5 {
        if let Some(rect) = Rect::from_xywh(x, y, w, h) {
            pb.push_rect(rect);
        }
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
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    dst.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
    if let Some((bc, bw)) = border {
        let mut sp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        sp.set_color(bc);
        let stroke = Stroke {
            width: bw,
            ..Stroke::default()
        };
        dst.stroke_path(&path, &sp, &stroke, Transform::identity(), None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    dst: &mut Pixmap,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    text: &str,
    x: f32,
    y: f32,
    scale: f32,
    rgba: [u8; 4],
) {
    let raster = text_engine.rasterize_text(text, scale, manifest.text.hinting_mode, rgba);
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let ox = x.round() as i32;
    let oy = y.round() as i32;
    let pixels = dst.pixels_mut();
    for ry in 0..raster.height as i32 {
        let ty = oy + ry;
        if ty < 0 || ty >= dst_h {
            continue;
        }
        for rx in 0..raster.width as i32 {
            let tx = ox + rx;
            if tx < 0 || tx >= dst_w {
                continue;
            }
            let si = ((ry as u32 * raster.width + rx as u32) * 4) as usize;
            let sa = raster.pixels[si + 3] as f32 / 255.0;
            if sa <= 0.001 {
                continue;
            }
            let di = (ty as usize) * (dst_w as usize) + tx as usize;
            let d = pixels[di];
            let inv = 1.0 - sa;
            let sr = raster.pixels[si] as f32 * sa;
            let sg = raster.pixels[si + 1] as f32 * sa;
            let sb = raster.pixels[si + 2] as f32 * sa;
            let nr = (sr + d.red() as f32 * inv).round().clamp(0.0, 255.0) as u8;
            let ng = (sg + d.green() as f32 * inv).round().clamp(0.0, 255.0) as u8;
            let nb = (sb + d.blue() as f32 * inv).round().clamp(0.0, 255.0) as u8;
            let na = ((sa * 255.0) + d.alpha() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(nr, ng, nb, na) {
                pixels[di] = pm;
            }
        }
    }
}

fn draw_diagonal_sheen(dst: &mut Pixmap, w: f32, h: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(w * 0.08, 0.0);
    pb.line_to(w * 0.42, 0.0);
    pb.line_to(w * 0.14, h * 0.65);
    pb.line_to(0.0, h * 0.42);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(grad) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(w * 0.35, h * 0.55),
            vec![
                GradientStop::new(0.0, Color::from_rgba8(255, 255, 255, 62)),
                GradientStop::new(1.0, Color::from_rgba8(255, 255, 255, 0)),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            p.shader = grad;
        }
        dst.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

/// Renders the selected [`MenuShellStyle`] into a crisp RGBA8 [`Pixmap`].
pub fn render_menu_style_pixmap(
    style: MenuShellStyle,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    scale: f32,
) -> Result<Pixmap> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (lw, lh) = menu_logical_size(style);
    let pw = ((lw as f32) * scale).round().max(32.0) as u32;
    let ph = ((lh as f32) * scale).round().max(32.0) as u32;
    let w = pw as f32;
    let h = ph as f32;
    let mut dst = Pixmap::new(pw, ph).expect("valid menu pixmap");

    let dark_text = [18, 36, 56, 255];
    let light_text = [242, 251, 255, 255];
    let apps = [
        "Krate Files",
        "Kadenza Music",
        "Terminal",
        "Control Center",
        "Audio & 10-Band EQ",
        "Displays",
    ];
    let places = [
        "Home",
        "Documents",
        "Pictures",
        "Music",
        "Settings",
        "Network",
    ];

    match style {
        MenuShellStyle::Win95 => {
            fill_round_rect(
                &mut dst,
                0.0,
                0.0,
                w,
                h,
                2.0 * scale,
                Color::from_rgba8(212, 216, 222, 248),
                Some((Color::from_rgba8(255, 255, 255, 255), 1.5 * scale)),
            );
            fill_round_rect(
                &mut dst,
                3.0 * scale,
                3.0 * scale,
                28.0 * scale,
                h - 6.0 * scale,
                0.0,
                Color::from_rgba8(18, 86, 152, 255),
                None,
            );
            for (i, item) in apps.iter().enumerate() {
                let y = 16.0 * scale + i as f32 * 44.0 * scale;
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    item,
                    42.0 * scale,
                    y,
                    scale,
                    dark_text,
                );
            }
            fill_round_rect(
                &mut dst,
                38.0 * scale,
                h - 44.0 * scale,
                w - 46.0 * scale,
                32.0 * scale,
                2.0 * scale,
                Color::from_rgba8(192, 198, 206, 255),
                Some((Color::from_rgba8(110, 118, 128, 255), 1.0 * scale)),
            );
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Shut Down...",
                48.0 * scale,
                h - 35.0 * scale,
                scale,
                dark_text,
            );
        }
        MenuShellStyle::WinXp => {
            fill_round_rect(
                &mut dst,
                0.0,
                0.0,
                w,
                h,
                10.0 * scale,
                Color::from_rgba8(232, 242, 252, 242),
                Some((Color::from_rgba8(255, 255, 255, 235), 1.5 * scale)),
            );
            fill_round_rect(
                &mut dst,
                2.0 * scale,
                2.0 * scale,
                w - 4.0 * scale,
                56.0 * scale,
                9.0 * scale,
                Color::from_rgba8(22, 115, 188, 250),
                None,
            );
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Krystal User",
                64.0 * scale,
                20.0 * scale,
                scale,
                light_text,
            );
            fill_round_rect(
                &mut dst,
                w * 0.56,
                60.0 * scale,
                w * 0.43,
                h - 108.0 * scale,
                4.0 * scale,
                Color::from_rgba8(198, 224, 248, 220),
                None,
            );
            for (i, item) in apps.iter().enumerate() {
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    item,
                    18.0 * scale,
                    78.0 * scale + i as f32 * 44.0 * scale,
                    scale,
                    dark_text,
                );
            }
            for (i, p) in places.iter().enumerate() {
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    p,
                    w * 0.59,
                    78.0 * scale + i as f32 * 40.0 * scale,
                    scale,
                    dark_text,
                );
            }
            fill_round_rect(
                &mut dst,
                2.0 * scale,
                h - 46.0 * scale,
                w - 4.0 * scale,
                44.0 * scale,
                8.0 * scale,
                Color::from_rgba8(24, 108, 178, 245),
                None,
            );
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Log Off    |    Turn Off",
                w * 0.50,
                h - 32.0 * scale,
                scale,
                light_text,
            );
        }
        MenuShellStyle::WinVista | MenuShellStyle::KrystalKicker => {
            // Double-rim frosted Aero Glass frame.
            fill_round_rect(
                &mut dst,
                0.0,
                0.0,
                w,
                h,
                12.0 * scale,
                Color::from_rgba8(18, 52, 86, 212),
                Some((Color::from_rgba8(255, 255, 255, 210), 1.5 * scale)),
            );
            draw_diagonal_sheen(&mut dst, w, h);
            // Left light-frosted app pane.
            fill_round_rect(
                &mut dst,
                10.0 * scale,
                10.0 * scale,
                w * 0.58,
                h - 74.0 * scale,
                8.0 * scale,
                Color::from_rgba8(236, 248, 255, 228),
                Some((Color::from_rgba8(255, 255, 255, 220), 1.0 * scale)),
            );
            for (i, item) in apps.iter().enumerate() {
                let y = 26.0 * scale + i as f32 * 52.0 * scale;
                if i == 0 {
                    fill_round_rect(
                        &mut dst,
                        18.0 * scale,
                        y - 8.0 * scale,
                        w * 0.54,
                        38.0 * scale,
                        6.0 * scale,
                        Color::from_rgba8(56, 189, 248, 86),
                        Some((Color::from_rgba8(56, 189, 248, 165), 1.0 * scale)),
                    );
                }
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    item,
                    28.0 * scale,
                    y,
                    scale,
                    dark_text,
                );
            }
            // Right translucent Aero places column.
            for (i, p) in places.iter().enumerate() {
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    p,
                    w * 0.64,
                    38.0 * scale + i as f32 * 44.0 * scale,
                    scale,
                    light_text,
                );
            }
            // Embedded search box.
            fill_round_rect(
                &mut dst,
                10.0 * scale,
                h - 52.0 * scale,
                w * 0.58,
                34.0 * scale,
                7.0 * scale,
                Color::from_rgba8(245, 252, 255, 240),
                Some((Color::from_rgba8(125, 211, 252, 220), 1.2 * scale)),
            );
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Search apps & files...",
                22.0 * scale,
                h - 43.0 * scale,
                scale,
                [64, 92, 118, 255],
            );
            // Glowing Shut down pill.
            fill_round_rect(
                &mut dst,
                w * 0.63,
                h - 52.0 * scale,
                w * 0.34,
                34.0 * scale,
                7.0 * scale,
                Color::from_rgba8(216, 68, 56, 226),
                Some((Color::from_rgba8(255, 210, 205, 210), 1.2 * scale)),
            );
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Shut down ▾",
                w * 0.66,
                h - 43.0 * scale,
                scale,
                light_text,
            );
        }
        MenuShellStyle::Win8Start => {
            fill_round_rect(
                &mut dst,
                0.0,
                0.0,
                w,
                h,
                14.0 * scale,
                Color::from_rgba8(10, 32, 58, 222),
                Some((Color::from_rgba8(125, 211, 252, 195), 1.5 * scale)),
            );
            draw_diagonal_sheen(&mut dst, w, h);
            draw_text(
                &mut dst,
                text_engine,
                manifest,
                "Start",
                32.0 * scale,
                22.0 * scale,
                scale,
                light_text,
            );
            let tiles = [
                ("Krate Files", Color::from_rgba8(14, 148, 218, 220), 2),
                ("Kadenza", Color::from_rgba8(16, 178, 134, 220), 1),
                ("21°C Clear", Color::from_rgba8(56, 189, 248, 220), 1),
                ("Terminal", Color::from_rgba8(30, 58, 95, 230), 1),
                ("Control Center", Color::from_rgba8(79, 70, 229, 215), 2),
                ("Audio 10-Band", Color::from_rgba8(217, 119, 6, 220), 1),
            ];
            let mut tx = 32.0 * scale;
            let mut ty = 78.0 * scale;
            let unit_w = 186.0 * scale;
            let tile_h = 128.0 * scale;
            let gap = 16.0 * scale;
            for (i, (label, col, span)) in tiles.iter().enumerate() {
                let s = win8_tile_stagger_scale(1.0, i % 4, manifest.motion.reduce_motion);
                let tw = (unit_w * *span as f32 + gap * (*span as f32 - 1.0)) * s;
                if tx + tw > w - 24.0 * scale {
                    tx = 32.0 * scale;
                    ty += tile_h + gap;
                }
                fill_round_rect(
                    &mut dst,
                    tx,
                    ty,
                    tw,
                    tile_h * s,
                    6.0 * scale,
                    *col,
                    Some((Color::from_rgba8(255, 255, 255, 165), 1.2 * scale)),
                );
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    label,
                    tx + 14.0 * scale,
                    ty + tile_h * s - 32.0 * scale,
                    scale,
                    light_text,
                );
                tx += tw + gap;
            }
        }
        MenuShellStyle::MacOsDock => {
            fill_round_rect(
                &mut dst,
                4.0 * scale,
                10.0 * scale,
                w - 8.0 * scale,
                h - 14.0 * scale,
                20.0 * scale,
                Color::from_rgba8(220, 242, 255, 168),
                Some((Color::from_rgba8(255, 255, 255, 225), 1.5 * scale)),
            );
            let icons = ["Krate", "Kadenza", "Term", "Config", "Audio", "Trash"];
            let step = (w - 40.0 * scale) / icons.len() as f32;
            for (i, label) in icons.iter().enumerate() {
                let ix = 20.0 * scale + i as f32 * step;
                let mag = dock_magnification((i as f32 - 2.5).abs() * 28.0);
                let box_s = (36.0 * scale * (0.85 + 0.15 * mag)).min(52.0 * scale);
                fill_round_rect(
                    &mut dst,
                    ix + (step - box_s) * 0.5,
                    (h - box_s) * 0.5,
                    box_s,
                    box_s,
                    11.0 * scale,
                    Color::from_rgba8(24, 138, 224, 215),
                    Some((Color::from_rgba8(255, 255, 255, 210), 1.2 * scale)),
                );
                draw_text(
                    &mut dst,
                    text_engine,
                    manifest,
                    label,
                    ix + 10.0 * scale,
                    h - 24.0 * scale,
                    scale * 0.88,
                    dark_text,
                );
            }
        }
    }

    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_menu_styles_render_non_empty_at_hidpi() {
        let manifest = ThemeManifest::plastik_2026();
        let mut text_engine = TextEngine::from_manifest(&manifest);
        for style in MenuShellStyle::all() {
            let pm = render_menu_style_pixmap(*style, &manifest, &mut text_engine, 1.5)
                .expect("render menu style");
            assert!(
                pm.data().iter().any(|&b| b != 0),
                "empty pixmap for {style:?}"
            );
        }
        assert!(dock_magnification(0.0) > dock_magnification(80.0));
        assert_eq!(win8_tile_stagger_scale(0.2, 2, true), 1.0);
    }
}
