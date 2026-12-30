//! Windows 11-style Quick Settings popover (`shell-kicker`).
//!
//! Accessible from the right-hand tray cluster across all 6 menu/dock styles.
//! Uses fast, real Linux CLI backends (`nmcli`, `bluetoothctl`, `wpctl`,
//! `brightnessctl`, `powerprofilesctl`) behind a decoupled interface so they
//! can later be swapped to native `zbus` without touching UI code.

use std::process::Command;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use theme_engine::aero_kit::{
    IconGlyph, draw_aero_bevel_button, draw_aero_frame, draw_frosted_grain, draw_icon_glyph,
    draw_soft_shadow, fill_vertical_gradient_rect, rounded_rect_path,
};
use theme_engine::{TextEngine, ThemeManifest};
use tiny_skia::{Color, FillRule, Paint, Pixmap, Stroke, Transform};

/// Logical `(width, height)` of the Quick Settings popover.
pub const QUICK_SETTINGS_LOGICAL_SIZE: (u32, u32) = (368, 392);

/// Power profile options exposed in the Quick Settings 2×3 toggle grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PowerProfile {
    PowerSaver,
    #[default]
    Balanced,
    Performance,
}

impl PowerProfile {
    pub const fn label(self) -> &'static str {
        match self {
            Self::PowerSaver => "Saver",
            Self::Balanced => "Balanced",
            Self::Performance => "Perf",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::PowerSaver => Self::Balanced,
            Self::Balanced => Self::Performance,
            Self::Performance => Self::PowerSaver,
        }
    }

    pub const fn cli_arg(self) -> &'static str {
        match self {
            Self::PowerSaver => "power-saver",
            Self::Balanced => "balanced",
            Self::Performance => "performance",
        }
    }
}

/// Live state for the Quick Settings popover.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuickSettingsState {
    pub wifi_enabled: bool,
    pub wifi_ssid: Option<String>,
    pub bluetooth_enabled: bool,
    pub bluetooth_device: Option<String>,
    pub dnd_enabled: bool,
    pub night_light_enabled: bool,
    pub power_profile: PowerProfile,
    pub volume_percent: u8,
    pub muted: bool,
    pub brightness_percent: u8,
    pub battery_percent: Option<u8>,
}

impl Default for QuickSettingsState {
    fn default() -> Self {
        Self {
            wifi_enabled: true,
            wifi_ssid: Some("Wi-Fi".to_string()),
            bluetooth_enabled: false,
            bluetooth_device: None,
            dnd_enabled: false,
            night_light_enabled: false,
            power_profile: PowerProfile::Balanced,
            volume_percent: 68,
            muted: false,
            brightness_percent: 80,
            battery_percent: Some(92),
        }
    }
}

impl QuickSettingsState {
    /// Probes real system status using `nmcli`, `bluetoothctl`, `wpctl`, and `/sys/class/power_supply`.
    pub fn probe_system() -> Self {
        let mut s = Self::default();
        if let Some(out) = run_stdout("nmcli", &["radio", "wifi"]) {
            s.wifi_enabled = out.trim().eq_ignore_ascii_case("enabled");
        }
        if let Some(out) = run_stdout("nmcli", &["-t", "-f", "active,ssid", "dev", "wifi"]) {
            s.wifi_ssid = out
                .lines()
                .find_map(|l| l.strip_prefix("yes:"))
                .filter(|ssid| !ssid.is_empty())
                .map(ToOwned::to_owned);
        }
        if let Some(out) = run_stdout("bluetoothctl", &["show"]) {
            s.bluetooth_enabled = out.contains("Powered: yes");
        }
        if let Some(out) = run_stdout("wpctl", &["get-volume", "@DEFAULT_AUDIO_SINK@"]) {
            s.muted = out.contains("[MUTED]");
            if let Some(val) = out
                .split_whitespace()
                .nth(1)
                .and_then(|v| v.parse::<f32>().ok())
            {
                s.volume_percent = (val * 100.0).round().clamp(0.0, 100.0) as u8;
            }
        }
        if let Some(out) = run_stdout("brightnessctl", &["-m"]) {
            let pct = out
                .split(',')
                .nth(3)
                .and_then(|p| p.trim_end_matches('%').parse::<u8>().ok());
            if let Some(p) = pct {
                s.brightness_percent = p.min(100);
            }
        }
        if let Some(cap) = std::fs::read_to_string("/sys/class/power_supply/BAT0/capacity")
            .ok()
            .and_then(|t| t.trim().parse::<u8>().ok())
        {
            s.battery_percent = Some(cap.min(100));
        }
        s
    }

    pub fn toggle_wifi(&mut self) {
        self.wifi_enabled = !self.wifi_enabled;
        let arg = if self.wifi_enabled { "on" } else { "off" };
        spawn_cli_detached("nmcli", &["radio", "wifi", arg]);
    }

