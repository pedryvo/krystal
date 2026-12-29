//! Multi-profile vitrified Start Menu & Dock renderers (`docs/specs/menu-and-dock-sdd.md`).
//!
//! Renders all 6 selectable [`MenuShellStyle`] layouts using `tiny-skia`, `theme_engine::aero_kit`,
//! and embedded Crystal SVG icons (`krystal-kicker`, `win95`, `win-xp`, `win-vista`, `win8-start`,
//! `macos-dock`).

use std::path::PathBuf;

use anyhow::Result;
use serde::Deserialize;
use theme_engine::aero_kit::{
    IconGlyph, draw_aero_bevel_button, draw_aero_frame, draw_clipped_glass_sheen,
    draw_frosted_grain, draw_icon_glyph, draw_tinted_icon_glyph, fill_vertical_gradient_rect,
    rounded_rect_path,
};
use theme_engine::{MenuAnimationStyle, MenuShellStyle, TextEngine, ThemeManifest};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, SpreadMode,
    Stroke, Transform,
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
        cfg.menu_shell_style = parse_menu_shell_style(&override_style);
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
        MenuShellStyle::KrystalKicker => (438, 504),
        MenuShellStyle::Win95 => (258, 376),
        MenuShellStyle::WinXp => (412, 466),
        MenuShellStyle::WinVista => (438, 504),
        MenuShellStyle::Win8Start => (840, 492),
        MenuShellStyle::MacOsDock => (560, 108),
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
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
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
        let mut bp = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        bp.set_color(bc);
        let stroke = Stroke {
            width: bw,
            ..Stroke::default()
        };
        dst.stroke_path(&path, &bp, &stroke, Transform::identity(), None);
    }
}

fn draw_line(dst: &mut Pixmap, x1: f32, y1: f32, x2: f32, y2: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    if let Some(path) = pb.finish() {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color(color);
        dst.stroke_path(
            &path,
            &p,
            &Stroke {
                width,
                ..Stroke::default()
            },
            Transform::identity(),
            None,
        );
    }
}

