//! Windows 11-style Quick Settings popover (`shell-kicker`), laid out with `wayflex`.
//!
//! Accessible from the right-hand tray cluster across all 6 menu/dock styles.
//! Both rendering and pointer hit-testing (`HitTree`) are derived from a single
//! pure-Flexbox `wayflex` node tree, eliminating coordinate drift across HiDPI scales.

use std::process::Command;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use theme_engine::aero_kit::IconGlyph;
use theme_engine::wayflex_ui::{
    KNode, KNodeExt, compute_krystal_layout, kcol, kglyph, krow, kslider, kspacer, ktext,
    paint_krystal_layout,
};
use theme_engine::{TextEngine, ThemeManifest};
use tiny_skia::Pixmap;

/// Logical `(width, height)` of the Quick Settings popover.
pub const QUICK_SETTINGS_LOGICAL_SIZE: (u32, u32) = (368, 392);

/// Power profile options exposed in the Quick Settings 2×3 toggle wrap.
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

/// Action emitted when clicking a control inside the Quick Settings popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickSettingsClickAction {
    StateChanged,
    OpenControlCenter,
    Screenshot,
}

/// Builds the declarative 100% pure-Flexbox `wayflex` tree for Quick Settings.
///
/// Used as the single source of truth for both rendering and `HitTree` pointer routing.
pub fn build_quick_settings_tree(state: &QuickSettingsState) -> KNode {
    let wifi_label = state.wifi_ssid.as_deref().unwrap_or("Wi-Fi");
    let bt_label = state.bluetooth_device.as_deref().unwrap_or("Bluetooth");

    let toggles = [
        ("tile.wifi", wifi_label, state.wifi_enabled, IconGlyph::Wifi),
        (
            "tile.bluetooth",
            bt_label,
            state.bluetooth_enabled,
            IconGlyph::Network,
        ),
        ("tile.dnd", "DND", state.dnd_enabled, IconGlyph::Power),
        (
            "tile.night_light",
            "Night Light",
            state.night_light_enabled,
            IconGlyph::Displays,
        ),
        (
            "tile.power",
            state.power_profile.label(),
            true,
            IconGlyph::AudioEq,
        ),
        ("tile.screenshot", "Screenshot", false, IconGlyph::Pictures),
    ];

    let bat_text = match state.battery_percent {
        Some(pct) => format!("Battery {pct}%"),
        None => "AC Power".to_string(),
    };

    kcol()
        .ktw("w-full h-full p-[10px]")
        .child(
            kcol()
                .id("qs.frame")
                .ktw("w-full h-full glass-dark frosted-grain rounded-xl border border-white/25 shadow-lg p-[14px] gap-3 overflow-hidden")
                .children([
                    // 2x3 toggle tiles built with pure flex-row + flex-wrap (zero CSS Grid)
                    krow()
                        .ktw("w-full flex-wrap gap-[10px] content-start")
                        .children(toggles.into_iter().map(|(id, label, active, glyph)| {
                            let tile_cls = if active {
                                "w-[98px] h-[64px] p-2 gap-1 items-center justify-center rounded-lg bg-accent bevel border border-white/30 shadow-sm"
                            } else {
                                "w-[98px] h-[64px] p-2 gap-1 items-center justify-center rounded-lg bg-white/12 border border-white/20"
                            };
                            kcol()
                                .id(id)
                                .ktw(tile_cls)
                                .children([
                                    kglyph(glyph, 18.0),
                                    ktext(label)
                                        .ktw("w-full text-xs font-bold text-on-accent text-center truncate"),
                                ])
                        })),
                    // Volume & Brightness sliders card
                    kcol()
                        .ktw("w-full p-3 gap-3 rounded-lg bg-white/8 border border-white/16")
                        .children([
                            slider_row(
                                "slider.volume",
                                "Volume",
                                state.volume_percent,
                                IconGlyph::Volume,
                            ),
                            slider_row(
                                "slider.brightness",
                                "Brightness",
                                state.brightness_percent,
                                IconGlyph::Displays,
                            ),
                        ]),
                    kspacer(),
                    // Footer bar: Battery + Open Control Center
                    krow()
                        .ktw("w-full pt-2 items-center justify-between border-t border-white/18")
                        .children([
                            ktext(bat_text).ktw("text-xs font-bold text-on-accent opacity-90"),
                            krow()
                                .id("btn.settings")
                                .ktw("px-2 py-1 gap-1 items-center rounded-md bg-white/12 border border-white/20")
                                .children([
                                    kglyph(IconGlyph::Settings, 16.0),
                                    ktext("Settings").ktw("text-xs font-bold text-on-accent"),
                                ]),
                        ]),
                ]),
        )
}