    pub fn toggle_bluetooth(&mut self) {
        self.bluetooth_enabled = !self.bluetooth_enabled;
        let arg = if self.bluetooth_enabled { "on" } else { "off" };
        spawn_cli_detached("bluetoothctl", &["power", arg]);
    }

    pub fn cycle_power_profile(&mut self) {
        self.power_profile = self.power_profile.next();
        let arg = self.power_profile.cli_arg();
        spawn_cli_detached("powerprofilesctl", &["set", arg]);
    }

    pub fn set_volume(&mut self, percent: u8) {
        self.volume_percent = percent.min(100);
        let arg = format!("{}%", self.volume_percent);
        std::thread::spawn(move || {
            let _ = run_stdout("wpctl", &["set-volume", "@DEFAULT_AUDIO_SINK@", &arg]);
        });
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        spawn_cli_detached("wpctl", &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"]);
    }

    pub fn set_brightness(&mut self, percent: u8) {
        self.brightness_percent = percent.min(100);
        let arg = format!("{}%", self.brightness_percent);
        std::thread::spawn(move || {
            let _ = run_stdout("brightnessctl", &["set", &arg]);
        });
    }

    pub fn launch_screenshot(&self) {
        let _ = Command::new("krystal-shot")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

fn spawn_cli_detached(bin: &'static str, args: &[&'static str]) {
    let owned: Vec<&'static str> = args.to_vec();
    std::thread::spawn(move || {
        let _ = run_stdout(bin, &owned);
    });
}

fn run_stdout(bin: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(bin).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        None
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
            let nr = (raster.pixels[si] as f32 * sa + d.red() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            let ng = (raster.pixels[si + 1] as f32 * sa + d.green() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            let nb = (raster.pixels[si + 2] as f32 * sa + d.blue() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            let na = ((sa * 255.0) + d.alpha() as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(nr, ng, nb, na) {
                pixels[di] = pm;
            }
        }
    }
}

/// Action emitted when clicking a control inside the Quick Settings popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickSettingsClickAction {
    StateChanged,
    OpenControlCenter,
    Screenshot,
}

/// Logical-coordinate hit-testing for toggles, sliders, and footer inside Quick Settings.
pub fn handle_quick_settings_click(
    state: &mut QuickSettingsState,
    lx: f64,
    ly: f64,
) -> Option<QuickSettingsClickAction> {
    let (lw, lh) = QUICK_SETTINGS_LOGICAL_SIZE;
    let pad = 10.0;
    let inner_x = pad + 14.0;
    let inner_y = pad + 14.0;
    let inner_w = lw as f64 - inner_x * 2.0;
    let gap = 10.0;
    let tile_w = (inner_w - gap * 2.0) / 3.0;
    let tile_h = 62.0;

    // 2×3 toggle grid.
    for i in 0..6usize {
        let col = (i % 3) as f64;
        let row = (i / 3) as f64;
        let tx = inner_x + col * (tile_w + gap);
        let ty = inner_y + row * (tile_h + gap);
        if lx >= tx && lx <= tx + tile_w && ly >= ty && ly <= ty + tile_h {
            return match i {
                0 => {
                    state.toggle_wifi();
                    Some(QuickSettingsClickAction::StateChanged)
                }
                1 => {
                    state.toggle_bluetooth();
                    Some(QuickSettingsClickAction::StateChanged)
                }
                2 => {
                    state.dnd_enabled = !state.dnd_enabled;
                    Some(QuickSettingsClickAction::StateChanged)
                }
                3 => {
                    state.night_light_enabled = !state.night_light_enabled;
                    Some(QuickSettingsClickAction::StateChanged)
                }
                4 => {
                    state.cycle_power_profile();
                    Some(QuickSettingsClickAction::StateChanged)
                }
                _ => {
                    state.launch_screenshot();
                    Some(QuickSettingsClickAction::Screenshot)
                }
            };
        }
    }

    // Sliders: Volume & Brightness.
    let sliders_y = inner_y + (tile_h + gap) * 2.0 + 18.0;
    let track_x = inner_x + 26.0;
    let track_w = inner_w - 64.0;
    for i in 0..2usize {
        let sy = sliders_y + (i as f64) * 52.0;
        if lx >= track_x && lx <= track_x + track_w && ly >= sy + 6.0 && ly <= sy + 32.0 {
            let pct = (((lx - track_x) / track_w) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            if i == 0 {
                state.set_volume(pct);
            } else {
                state.set_brightness(pct);
            }
            return Some(QuickSettingsClickAction::StateChanged);
        }
    }

    // Footer gear button ("Open Control Center").
    let footer_y = lh as f64 - pad - 42.0;
    if lx >= inner_x + inner_w - 40.0 && lx <= inner_x + inner_w && ly >= footer_y {
        return Some(QuickSettingsClickAction::OpenControlCenter);
    }

    None
}

/// Renders the Windows 11-style Quick Settings popover adapted to Aero or Metro tokens.
pub fn render_quick_settings_pixmap(
    state: &QuickSettingsState,
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    scale: f32,
) -> Result<Pixmap> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let is_metro = manifest.preset.eq_ignore_ascii_case("metro");
    let (lw, lh) = QUICK_SETTINGS_LOGICAL_SIZE;
    let pw = ((lw as f32) * scale).round().max(64.0) as u32;
    let ph = ((lh as f32) * scale).round().max(64.0) as u32;
    let w = pw as f32;
    let h = ph as f32;
    let pad = 10.0 * scale;
    let r = if is_metro { 0.0 } else { 12.0 * scale };
    let mut dst = Pixmap::new(pw, ph).expect("valid quick settings pixmap");

    if is_metro {
        fill_vertical_gradient_rect(
            &mut dst,
            0.0,
            0.0,
            w,
            h,
            0.0,
            Color::from_rgba8(24, 24, 24, 252),
            Color::from_rgba8(17, 17, 17, 252),
            Some((Color::from_rgba8(64, 64, 64, 255), (1.0 * scale).max(1.0))),
        );
    } else {
        draw_soft_shadow(&mut dst, pad, pad, w - pad * 2.0, h - pad * 2.0, r, pad, 76);
        draw_aero_frame(
            &mut dst,
            pad,
            pad,
            w - pad * 2.0,
            h - pad * 2.0,
            r,
            Color::from_rgba8(26, 62, 98, 224),
            Color::from_rgba8(12, 28, 48, 238),
            scale,
            66,
        );
        draw_frosted_grain(&mut dst, pad, pad, w - pad * 2.0, h - pad * 2.0, r, 0.018);
    }

    let inner_x = pad + 14.0 * scale;
    let inner_y = pad + 14.0 * scale;
    let inner_w = w - (pad + 14.0 * scale) * 2.0;

    let wifi_label = state.wifi_ssid.as_deref().unwrap_or("Wi-Fi");
    let bt_label = state.bluetooth_device.as_deref().unwrap_or("Bluetooth");
    let toggles = [
        (wifi_label, state.wifi_enabled, IconGlyph::Wifi),
        (bt_label, state.bluetooth_enabled, IconGlyph::Network),
        ("DND", state.dnd_enabled, IconGlyph::Power),
        (
            "Night Light",
            state.night_light_enabled,
            IconGlyph::Displays,
        ),
        (state.power_profile.label(), true, IconGlyph::AudioEq),
        ("Screenshot", false, IconGlyph::Pictures),
    ];

    let cols = 3.0_f32;
    let gap = 10.0 * scale;
    let tile_w = (inner_w - gap * (cols - 1.0)) / cols;
    let tile_h = 62.0 * scale;

    for (i, (label, active, glyph)) in toggles.iter().enumerate() {
        let col = (i % 3) as f32;
        let row = (i / 3) as f32;
        let tx = inner_x + col * (tile_w + gap);
        let ty = inner_y + row * (tile_h + gap);
        let tile_r = if is_metro { 0.0 } else { 8.0 * scale };
        if *active {
            if is_metro {
                fill_vertical_gradient_rect(
                    &mut dst,
                    tx,
                    ty,
                    tile_w,
                    tile_h,
                    0.0,
                    Color::from_rgba8(0, 120, 215, 255),
                    Color::from_rgba8(0, 120, 215, 255),
                    None,
                );
            } else {
                draw_aero_bevel_button(
                    &mut dst,
                    tx,
                    ty,
                    tile_w,
                    tile_h,
                    tile_r,
                    Color::from_rgba8(82, 186, 252, 240),
                    Color::from_rgba8(22, 122, 206, 240),
                    Color::from_rgba8(14, 72, 134, 220),
                    scale,
                );
            }
        } else {
            fill_vertical_gradient_rect(
                &mut dst,
                tx,
                ty,
                tile_w,
                tile_h,
                tile_r,
                Color::from_rgba8(255, 255, 255, if is_metro { 26 } else { 38 }),
                Color::from_rgba8(255, 255, 255, if is_metro { 26 } else { 22 }),
                Some((Color::from_rgba8(255, 255, 255, 72), (1.0 * scale).max(1.0))),
            );
        }
        let icon_sz = (18.0 * scale).round() as u32;
        draw_icon_glyph(
            &mut dst,
            *glyph,
            tx + (tile_w - icon_sz as f32) * 0.5,
            ty + 11.0 * scale,
            icon_sz,
        );
        let short: String = label.chars().take(11).collect();
        draw_text(
            &mut dst,
            text_engine,
            manifest,
            &short,
            tx + 10.0 * scale,
            ty + tile_h - 22.0 * scale,
            scale * 0.88,
            [244, 251, 255, 255],
        );
    }

    // Sliders: Volume & Brightness.
    let sliders_y = inner_y + (tile_h + gap) * 2.0 + 18.0 * scale;
    let sliders = [
        ("Volume", state.volume_percent, IconGlyph::Volume),
        ("Brightness", state.brightness_percent, IconGlyph::Displays),
    ];
    for (i, (label, pct, glyph)) in sliders.iter().enumerate() {
        let sy = sliders_y + (i as f32) * 52.0 * scale;
        draw_icon_glyph(
            &mut dst,
            *glyph,
            inner_x,
            sy + 4.0 * scale,
            (18.0 * scale).round() as u32,
        );
        draw_text(
            &mut dst,
            text_engine,
            manifest,
            label,
            inner_x + 26.0 * scale,
            sy - 4.0 * scale,
            scale * 0.85,
            [216, 236, 252, 235],
        );
        let track_x = inner_x + 26.0 * scale;
        let track_w = inner_w - 64.0 * scale;
        let track_y = sy + 18.0 * scale;
        let track_h = 6.0 * scale;
        let track_r = if is_metro { 0.0 } else { 3.0 * scale };
        fill_vertical_gradient_rect(
            &mut dst,
            track_x,
            track_y,
            track_w,
            track_h,
            track_r,
            Color::from_rgba8(255, 255, 255, 62),
            Color::from_rgba8(255, 255, 255, 42),
            None,
        );
        let fill_w = (track_w * (*pct as f32 / 100.0)).max(track_h);
        fill_vertical_gradient_rect(
            &mut dst,
            track_x,
            track_y,
            fill_w,
            track_h,
            track_r,
            Color::from_rgba8(82, 206, 255, 255),
            Color::from_rgba8(0, 120, 215, 255),
            None,
        );
        if let Some(thumb) = rounded_rect_path(
            track_x + fill_w - 7.0 * scale,
            track_y - 4.0 * scale,
            14.0 * scale,
            14.0 * scale,
            if is_metro { 0.0 } else { 7.0 * scale },
        ) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color(Color::from_rgba8(244, 251, 255, 255));
            dst.fill_path(&thumb, &p, FillRule::Winding, Transform::identity(), None);
            let mut bp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bp.set_color(Color::from_rgba8(0, 102, 184, 220));
            dst.stroke_path(
                &thumb,
                &bp,
                &Stroke {
                    width: (1.2 * scale).max(1.0),
                    ..Stroke::default()
                },
                Transform::identity(),
                None,
            );
        }
        draw_text(
            &mut dst,
            text_engine,
            manifest,
            &format!("{pct}%"),
            inner_x + inner_w - 30.0 * scale,
            sy + 12.0 * scale,
            scale * 0.85,
            [244, 251, 255, 255],
        );
    }

    // Footer: Battery status + Open Control Center button.
    let footer_y = h - pad - 42.0 * scale;
    let bat_text = match state.battery_percent {
        Some(pct) => format!("Battery {pct}%"),
        None => "AC Power".to_string(),
    };
    draw_text(
        &mut dst,
        text_engine,
        manifest,
        &bat_text,
        inner_x,
        footer_y + 10.0 * scale,
        scale * 0.9,
        [220, 238, 252, 240],
    );
    draw_icon_glyph(
        &mut dst,
        IconGlyph::Settings,
        inner_x + inner_w - 22.0 * scale,
        footer_y + 6.0 * scale,
        (20.0 * scale).round() as u32,
    );

    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_settings_renders_aero_and_metro_at_hidpi() {
        let state = QuickSettingsState::default();
        let aero = ThemeManifest::from_toml_str(include_str!("../../../themes/frutiger-aero.toml"))
            .expect("aero manifest");
        let metro = ThemeManifest::from_toml_str(include_str!("../../../themes/metro.toml"))
            .expect("metro manifest");
        let mut te_aero = TextEngine::from_manifest(&aero);
        let mut te_metro = TextEngine::from_manifest(&metro);
        let p_aero = render_quick_settings_pixmap(&state, &aero, &mut te_aero, 1.5)
            .expect("aero quick settings");
        let p_metro = render_quick_settings_pixmap(&state, &metro, &mut te_metro, 1.5)
            .expect("metro quick settings");
        assert!(p_aero.pixels().iter().any(|p| p.alpha() > 200));
        assert!(p_metro.pixels().iter().any(|p| p.alpha() > 200));
    }
}