fn draw_triangle_right(dst: &mut Pixmap, x: f32, y: f32, size: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + size, y + size * 0.5);
    pb.line_to(x, y + size);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color(color);
        dst.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_triangle_down(dst: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    pb.line_to(x + w, y);
    pb.line_to(x + w * 0.5, y + h);
    pb.close();
    if let Some(path) = pb.finish() {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color(color);
        dst.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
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

#[allow(clippy::too_many_arguments)]
fn draw_text_with_shadow(
    dst: &mut Pixmap,
    text_engine: &mut TextEngine,
    manifest: &ThemeManifest,
    text: &str,
    x: f32,
    y: f32,
    scale: f32,
    rgba: [u8; 4],
) {
    draw_text(
        dst,
        text_engine,
        manifest,
        text,
        x + 0.8 * scale,
        y + 1.0 * scale,
        scale,
        [8, 22, 38, 175],
    );
    draw_text(dst, text_engine, manifest, text, x, y, scale, rgba);
}

const APP_ROWS: [(&str, IconGlyph); 6] = [
    ("Krate Files", IconGlyph::Krate),
    ("Kadenza Music", IconGlyph::Kadenza),
    ("Terminal", IconGlyph::Terminal),
    ("Control Center", IconGlyph::ControlCenter),
    ("Audio & 10-Band EQ", IconGlyph::AudioEq),
    ("Displays", IconGlyph::Displays),
];

const PLACE_ROWS: [(&str, IconGlyph); 6] = [
    ("Home", IconGlyph::Home),
    ("Documents", IconGlyph::Documents),
    ("Pictures", IconGlyph::Pictures),
    ("Music", IconGlyph::Music),
    ("Settings", IconGlyph::Settings),
    ("Network", IconGlyph::Network),
];

/// Action triggered when clicking an item inside any of the 6 menu/dock styles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuStyleAction {
    LaunchCommand(&'static str),
    OpenPowerMenu,
}

fn spawn_command_for_app_index(idx: usize) -> Option<MenuStyleAction> {
    match idx {
        0 => Some(MenuStyleAction::LaunchCommand("krate")),
        1 => Some(MenuStyleAction::LaunchCommand("kadenza")),
        2 => Some(MenuStyleAction::LaunchCommand("terminal")),
        3 => Some(MenuStyleAction::LaunchCommand("krystal-control")),
        4 => Some(MenuStyleAction::LaunchCommand("kadenza")),
        5 => Some(MenuStyleAction::LaunchCommand("krystal-control")),
        _ => None,
    }
}

/// Logical-coordinate hit-testing matching the rendered geometry of all 6 menu/dock styles.
pub fn handle_menu_style_click(style: MenuShellStyle, lx: f64, ly: f64) -> Option<MenuStyleAction> {
    let (lw, lh) = menu_logical_size(style);
    let w = lw as f64;
    let h = lh as f64;

    match style {
        MenuShellStyle::WinVista | MenuShellStyle::KrystalKicker => {
            let frame_y = 26.0;
            let frame_h = h - frame_y;
            let left_col_x = 9.0;
            let left_col_y = frame_y + 10.0;
            let left_col_w = w * 0.625;
            let row_h = 52.0;

            if lx >= left_col_x && lx <= left_col_x + left_col_w {
                for i in 0..APP_ROWS.len() {
                    let ry = left_col_y + 8.0 + (i as f64) * row_h;
                    if ly >= ry && ly <= ry + 48.0 {
                        return spawn_command_for_app_index(i);
                    }
                }
            }

            let right_x = left_col_x + left_col_w + 10.0;
            let search_y = frame_y + frame_h - 42.0;
            if lx >= right_x && lx <= w - 8.0 && ly >= search_y - 4.0 && ly <= search_y + 36.0 {
                return Some(MenuStyleAction::OpenPowerMenu);
            }
            if lx >= right_x && lx <= w - 8.0 {
                for i in 0..PLACE_ROWS.len() {
                    let py = frame_y + 62.0 + (i as f64) * 44.0;
                    if ly >= py - 6.0 && ly <= py + 32.0 {
                        return match i {
                            4 => Some(MenuStyleAction::LaunchCommand("krystal-control")),
                            _ => Some(MenuStyleAction::LaunchCommand("krate")),
                        };
                    }
                }
            }
            None
        }
        MenuShellStyle::Win95 => {
            for i in 0..APP_ROWS.len() {
                let ry = 14.0 + (i as f64) * 48.0;
                if lx >= 38.0 && lx <= w - 8.0 && ly >= ry - 4.0 && ly <= ry + 40.0 {
                    return spawn_command_for_app_index(i);
                }
            }
            if ly >= h - 48.0 && lx >= 38.0 {
                return Some(MenuStyleAction::OpenPowerMenu);
            }
            None
        }
        MenuShellStyle::WinXp => {
            let body_y = 69.0;
            if lx >= 3.0 && lx <= w * 0.56 {
                for i in 0..APP_ROWS.len() {
                    let ry = body_y + 12.0 + (i as f64) * 52.0;
                    if ly >= ry - 4.0 && ly <= ry + 44.0 {
                        return spawn_command_for_app_index(i);
                    }
                }
            }
            if ly >= h - 44.0 && lx >= w - 200.0 {
                return Some(MenuStyleAction::OpenPowerMenu);
            }
            None
        }
        MenuShellStyle::Win8Start => {
            let tiles = [
                (0, 34.0, 82.0, 188.0, 174.0),
                (1, 238.0, 82.0, 348.0, 174.0),
                (2, 34.0, 274.0, 188.0, 174.0),
                (3, 238.0, 274.0, 348.0, 174.0),
                (5, 602.0, 274.0, 204.0, 174.0),
            ];
            for (idx, tx, ty, tw, th) in tiles {
                if lx >= tx && lx <= tx + tw && ly >= ty && ly <= ty + th {
                    return spawn_command_for_app_index(idx);
                }
            }
            None
        }
        MenuShellStyle::MacOsDock => {
            let step = (w - 96.0) / 6.0;
            for i in 0..6usize {
                let cx = 48.0 + (i as f64 + 0.5) * step;
                if (lx - cx).abs() <= step * 0.5 && ly >= 18.0 && ly <= h {
                    return spawn_command_for_app_index(i);
                }
            }
            None
        }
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
    let muted_text = [92, 114, 134, 255];
    let light_text = [244, 251, 255, 255];

    match style {
        MenuShellStyle::Win95 => {
            render_win95(&mut dst, w, h, scale, manifest, text_engine, dark_text);
        }
        MenuShellStyle::WinXp => {
            render_win_xp(
                &mut dst,
                w,
                h,
                scale,
                manifest,
                text_engine,
                dark_text,
                light_text,
            );
        }
        MenuShellStyle::WinVista | MenuShellStyle::KrystalKicker => {
            render_vista_aero(
                &mut dst,
                w,
                h,
                scale,
                manifest,
                text_engine,
                dark_text,
                muted_text,
                light_text,
            );
        }
        MenuShellStyle::Win8Start => {
            render_win8_start(&mut dst, w, h, scale, manifest, text_engine, light_text);
        }
        MenuShellStyle::MacOsDock => {
            render_macos_dock(&mut dst, w, h, scale);
        }
    }

    Ok(dst)
}

#[allow(clippy::too_many_arguments)]
fn render_vista_aero(
    dst: &mut Pixmap,
    w: f32,
    h: f32,
    scale: f32,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    dark_text: [u8; 4],
    muted_text: [u8; 4],
    light_text: [u8; 4],
) {
    // 26px transparent headroom so the crystalline user avatar frame protrudes cleanly above.
    let frame_y = 26.0 * scale;
    let frame_h = h - frame_y;
    let frame_r = 12.0 * scale;

    // Outer translucent dark-sapphire Aero glass shell with clipped sheen, grain & double rim.
    let is_metro = manifest.preset.eq_ignore_ascii_case("metro");
    if is_metro {
        fill_vertical_gradient_rect(
            dst,
            0.0,
            frame_y,
            w,
            frame_h,
            0.0,
            Color::from_rgba8(24, 24, 24, 252),
            Color::from_rgba8(17, 17, 17, 252),
            Some((Color::from_rgba8(64, 64, 64, 255), (1.0 * scale).max(1.0))),
        );
    } else {
        draw_aero_frame(
            dst,
            0.0,
            frame_y,
            w,
            frame_h,
            frame_r,
            Color::from_rgba8(32, 74, 114, 218),
            Color::from_rgba8(14, 34, 58, 232),
            scale,
            74,
        );
        draw_frosted_grain(dst, 0.0, frame_y, w, frame_h, frame_r, 0.018);
    }

    // Subtle square lower-left corner accent so it docks seamlessly into the taskbar K orb.
    let left_col_x = 9.0 * scale;
    let left_col_y = frame_y + 10.0 * scale;
    let left_col_w = w * 0.625;
    let left_col_h = frame_h - 62.0 * scale;

    // Luminous frosted white app pane.
    fill_vertical_gradient_rect(
        dst,
        left_col_x,
        left_col_y,
        left_col_w,
        left_col_h,
        7.0 * scale,
        Color::from_rgba8(252, 254, 255, 250),
        Color::from_rgba8(228, 240, 250, 246),
        Some((Color::from_rgba8(14, 36, 58, 130), (1.0 * scale).max(1.0))),
    );

    // 6 App rows with crisp embedded 3D Crystal SVG icons.
    let row_h = 52.0 * scale;
    let icon_sz = (32.0 * scale).round() as u32;
    for (i, (label, glyph)) in APP_ROWS.iter().enumerate() {
        let ry = left_col_y + 8.0 * scale + (i as f32) * row_h;
        if i == 0 {
            // Active glossy sky-blue Aero highlight pill.
            draw_aero_bevel_button(
                dst,
                left_col_x + 6.0 * scale,
                ry,
                left_col_w - 12.0 * scale,
                46.0 * scale,
                5.0 * scale,
                Color::from_rgba8(192, 231, 255, 245),
                Color::from_rgba8(116, 194, 244, 238),
                Color::from_rgba8(72, 148, 206, 220),
                scale,
            );
        }
        draw_icon_glyph(
            dst,
            *glyph,
            left_col_x + 16.0 * scale,
            ry + (46.0 * scale - icon_sz as f32) * 0.5,
            icon_sz,
        );
        draw_text(
            dst,
            text_engine,
            manifest,
            label,
            left_col_x + 16.0 * scale + icon_sz as f32 + 12.0 * scale,
            ry + 15.0 * scale,
            scale,
            dark_text,
        );
    }

    // Divider + "All Programs ▸".
    let div_y = left_col_y + left_col_h - 46.0 * scale;
    draw_line(
        dst,
        left_col_x + 12.0 * scale,
        div_y,
        left_col_x + left_col_w - 12.0 * scale,
        div_y,
        Color::from_rgba8(170, 196, 218, 220),
        (1.0 * scale).max(1.0),
    );
    draw_text(
        dst,
        text_engine,
        manifest,
        "All Programs",
        left_col_x + 22.0 * scale,
        div_y + 15.0 * scale,
        scale,
        dark_text,
    );
    draw_triangle_right(
        dst,
        left_col_x + 118.0 * scale,
        div_y + 18.0 * scale,
        7.0 * scale,
        Color::from_rgba8(32, 92, 148, 235),
    );

    // Crisp inset white Search Box with embedded blue magnifying glass icon.
    let search_y = frame_y + frame_h - 42.0 * scale;
    let search_h = 31.0 * scale;
    fill_vertical_gradient_rect(
        dst,
        left_col_x,
        search_y,
        left_col_w,
        search_h,
        5.0 * scale,
        Color::from_rgba8(244, 249, 255, 252),
        Color::from_rgba8(255, 255, 255, 252),
        Some((Color::from_rgba8(24, 62, 96, 175), (1.0 * scale).max(1.0))),
    );
    draw_text(
        dst,
        text_engine,
        manifest,
        "Search apps & files...",
        left_col_x + 12.0 * scale,
        search_y + 8.0 * scale,
        scale * 0.96,
        muted_text,
    );
    let search_icon_sz = (18.0 * scale).round() as u32;
    draw_icon_glyph(
        dst,
        IconGlyph::Search,
        left_col_x + left_col_w - search_icon_sz as f32 - 8.0 * scale,
        search_y + (search_h - search_icon_sz as f32) * 0.5,
        search_icon_sz,
    );

    // Right column: protruding crystalline user avatar frame!
    let right_x = left_col_x + left_col_w + 10.0 * scale;
    let right_w = w - right_x - 10.0 * scale;
    let avatar_box = 62.0 * scale;
    let avatar_x = right_x + (right_w - avatar_box) * 0.5;
    let avatar_y = 2.0 * scale;
    draw_aero_frame(
        dst,
        avatar_x - 3.0 * scale,
        avatar_y - 2.0 * scale,
        avatar_box + 6.0 * scale,
        avatar_box + 6.0 * scale,
        10.0 * scale,
        Color::from_rgba8(230, 246, 255, 215),
        Color::from_rgba8(118, 174, 218, 195),
        scale,
        92,
    );
    draw_icon_glyph(
        dst,
        IconGlyph::UserAvatar,
        avatar_x + 2.0 * scale,
        avatar_y + 2.0 * scale,
        (avatar_box - 4.0 * scale).round() as u32,
    );

    // Right column places links with crisp SVG icons and soft drop shadows.
    let place_icon_sz = (20.0 * scale).round() as u32;
    for (i, (label, glyph)) in PLACE_ROWS.iter().enumerate() {
        let py = frame_y + 62.0 * scale + (i as f32) * 44.0 * scale;
        draw_icon_glyph(
            dst,
            *glyph,
            right_x + 6.0 * scale,
            py - 1.0 * scale,
            place_icon_sz,
        );
        draw_text_with_shadow(
            dst,
            text_engine,
            manifest,
            label,
            right_x + 6.0 * scale + place_icon_sz as f32 + 9.0 * scale,
            py + 2.0 * scale,
            scale,
            light_text,
        );
        if i == 2 || i == 4 {
            draw_line(
                dst,
                right_x + 6.0 * scale,
                py + 30.0 * scale,
                right_x + right_w - 6.0 * scale,
                py + 30.0 * scale,
                Color::from_rgba8(205, 232, 255, 62),
                (1.0 * scale).max(1.0),
            );
        }
    }

    // Glossy beveled Aero split button: [Power | Shut down | ▾].
    let btn_w = right_w - 4.0 * scale;
    let btn_h = 31.0 * scale;
    let btn_x = right_x + 2.0 * scale;
    let btn_y = search_y;
    draw_aero_bevel_button(
        dst,
        btn_x,
        btn_y,
        btn_w,
        btn_h,
        5.0 * scale,
        Color::from_rgba8(110, 152, 192, 225),
        Color::from_rgba8(34, 62, 94, 240),
        Color::from_rgba8(12, 26, 46, 235),
        scale,
    );
    let pwr_sz = (18.0 * scale).round() as u32;
    draw_icon_glyph(
        dst,
        IconGlyph::Power,
        btn_x + 8.0 * scale,
        btn_y + (btn_h - pwr_sz as f32) * 0.5,
        pwr_sz,
    );
    draw_text_with_shadow(
        dst,
        text_engine,
        manifest,
        "Shut down",
        btn_x + 31.0 * scale,
        btn_y + 8.0 * scale,
        scale * 0.94,
        light_text,
    );
    let split_x = btn_x + btn_w - 22.0 * scale;
    draw_line(
        dst,
        split_x,
        btn_y + 5.0 * scale,
        split_x,
        btn_y + btn_h - 5.0 * scale,
        Color::from_rgba8(255, 255, 255, 110),
        (1.0 * scale).max(1.0),
    );
    draw_triangle_down(
        dst,
        split_x + 7.0 * scale,
        btn_y + 13.0 * scale,
        8.0 * scale,
        5.0 * scale,
        Color::from_rgba8(244, 251, 255, 235),
    );
}

fn render_win95(
    dst: &mut Pixmap,
    w: f32,
    h: f32,
    scale: f32,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    dark_text: [u8; 4],
) {
    // Classic 3D beveled gray frame.
    fill_round_rect(
        dst,
        0.0,
        0.0,
        w,
        h,
        1.0 * scale,
        Color::from_rgba8(198, 202, 208, 255),
        Some((Color::from_rgba8(54, 58, 66, 255), (1.5 * scale).max(1.0))),
    );
    draw_line(
        dst,
        2.0 * scale,
        2.0 * scale,
        w - 2.0 * scale,
        2.0 * scale,
        Color::from_rgba8(255, 255, 255, 255),
        (1.5 * scale).max(1.0),
    );
    draw_line(
        dst,
        2.0 * scale,
        2.0 * scale,
        2.0 * scale,
        h - 2.0 * scale,
        Color::from_rgba8(255, 255, 255, 255),
        (1.5 * scale).max(1.0),
    );
    // Sapphire vertical banner.
    fill_vertical_gradient_rect(
        dst,
        4.0 * scale,
        4.0 * scale,
        30.0 * scale,
        h - 8.0 * scale,
        0.0,
        Color::from_rgba8(12, 62, 134, 255),
        Color::from_rgba8(32, 120, 198, 255),
        None,
    );
    let icon_sz = (24.0 * scale).round() as u32;
    for (i, (label, glyph)) in APP_ROWS.iter().enumerate() {
        let ry = 14.0 * scale + (i as f32) * 48.0 * scale;
        if i == 0 {
            fill_round_rect(
                dst,
                38.0 * scale,
                ry - 4.0 * scale,
                w - 46.0 * scale,
                40.0 * scale,
                0.0,
                Color::from_rgba8(12, 68, 146, 255),
                None,
            );
        }
        draw_icon_glyph(dst, *glyph, 46.0 * scale, ry + 4.0 * scale, icon_sz);
        draw_text(
            dst,
            text_engine,
            manifest,
            label,
            80.0 * scale,
            ry + 9.0 * scale,
            scale,
            if i == 0 {
                [255, 255, 255, 255]
            } else {
                dark_text
            },
        );
    }
    draw_line(
        dst,
        42.0 * scale,
        h - 54.0 * scale,
        w - 10.0 * scale,
        h - 54.0 * scale,
        Color::from_rgba8(130, 134, 142, 255),
        (1.0 * scale).max(1.0),
    );
    draw_icon_glyph(
        dst,
        IconGlyph::Power,
        46.0 * scale,
        h - 40.0 * scale,
        (22.0 * scale).round() as u32,
    );
    draw_text(
        dst,
        text_engine,
        manifest,
        "Shut Down...",
        78.0 * scale,
        h - 36.0 * scale,
        scale,
        dark_text,
    );
}

#[allow(clippy::too_many_arguments)]
fn render_win_xp(
    dst: &mut Pixmap,
    w: f32,
    h: f32,
    scale: f32,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    dark_text: [u8; 4],
    light_text: [u8; 4],
) {
    // Royal-blue Luna outer shell.
    fill_vertical_gradient_rect(
        dst,
        0.0,
        0.0,
        w,
        h,
        10.0 * scale,
        Color::from_rgba8(32, 128, 224, 252),
        Color::from_rgba8(16, 84, 174, 252),
        Some((Color::from_rgba8(10, 52, 120, 255), (1.5 * scale).max(1.0))),
    );
    draw_clipped_glass_sheen(dst, 0.0, 0.0, w, 68.0 * scale, 10.0 * scale, 62);
    // User avatar + name in header.
    draw_icon_glyph(
        dst,
        IconGlyph::UserAvatar,
        14.0 * scale,
        12.0 * scale,
        (44.0 * scale).round() as u32,
    );
    draw_text_with_shadow(
        dst,
        text_engine,
        manifest,
        "Krystal User",
        70.0 * scale,
        26.0 * scale,
        scale * 1.08,
        light_text,
    );

    // Orange Luna top accent strip.
    fill_vertical_gradient_rect(
        dst,
        2.0 * scale,
        66.0 * scale,
        w - 4.0 * scale,
        3.0 * scale,
        0.0,
        Color::from_rgba8(245, 166, 66, 255),
        Color::from_rgba8(222, 114, 24, 255),
        None,
    );

    // Left white pane & right ice-blue pane.
    let body_y = 69.0 * scale;
    let body_h = h - 118.0 * scale;
    fill_round_rect(
        dst,
        3.0 * scale,
        body_y,
        w * 0.56,
        body_h,
        0.0,
        Color::from_rgba8(255, 255, 255, 252),
        None,
    );
    fill_round_rect(
        dst,
        w * 0.56 + 3.0 * scale,
        body_y,
        w * 0.44 - 6.0 * scale,
        body_h,
        0.0,
        Color::from_rgba8(212, 232, 252, 252),
        None,
    );

    let icon_sz = (28.0 * scale).round() as u32;
    for (i, (label, glyph)) in APP_ROWS.iter().enumerate() {
        let ry = body_y + 12.0 * scale + (i as f32) * 52.0 * scale;
        if i == 1 {
            draw_aero_bevel_button(
                dst,
                10.0 * scale,
                ry - 4.0 * scale,
                w * 0.56 - 16.0 * scale,
                44.0 * scale,
                5.0 * scale,
                Color::from_rgba8(255, 200, 128, 255),
                Color::from_rgba8(244, 146, 52, 255),
                Color::from_rgba8(208, 108, 20, 220),
                scale,
            );
        }
        draw_icon_glyph(dst, *glyph, 16.0 * scale, ry + 4.0 * scale, icon_sz);
        draw_text(
            dst,
            text_engine,
            manifest,
            label,
            52.0 * scale,
            ry + 11.0 * scale,
            scale,
            if i == 1 {
                [255, 255, 255, 255]
            } else {
                dark_text
            },
        );
    }

    let p_icon = (20.0 * scale).round() as u32;
    for (i, (label, glyph)) in PLACE_ROWS.iter().enumerate() {
        let ry = body_y + 18.0 * scale + (i as f32) * 44.0 * scale;
        draw_tinted_icon_glyph(
            dst,
            *glyph,
            w * 0.56 + 14.0 * scale,
            ry,
            p_icon,
            [24, 72, 146],
        );
        draw_text(
            dst,
            text_engine,
            manifest,
            label,
            w * 0.56 + 42.0 * scale,
            ry + 3.0 * scale,
            scale,
            [18, 58, 118, 255],
        );
    }

    // Bottom Luna Log Off (amber) and Turn Off (emerald green) buttons.
    draw_aero_bevel_button(
        dst,
        w - 196.0 * scale,
        h - 40.0 * scale,
        84.0 * scale,
        29.0 * scale,
        5.0 * scale,
        Color::from_rgba8(255, 202, 102, 255),
        Color::from_rgba8(224, 134, 24, 255),
        Color::from_rgba8(146, 78, 8, 220),
        scale,
    );
    draw_text_with_shadow(
        dst,
        text_engine,
        manifest,
        "Log Off",
        w - 177.0 * scale,
        h - 32.0 * scale,
        scale * 0.92,
        light_text,
    );
    draw_aero_bevel_button(
        dst,
        w - 102.0 * scale,
        h - 40.0 * scale,
        88.0 * scale,
        29.0 * scale,
        5.0 * scale,
        Color::from_rgba8(116, 212, 134, 255),
        Color::from_rgba8(32, 146, 58, 255),
        Color::from_rgba8(16, 86, 30, 220),
        scale,
    );
    draw_text_with_shadow(
        dst,
        text_engine,
        manifest,
        "Turn Off",
        w - 86.0 * scale,
        h - 32.0 * scale,
        scale * 0.92,
        light_text,
    );
}

fn render_win8_start(
    dst: &mut Pixmap,
    w: f32,
    h: f32,
    scale: f32,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    light_text: [u8; 4],
) {
    let is_metro = manifest.preset.eq_ignore_ascii_case("metro");
    if is_metro {
        fill_vertical_gradient_rect(
            dst,
            0.0,
            0.0,
            w,
            h,
            0.0,
            Color::from_rgba8(16, 20, 38, 255),
            Color::from_rgba8(12, 14, 26, 255),
            None,
        );
    } else {
        draw_aero_frame(
            dst,
            0.0,
            0.0,
            w,
            h,
            16.0 * scale,
            Color::from_rgba8(18, 62, 108, 224),
            Color::from_rgba8(10, 32, 64, 238),
            scale,
            64,
        );
        draw_frosted_grain(dst, 0.0, 0.0, w, h, 16.0 * scale, 0.016);
    }
    draw_text_with_shadow(
        dst,
        text_engine,
        manifest,
        "Start",
        34.0 * scale,
        26.0 * scale,
        scale * 1.45,
        light_text,
    );

    let tiles = [
        (
            "Krate",
            IconGlyph::Krate,
            34.0,
            82.0,
            188.0,
            174.0,
            (32, 118, 214),
            (18, 72, 152),
        ),
        (
            "Kadenza",
            IconGlyph::Kadenza,
            238.0,
            82.0,
            348.0,
            174.0,
            (14, 165, 214),
            (8, 102, 156),
        ),
        (
            "21°C  Weather",
            IconGlyph::Browser,
            602.0,
            82.0,
            204.0,
            174.0,
            (56, 189, 248),
            (14, 116, 168),
        ),
        (
            "Terminal",
            IconGlyph::Terminal,
            34.0,
            274.0,
            188.0,
            174.0,
            (46, 62, 82),
            (22, 32, 46),
        ),
        (
            "Control Center",
            IconGlyph::ControlCenter,
            238.0,
            274.0,
            348.0,
            174.0,
            (18, 148, 168),
            (12, 88, 116),
        ),
        (
            "Displays",
            IconGlyph::Displays,
            602.0,
            274.0,
            204.0,
            174.0,
            (92, 84, 188),
            (54, 46, 124),
        ),
    ];

    for (label, glyph, tx, ty, tw, th, top_rgb, bot_rgb) in tiles {
        let x = tx * scale;
        let y = ty * scale;
        let tile_w = tw * scale;
        let tile_h = th * scale;
        if is_metro {
            fill_vertical_gradient_rect(
                dst,
                x,
                y,
                tile_w,
                tile_h,
                0.0,
                Color::from_rgba8(top_rgb.0, top_rgb.1, top_rgb.2, 255),
                Color::from_rgba8(top_rgb.0, top_rgb.1, top_rgb.2, 255),
                Some((Color::from_rgba8(255, 255, 255, 42), (1.0 * scale).max(1.0))),
            );
        } else {
            draw_aero_frame(
                dst,
                x,
                y,
                tile_w,
                tile_h,
                8.0 * scale,
                Color::from_rgba8(top_rgb.0, top_rgb.1, top_rgb.2, 232),
                Color::from_rgba8(bot_rgb.0, bot_rgb.1, bot_rgb.2, 238),
                scale,
                68,
            );
        }
        let icon_sz = (64.0 * scale).round() as u32;
        draw_icon_glyph(
            dst,
            glyph,
            x + (tile_w - icon_sz as f32) * 0.5,
            y + (tile_h - icon_sz as f32) * 0.42,
            icon_sz,
        );
        draw_text_with_shadow(
            dst,
            text_engine,
            manifest,
            label,
            x + 16.0 * scale,
            y + tile_h - 34.0 * scale,
            scale * 1.05,
            light_text,
        );
    }
}

fn render_macos_dock(dst: &mut Pixmap, w: f32, _h: f32, scale: f32) {
    // Floating translucent glass shelf resting near the bottom with subtle reflection.
    let shelf_y = 50.0 * scale;
    let shelf_h = 44.0 * scale;
    draw_aero_frame(
        dst,
        16.0 * scale,
        shelf_y,
        w - 32.0 * scale,
        shelf_h,
        12.0 * scale,
        Color::from_rgba8(226, 242, 255, 168),
        Color::from_rgba8(98, 148, 198, 152),
        scale,
        92,
    );

    let dock_icons = [
        (IconGlyph::Krate, true),
        (IconGlyph::Kadenza, true),
        (IconGlyph::Terminal, false),
        (IconGlyph::ControlCenter, false),
        (IconGlyph::Browser, true),
        (IconGlyph::AudioEq, false),
    ];

    let step = (w - 96.0 * scale) / (dock_icons.len() as f32);
    for (i, (glyph, active)) in dock_icons.iter().enumerate() {
        let mag = if i == 1 {
            dock_magnification(0.0) * 0.92
        } else {
            1.0
        };
        let icon_sz = (46.0 * scale * mag).round() as u32;
        let cx = 48.0 * scale + (i as f32 + 0.5) * step;
        let ix = cx - (icon_sz as f32) * 0.5;
        let iy = shelf_y + shelf_h - (icon_sz as f32) - 10.0 * scale;
        draw_icon_glyph(dst, *glyph, ix, iy, icon_sz);

        if *active {
            // Glowing aqua active indicator orb beneath the icon.
            let mut pb = PathBuilder::new();
            pb.push_circle(cx, shelf_y + shelf_h - 6.0 * scale, 3.2 * scale);
            if let Some(path) = pb.finish() {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                if let Some(grad) = LinearGradient::new(
                    Point::from_xy(cx, shelf_y + shelf_h - 9.0 * scale),
                    Point::from_xy(cx, shelf_y + shelf_h - 3.0 * scale),
                    vec![
                        GradientStop::new(0.0, Color::from_rgba8(224, 251, 255, 255)),
                        GradientStop::new(1.0, Color::from_rgba8(56, 189, 248, 255)),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    p.shader = grad;
                }
                dst.fill_path(&path, &p, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_menu_styles_render_non_empty_at_hidpi() {
        let manifest =
            ThemeManifest::from_toml_str(include_str!("../../../themes/frutiger-aero.toml"))
                .unwrap_or_else(|_| ThemeManifest::plastik_2026());
        let mut text_engine = TextEngine::from_manifest(&manifest);
        let styles = [
            MenuShellStyle::KrystalKicker,
            MenuShellStyle::Win95,
            MenuShellStyle::WinXp,
            MenuShellStyle::WinVista,
            MenuShellStyle::Win8Start,
            MenuShellStyle::MacOsDock,
        ];
        for style in styles {
            let pix = render_menu_style_pixmap(style, &manifest, &mut text_engine, 1.5)
                .expect("menu style should render");
            let (lw, lh) = menu_logical_size(style);
            assert_eq!(pix.width(), ((lw as f32) * 1.5).round() as u32);
            assert_eq!(pix.height(), ((lh as f32) * 1.5).round() as u32);
            assert!(pix.pixels().iter().any(|p| p.alpha() > 20));
            if let Ok(dir) = std::env::var("KRYSTAL_DUMP_PREVIEW_DIR") {
                let _ = std::fs::create_dir_all(&dir);
                let name = match style {
                    MenuShellStyle::KrystalKicker => "krystal-kicker",
                    MenuShellStyle::Win95 => "win95",
                    MenuShellStyle::WinXp => "win-xp",
                    MenuShellStyle::WinVista => "win-vista",
                    MenuShellStyle::Win8Start => "win8-start",
                    MenuShellStyle::MacOsDock => "macos-dock",
                };
                let _ = pix.save_png(format!("{dir}/{name}.png"));
            }
        }
    }
}