fn slider_row(id: &str, label: &str, pct: u8, glyph: IconGlyph) -> KNode {
    kcol().ktw("w-full gap-1").children([
        krow().ktw("w-full items-center justify-between").children([
            krow().ktw("gap-2 items-center").children([
                kglyph(glyph, 15.0),
                ktext(label).ktw("text-xs font-bold text-on-accent opacity-90"),
            ]),
            ktext(format!("{pct}%")).ktw("text-xs font-mono text-on-accent"),
        ]),
        kslider(id, f32::from(pct) / 100.0, true).ktw("w-full h-[18px]"),
    ])
}

/// Logical-coordinate hit-testing for toggles, sliders, and footer inside Quick Settings,
/// powered directly by `wayflex::HitTree`.
pub fn handle_quick_settings_click(
    state: &mut QuickSettingsState,
    lx: f64,
    ly: f64,
) -> Option<QuickSettingsClickAction> {
    let (lw, lh) = QUICK_SETTINGS_LOGICAL_SIZE;
    let tree = build_quick_settings_tree(state);
    let layout = compute_krystal_layout(
        &tree,
        lw as f32,
        lh as f32,
        1.0,
        &ThemeManifest::builtin_preset("frutiger-aero"),
    );
    let hits = layout.hit_tree();
    let hit_id = hits.hit_test(lx as f32, ly as f32)?;

    match hit_id {
        "tile.wifi" => {
            state.toggle_wifi();
            Some(QuickSettingsClickAction::StateChanged)
        }
        "tile.bluetooth" => {
            state.toggle_bluetooth();
            Some(QuickSettingsClickAction::StateChanged)
        }
        "tile.dnd" => {
            state.dnd_enabled = !state.dnd_enabled;
            Some(QuickSettingsClickAction::StateChanged)
        }
        "tile.night_light" => {
            state.night_light_enabled = !state.night_light_enabled;
            Some(QuickSettingsClickAction::StateChanged)
        }
        "tile.power" => {
            state.cycle_power_profile();
            Some(QuickSettingsClickAction::StateChanged)
        }
        "tile.screenshot" => {
            state.launch_screenshot();
            Some(QuickSettingsClickAction::Screenshot)
        }
        "slider.volume" => {
            let rect = hits.rect_of("slider.volume")?;
            let pct = (((lx as f32 - rect.x) / rect.width.max(1.0)) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            state.set_volume(pct);
            Some(QuickSettingsClickAction::StateChanged)
        }
        "slider.brightness" => {
            let rect = hits.rect_of("slider.brightness")?;
            let pct = (((lx as f32 - rect.x) / rect.width.max(1.0)) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8;
            state.set_brightness(pct);
            Some(QuickSettingsClickAction::StateChanged)
        }
        "btn.settings" => Some(QuickSettingsClickAction::OpenControlCenter),
        _ => None,
    }
}

/// Renders the Windows 11-style Quick Settings popover via `wayflex` + Krystal's active theme.
pub fn render_quick_settings_pixmap(
    state: &QuickSettingsState,
    manifest: &ThemeManifest,
    _text_engine: &mut TextEngine,
    scale: f32,
) -> Result<Pixmap> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let (lw, lh) = QUICK_SETTINGS_LOGICAL_SIZE;
    let tree = build_quick_settings_tree(state);
    let layout = compute_krystal_layout(&tree, lw as f32, lh as f32, scale, manifest);
    paint_krystal_layout(&layout, manifest)
        .ok_or_else(|| anyhow::anyhow!("failed to allocate Quick Settings pixmap"))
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

    #[test]
    fn quick_settings_wayflex_hit_tree_routes_clicks_accurately() {
        let mut state = QuickSettingsState::default();
        let tree = build_quick_settings_tree(&state);
        let (lw, lh) = QUICK_SETTINGS_LOGICAL_SIZE;
        let layout = compute_krystal_layout(
            &tree,
            lw as f32,
            lh as f32,
            1.0,
            &ThemeManifest::builtin_preset("frutiger-aero"),
        );
        let hits = layout.hit_tree();

        // Toggle DND via its exact laid-out center
        let dnd = hits.rect_of("tile.dnd").expect("tile.dnd hitbox");
        let action = handle_quick_settings_click(
            &mut state,
            (dnd.x + dnd.width * 0.5) as f64,
            (dnd.y + dnd.height * 0.5) as f64,
        );
        assert_eq!(action, Some(QuickSettingsClickAction::StateChanged));
        assert!(state.dnd_enabled);

        // Open Control Center button
        let btn = hits.rect_of("btn.settings").expect("btn.settings hitbox");
        let open = handle_quick_settings_click(
            &mut state,
            (btn.x + btn.width * 0.5) as f64,
            (btn.y + btn.height * 0.5) as f64,
        );
        assert_eq!(open, Some(QuickSettingsClickAction::OpenControlCenter));
    }
}
