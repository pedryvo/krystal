//! HyprMonFG-inspired Multi-Monitor Arrangement & Configurator (`krystal-displays`).
//!
//! Provides [`DisplayConfigManager`] for modeling connected displays, magnetic
//! edge snapping on a 2D logical canvas, fractional HiDPI scaling, rotation,
//! VRR, primary/mirror toggles, `~/.config/krystal/monitors.toml` persistence,
//! conversion to [`crate::backend_drm::OutputConfig`], and live IPC dispatch
//! (`compositor.output.configure`).
//!
//! Also provides [`DisplayManagerWindow`], a [`theme_engine::WindowApp`] UI
//! styled strictly via [`theme_engine::ThemeManifest`],
//! [`theme_engine::VectorThemeRenderer`], and [`theme_engine::TextEngine`].

use std::{
    fs,
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use krystal_protocol::ipc::{IpcRequest, IpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use smithay::utils::{Point, Size};
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, SemanticWidget, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind, vector::parse_hex_color,
};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

use crate::{
    backend_drm::{OutputConfig, OutputPlacement},
    ipc::IpcServer,
    virtual_desktops::{
        DEFAULT_VIRTUAL_DESKTOPS, DesktopSwitchAnimation, VirtualDesktopManager,
        render_transition_preview,
    },
};

/// Supported fractional HiDPI scale presets.
pub const SUPPORTED_SCALES: [f64; 5] = [1.0, 1.25, 1.5, 1.75, 2.0];

/// Default magnetic edge-snapping threshold in logical pixels.
pub const DEFAULT_SNAP_THRESHOLD: i32 = 28;

const KEYSYM_TAB: u32 = 0xff09;
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_KP_ENTER: u32 = 0xff8d;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_LEFT: u32 = 0xff51;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_RIGHT: u32 = 0xff53;
const KEYSYM_DOWN: u32 = 0xff54;

/// Physical display mode (pixel dimensions and refresh rate in millihertz).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayMode {
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
}

impl DisplayMode {
    /// Creates a new [`DisplayMode`].
    #[must_use]
    pub const fn new(width: i32, height: i32, refresh_mhz: i32) -> Self {
        Self {
            width,
            height,
            refresh_mhz,
        }
    }

    /// Formats the mode for UI display (e.g., `"2560x1440 @ 144.0 Hz"`).
    #[must_use]
    pub fn label(&self) -> String {
        let hz = f64::from(self.refresh_mhz) / 1000.0;
        format!("{}x{} @ {:.1} Hz", self.width, self.height, hz)
    }
}

/// Output rotation/transform state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorTransform {
    #[default]
    Normal,
    Rotate90,
    Rotate180,
    Rotate270,
}

impl MonitorTransform {
    /// Returns `true` when width and height are swapped in logical space.
    #[must_use]
    pub const fn swaps_dimensions(self) -> bool {
        matches!(self, Self::Rotate90 | Self::Rotate270)
    }

    /// Returns a human-readable label for the transform.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal (0°)",
            Self::Rotate90 => "Rotate 90°",
            Self::Rotate180 => "Rotate 180°",
            Self::Rotate270 => "Rotate 270°",
        }
    }

    /// Returns the IPC string representation.
    #[must_use]
    pub const fn as_ipc_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Rotate90 => "rotate_90",
            Self::Rotate180 => "rotate_180",
            Self::Rotate270 => "rotate_270",
        }
    }

    /// Cycles to the next 90-degree orientation.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::Rotate90,
            Self::Rotate90 => Self::Rotate180,
            Self::Rotate180 => Self::Rotate270,
            Self::Rotate270 => Self::Normal,
        }
    }
}

/// Declarative specification of a connected physical display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorSpec {
    pub name: String,
    pub description: String,
    pub available_modes: Vec<DisplayMode>,
    pub current_mode: DisplayMode,
    pub logical_x: i32,
    pub logical_y: i32,
    pub scale_factor: f64,
    #[serde(default)]
    pub transform: MonitorTransform,
    #[serde(default)]
    pub vrr_enabled: bool,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub mirror_of: Option<String>,
}

impl MonitorSpec {
    /// Returns the logical `(width, height)` after applying `scale_factor` and `transform`.
    #[must_use]
    pub fn logical_size(&self) -> (i32, i32) {
        let scale = if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        };
        let (raw_w, raw_h) = if self.transform.swaps_dimensions() {
            (self.current_mode.height, self.current_mode.width)
        } else {
            (self.current_mode.width, self.current_mode.height)
        };
        let w = (f64::from(raw_w) / scale).round().max(1.0) as i32;
        let h = (f64::from(raw_h) / scale).round().max(1.0) as i32;
        (w, h)
    }

    /// Returns `(x, y, width, height)` in global logical space.
    #[must_use]
    pub fn logical_rect(&self) -> (i32, i32, i32, i32) {
        let (w, h) = self.logical_size();
        (self.logical_x, self.logical_y, w, h)
    }

    /// Converts this [`MonitorSpec`] into a [`crate::backend_drm::OutputConfig`].
    #[must_use]
    pub fn to_output_config(&self) -> OutputConfig {
        let (phys_w, phys_h) = if self.transform.swaps_dimensions() {
            (self.current_mode.height, self.current_mode.width)
        } else {
            (self.current_mode.width, self.current_mode.height)
        };
        OutputConfig {
            name: self.name.clone(),
            physical_size: Size::from((phys_w.max(1), phys_h.max(1))),
            refresh_mhz: self.current_mode.refresh_mhz,
            scale_factor: if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
                self.scale_factor
            } else {
                1.0
            },
            placement: OutputPlacement::Explicit(Point::from((self.logical_x, self.logical_y))),
            vrr_enabled: self.vrr_enabled,
        }
    }
}

/// On-disk TOML representation for `~/.config/krystal/monitors.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorsConfigFile {
    #[serde(default = "default_config_version")]
    pub version: u32,
    #[serde(default = "default_virtual_desktop_count")]
    pub virtual_desktop_count: u32,
    #[serde(default = "default_active_desktop")]
    pub active_desktop: u32,
    #[serde(default)]
    pub switch_animation: DesktopSwitchAnimation,
    pub monitors: Vec<MonitorSpec>,
}

const fn default_config_version() -> u32 {
    1
}

const fn default_virtual_desktop_count() -> u32 {
    DEFAULT_VIRTUAL_DESKTOPS
}

const fn default_active_desktop() -> u32 {
    1
}

/// HyprMonFG-inspired multi-monitor arrangement & configuration manager.
#[derive(Debug, Clone)]
pub struct DisplayConfigManager {
    monitors: Vec<MonitorSpec>,
    saved_snapshot: Vec<MonitorSpec>,
    selected_index: usize,
    snap_threshold: i32,
    virtual_desktops: VirtualDesktopManager,
}

impl DisplayConfigManager {
    /// Creates a new [`DisplayConfigManager`] from a list of connected displays.
    #[must_use]
    pub fn new(mut monitors: Vec<MonitorSpec>) -> Self {
        if !monitors.is_empty() && !monitors.iter().any(|m| m.primary) {
            monitors[0].primary = true;
        }
        let saved_snapshot = monitors.clone();
        Self {
            monitors,
            saved_snapshot,
            selected_index: 0,
            snap_threshold: DEFAULT_SNAP_THRESHOLD,
            virtual_desktops: VirtualDesktopManager::default(),
        }
    }

    /// Creates a realistic dual-monitor setup (`eDP-1` 1080p + `DP-1` 1440p @ 144Hz).
    #[must_use]
    pub fn demo_dual_setup() -> Self {
        let edp = MonitorSpec {
            name: "eDP-1".to_string(),
            description: "Built-in Laptop Panel (1920x1080)".to_string(),
            available_modes: vec![
                DisplayMode::new(1920, 1080, 60_000),
                DisplayMode::new(1920, 1080, 120_000),
                DisplayMode::new(1600, 900, 60_000),
            ],
            current_mode: DisplayMode::new(1920, 1080, 60_000),
            logical_x: 0,
            logical_y: 0,
            scale_factor: 1.0,
            transform: MonitorTransform::Normal,
            vrr_enabled: false,
            primary: true,
            mirror_of: None,
        };
        let dp1 = MonitorSpec {
            name: "DP-1".to_string(),
            description: "External 27\" QHD Display".to_string(),
            available_modes: vec![
                DisplayMode::new(2560, 1440, 144_000),
                DisplayMode::new(2560, 1440, 60_000),
                DisplayMode::new(1920, 1080, 120_000),
            ],
            current_mode: DisplayMode::new(2560, 1440, 144_000),
            logical_x: 1920,
            logical_y: 0,
            scale_factor: 1.25,
            transform: MonitorTransform::Normal,
            vrr_enabled: true,
            primary: false,
            mirror_of: None,
        };
        Self::new(vec![edp, dp1])
    }

    /// Creates a triple-monitor setup (`eDP-1`, `DP-1`, `HDMI-A-1`) for arrangement testing.
    #[must_use]
    pub fn demo_triple_setup() -> Self {
        let mut mgr = Self::demo_dual_setup();
        let hdmi = MonitorSpec {
            name: "HDMI-A-1".to_string(),
            description: "Side Vertical Monitor".to_string(),
            available_modes: vec![
                DisplayMode::new(1920, 1080, 60_000),
                DisplayMode::new(1920, 1080, 75_000),
            ],
            current_mode: DisplayMode::new(1920, 1080, 60_000),
            logical_x: 3968,
            logical_y: 0,
            scale_factor: 1.0,
            transform: MonitorTransform::Rotate90,
            vrr_enabled: false,
            primary: false,
            mirror_of: None,
        };
        mgr.monitors.push(hdmi);
        mgr.saved_snapshot = mgr.monitors.clone();
        mgr
    }

    /// Returns all configured monitors.
    #[must_use]
    pub fn monitors(&self) -> &[MonitorSpec] {
        &self.monitors
    }

    /// Returns the currently selected monitor index.
    #[must_use]
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns a reference to the currently selected monitor.
    #[must_use]
    pub fn selected_monitor(&self) -> Option<&MonitorSpec> {
        self.monitors.get(self.selected_index)
    }

    /// Selects a monitor by index. Returns `true` if the selection changed.
    pub fn select_monitor(&mut self, index: usize) -> bool {
        if index < self.monitors.len() && self.selected_index != index {
            self.selected_index = index;
            true
        } else {
            false
        }
    }

    /// Sets the magnetic edge-snapping threshold in logical pixels.
    pub fn set_snap_threshold(&mut self, threshold: i32) {
        self.snap_threshold = threshold.max(0);
    }

    /// Returns `true` if current state differs from the last saved/applied snapshot.
    #[must_use]
    pub fn has_unsaved_changes(&self) -> bool {
        self.monitors != self.saved_snapshot
    }

    /// Marks monitor `index` as the primary display.
    pub fn set_primary(&mut self, index: usize) -> bool {
        if index >= self.monitors.len() {
            return false;
        }
        for (i, mon) in self.monitors.iter_mut().enumerate() {
            mon.primary = i == index;
            if i == index {
                mon.mirror_of = None;
            }
        }
        true
    }

    /// Toggles mirror mode for monitor `index` against the primary (or first other) monitor.
    pub fn toggle_mirror(&mut self, index: usize) -> bool {
        if index >= self.monitors.len() || self.monitors.len() < 2 {
            return false;
        }
        if self.monitors[index].mirror_of.is_some() {
            self.monitors[index].mirror_of = None;
            let anchor_x = self
                .monitors
                .iter()
                .enumerate()
                .filter(|(i, m)| *i != index && m.mirror_of.is_none())
                .map(|(_, m)| m.logical_x + m.logical_size().0)
                .max()
                .unwrap_or(0);
            self.move_monitor_with_snap(index, anchor_x, 0);
            return true;
        }

        let target_idx = self
            .monitors
            .iter()
            .enumerate()
            .find(|(i, m)| *i != index && m.primary)
            .or_else(|| {
                self.monitors
                    .iter()
                    .enumerate()
                    .find(|(i, m)| *i != index && m.mirror_of.is_none())
            })
            .map(|(i, _)| i);

        if let Some(t_idx) = target_idx {
            let target_name = self.monitors[t_idx].name.clone();
            let target_x = self.monitors[t_idx].logical_x;
            let target_y = self.monitors[t_idx].logical_y;
            self.monitors[index].primary = false;
            self.monitors[index].mirror_of = Some(target_name);
            self.monitors[index].logical_x = target_x;
            self.monitors[index].logical_y = target_y;
            true
        } else {
            false
        }
    }

    /// Selects mode `mode_idx` on monitor `index`.
    pub fn set_mode(&mut self, index: usize, mode_idx: usize) -> bool {
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        let Some(&mode) = mon.available_modes.get(mode_idx) else {
            return false;
        };
        mon.current_mode = mode;
        true
    }

    /// Cycles to the next available mode on monitor `index`.
    pub fn cycle_mode(&mut self, index: usize) -> bool {
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        if mon.available_modes.is_empty() {
            return false;
        }
        let cur_pos = mon
            .available_modes
            .iter()
            .position(|m| *m == mon.current_mode)
            .unwrap_or(0);
        let next_pos = (cur_pos + 1) % mon.available_modes.len();
        mon.current_mode = mon.available_modes[next_pos];
        true
    }

    /// Updates the fractional HiDPI scale factor of monitor `index`.
    pub fn set_scale(&mut self, index: usize, scale: f64) -> bool {
        if !scale.is_finite() || scale <= 0.0 {
            return false;
        }
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        mon.scale_factor = scale;
        true
    }

    /// Updates the rotation/transform of monitor `index`.
    pub fn set_transform(&mut self, index: usize, transform: MonitorTransform) -> bool {
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        mon.transform = transform;
        true
    }

    /// Cycles the rotation/transform of monitor `index` by 90 degrees.
    pub fn cycle_transform(&mut self, index: usize) -> bool {
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        mon.transform = mon.transform.next();
        true
    }

    /// Toggles VRR (Variable Refresh Rate) on monitor `index`.
    pub fn toggle_vrr(&mut self, index: usize) -> bool {
        let Some(mon) = self.monitors.get_mut(index) else {
            return false;
        };
        mon.vrr_enabled = !mon.vrr_enabled;
        true
    }

    /// Restores the last saved/applied monitor snapshot.
    pub fn reset(&mut self) {
        self.monitors = self.saved_snapshot.clone();
        if self.selected_index >= self.monitors.len() {
            self.selected_index = 0;
        }
    }

    /// Marks the current monitor configuration as the saved baseline.
    pub fn mark_saved(&mut self) {
        self.saved_snapshot = self.monitors.clone();
    }

    /// Moves monitor `index` to `(target_x, target_y)` with magnetic edge snapping
    /// (left, right, above, below adjacent monitors) and overlap prevention.
    pub fn move_monitor_with_snap(&mut self, index: usize, target_x: i32, target_y: i32) {
        let Some(moved) = self.monitors.get(index) else {
            return;
        };
        if moved.mirror_of.is_some() {
            return;
        }
        let (w, h) = moved.logical_size();
        let moved_name = moved.name.clone();
        let thresh = self.snap_threshold;

        let others: Vec<(i32, i32, i32, i32)> = self
            .monitors
            .iter()
            .enumerate()
            .filter(|(i, m)| *i != index && m.mirror_of.is_none())
            .map(|(_, m)| m.logical_rect())
            .collect();

        let mut x = target_x;
        let mut y = target_y;

        if !others.is_empty() {
            let mut best_dx: Option<(i32, i32)> = None; // (abs_dist, snapped_x)
            let mut best_dy: Option<(i32, i32)> = None; // (abs_dist, snapped_y)

            for &(ox, oy, ow, oh) in &others {
                let y_near = y + h + thresh >= oy && y - thresh <= oy + oh;
                let x_near = x + w + thresh >= ox && x - thresh <= ox + ow;

                if y_near {
                    // Snap right edge of moved to left edge of other (placed left)
                    let dist_left = ((x + w) - ox).abs();
                    if dist_left <= thresh && best_dx.is_none_or(|(best, _)| dist_left < best) {
                        best_dx = Some((dist_left, ox - w));
                    }
                    // Snap left edge of moved to right edge of other (placed right)
                    let dist_right = (x - (ox + ow)).abs();
                    if dist_right <= thresh && best_dx.is_none_or(|(best, _)| dist_right < best) {
                        best_dx = Some((dist_right, ox + ow));
                    }

                    // Align top or bottom edges when horizontally adjacent
                    let dist_top = (y - oy).abs();
                    if dist_top <= thresh && best_dy.is_none_or(|(best, _)| dist_top < best) {
                        best_dy = Some((dist_top, oy));
                    }
                    let dist_bot = ((y + h) - (oy + oh)).abs();
                    if dist_bot <= thresh && best_dy.is_none_or(|(best, _)| dist_bot < best) {
                        best_dy = Some((dist_bot, oy + oh - h));
                    }
                }

                if x_near {
                    // Snap bottom edge of moved to top edge of other (placed above)
                    let dist_above = ((y + h) - oy).abs();
                    if dist_above <= thresh && best_dy.is_none_or(|(best, _)| dist_above < best) {
                        best_dy = Some((dist_above, oy - h));
                    }
                    // Snap top edge of moved to bottom edge of other (placed below)
                    let dist_below = (y - (oy + oh)).abs();
                    if dist_below <= thresh && best_dy.is_none_or(|(best, _)| dist_below < best) {
                        best_dy = Some((dist_below, oy + oh));
                    }

                    // Align left or right edges when vertically adjacent
                    let dist_l_align = (x - ox).abs();
                    if dist_l_align <= thresh && best_dx.is_none_or(|(best, _)| dist_l_align < best)
                    {
                        best_dx = Some((dist_l_align, ox));
                    }
                    let dist_r_align = ((x + w) - (ox + ow)).abs();
                    if dist_r_align <= thresh && best_dx.is_none_or(|(best, _)| dist_r_align < best)
                    {
                        best_dx = Some((dist_r_align, ox + ow - w));
                    }
                }
            }

            if let Some((_, snapped_x)) = best_dx {
                x = snapped_x;
            }
            if let Some((_, snapped_y)) = best_dy {
                y = snapped_y;
            }

            // Resolve any remaining overlap by pushing flush to the nearest non-overlapping edge.
            for _ in 0..others.len() {
                let mut adjusted = false;
                for &(ox, oy, ow, oh) in &others {
                    if rects_overlap((x, y, w, h), (ox, oy, ow, oh)) {
                        let push_left = (x + w) - ox;
                        let push_right = (ox + ow) - x;
                        let push_up = (y + h) - oy;
                        let push_down = (oy + oh) - y;

                        let min_push = push_left.min(push_right).min(push_up).min(push_down);
                        if min_push == push_left {
                            x = ox - w;
                        } else if min_push == push_right {
                            x = ox + ow;
                        } else if min_push == push_up {
                            y = oy - h;
                        } else {
                            y = oy + oh;
                        }
                        adjusted = true;
                    }
                }
                if !adjusted {
                    break;
                }
            }
        }

        self.monitors[index].logical_x = x;
        self.monitors[index].logical_y = y;

        // Sync any monitors mirroring this one.
        for mon in &mut self.monitors {
            if mon.mirror_of.as_deref() == Some(moved_name.as_str()) {
                mon.logical_x = x;
                mon.logical_y = y;
            }
        }
    }

    /// Resolves the default persistence path (`~/.config/krystal/monitors.toml`).
    #[must_use]
    pub fn default_config_path() -> PathBuf {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
            && !xdg.trim().is_empty()
        {
            return PathBuf::from(xdg).join("krystal").join("monitors.toml");
        }
        if let Ok(home) = std::env::var("HOME")
            && !home.trim().is_empty()
        {
            return PathBuf::from(home)
                .join(".config")
                .join("krystal")
                .join("monitors.toml");
        }
        PathBuf::from("/tmp/krystal/monitors.toml")
    }

    /// Returns a reference to the [`VirtualDesktopManager`].
    #[must_use]
    pub const fn virtual_desktops(&self) -> &VirtualDesktopManager {
        &self.virtual_desktops
    }

    /// Returns a mutable reference to the [`VirtualDesktopManager`].
    pub fn virtual_desktops_mut(&mut self) -> &mut VirtualDesktopManager {
        &mut self.virtual_desktops
    }

    /// Returns the configured [`DesktopSwitchAnimation`].
    #[must_use]
    pub const fn switch_animation(&self) -> DesktopSwitchAnimation {
        self.virtual_desktops.switch_animation()
    }

    /// Sets the [`DesktopSwitchAnimation`].
    pub fn set_switch_animation(&mut self, animation: DesktopSwitchAnimation) {
        self.virtual_desktops.set_switch_animation(animation);
    }

    /// Cycles to the next [`DesktopSwitchAnimation`] and returns it.
    pub fn cycle_switch_animation(&mut self) -> DesktopSwitchAnimation {
        let next = self.virtual_desktops.switch_animation().next();
        self.virtual_desktops.set_switch_animation(next);
        next
    }

    /// Sets the number of virtual desktops (`1..=8`).
    pub fn set_virtual_desktop_count(&mut self, count: u32) {
        self.virtual_desktops.set_desktop_count(count);
    }

    /// Switches to `desktop` (`1..=desktop_count`) and returns `(previous, current)`.
    pub fn switch_virtual_desktop(&mut self, desktop: u32) -> (u32, u32) {
        self.virtual_desktops.switch_to(desktop, None)
    }

    /// Serializes the current monitor configuration to TOML and writes it to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create config directory {}", parent.display()))?;
        }
        let file = MonitorsConfigFile {
            version: default_config_version(),
            virtual_desktop_count: self.virtual_desktops.desktop_count(),
            active_desktop: self.virtual_desktops.active_desktop(),
            switch_animation: self.virtual_desktops.switch_animation(),
            monitors: self.monitors.clone(),
        };
        let encoded = toml::to_string_pretty(&file).context("serialize monitors.toml")?;
        fs::write(path, encoded)
            .with_context(|| format!("write monitor config {}", path.display()))?;
        Ok(())
    }

    /// Loads a [`DisplayConfigManager`] from a TOML file at `path`.
    pub fn load_from_path(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("read monitor config {}", path.display()))?;
        let parsed: MonitorsConfigFile =
            toml::from_str(&raw).with_context(|| format!("parse {}", path.display()))?;
        let mut mgr = Self::new(parsed.monitors);
        mgr.virtual_desktops
            .set_desktop_count(parsed.virtual_desktop_count);
        mgr.virtual_desktops
            .set_switch_animation(parsed.switch_animation);
        mgr.virtual_desktops
            .switch_to(parsed.active_desktop, Some(0.0));
        Ok(mgr)
    }

    /// Converts all active (non-mirrored) monitors into [`OutputConfig`] items.
    #[must_use]
    pub fn to_output_configs(&self) -> Vec<OutputConfig> {
        self.monitors
            .iter()
            .map(MonitorSpec::to_output_config)
            .collect()
    }

    /// Builds `compositor.output.configure` JSON-RPC 2.0 requests for all monitors.
    #[must_use]
    pub fn to_ipc_requests(&self) -> Vec<IpcRequest> {
        self.monitors
            .iter()
            .enumerate()
            .map(|(idx, mon)| {
                IpcRequest::new(
                    (idx + 1) as i64,
                    "compositor.output.configure",
                    json!({
                        "name": mon.name,
                        "width": mon.current_mode.width,
                        "height": mon.current_mode.height,
                        "refresh_mhz": mon.current_mode.refresh_mhz,
                        "logical_x": mon.logical_x,
                        "logical_y": mon.logical_y,
                        "scale_factor": mon.scale_factor,
                        "transform": mon.transform.as_ipc_str(),
                        "vrr_enabled": mon.vrr_enabled,
                        "primary": mon.primary,
                        "mirror_of": mon.mirror_of,
                    }),
                )
            })
            .collect()
    }

    /// Saves `monitors.toml` and dispatches `compositor.output.configure` requests
    /// to the compositor Unix socket if it is reachable.
    ///
    /// Returns the number of monitors dispatched over IPC (0 if compositor socket is offline).
    pub fn apply_and_save(
        &mut self,
        socket_path: Option<&Path>,
        config_path: Option<&Path>,
    ) -> Result<usize> {
        let cfg_path = config_path
            .map(Path::to_path_buf)
            .unwrap_or_else(Self::default_config_path);
        self.save_to_path(&cfg_path)?;
        self.mark_saved();

        let sock_path = socket_path
            .map(Path::to_path_buf)
            .unwrap_or_else(IpcServer::default_socket_path);

        if !sock_path.exists() {
            return Ok(0);
        }

        let stream = UnixStream::connect(&sock_path)
            .with_context(|| format!("connect to compositor IPC {}", sock_path.display()))?;
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut writer = stream;
        let mut dispatched = 0_usize;

        for req in self.to_ipc_requests() {
            let line = serde_json::to_string(&req)?;
            writer.write_all(line.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;

            let mut resp_line = String::new();
            if reader.read_line(&mut resp_line)? > 0 {
                let resp: IpcResponse = serde_json::from_str(resp_line.trim())?;
                if let Some(err) = resp.error {
                    anyhow::bail!(
                        "compositor.output.configure failed ({}): {}",
                        err.code,
                        err.message
                    );
                }
                dispatched += 1;
            }
        }

        Ok(dispatched)
    }
}

const fn rects_overlap(a: (i32, i32, i32, i32), b: (i32, i32, i32, i32)) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitAction {
    SelectMonitor(usize),
    CycleMode,
    SetScale(usize),
    CycleTransform,
    ToggleVrr,
    SetPrimary,
    ToggleMirror,
    SelectDesktop(u32),
    CycleDesktopAnimation,
    PreviewDesktopAnimation,
    Reset,
    Apply,
}

#[derive(Debug, Clone, Copy)]
struct HitRegion {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    action: HitAction,
}

impl HitRegion {
    fn contains(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Debug, Clone, Copy)]
struct CanvasTransform {
    min_lx: f32,
    min_ly: f32,
    scale: f32,
    offset_x: f32,
    offset_y: f32,
}

/// Interactive Wayland/headless [`WindowApp`] for HyprMonFG-inspired display arrangement.
pub struct DisplayManagerWindow {
    manager: DisplayConfigManager,
    manifest: ThemeManifest,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    ipc_socket: Option<PathBuf>,
    config_path: Option<PathBuf>,
    status_message: String,
    dragging_index: Option<usize>,
    drag_start_pointer: (f64, f64),
    drag_start_logical: (i32, i32),
    hovered_action: Option<HitAction>,
    hit_regions: Vec<HitRegion>,
    canvas_monitor_rects: Vec<(usize, f32, f32, f32, f32)>,
    canvas_transform: Option<CanvasTransform>,
    preview_progress: f32,
}

impl DisplayManagerWindow {
    /// Creates a new [`DisplayManagerWindow`] styled by `manifest`.
    #[must_use]
    pub fn new(manager: DisplayConfigManager, manifest: ThemeManifest) -> Self {
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manager,
            manifest,
            text_engine,
            logical_width: 960,
            logical_height: 760,
            scale_factor: 1.0,
            ipc_socket: None,
            config_path: None,
            status_message: "Drag monitors to arrange; edges snap magnetically.".to_string(),
            dragging_index: None,
            drag_start_pointer: (0.0, 0.0),
            drag_start_logical: (0, 0),
            hovered_action: None,
            hit_regions: Vec::new(),
            canvas_monitor_rects: Vec::new(),
            canvas_transform: None,
            preview_progress: 0.5,
        }
    }

    /// Sets custom IPC socket and `monitors.toml` paths.
    pub fn set_paths(&mut self, ipc_socket: Option<PathBuf>, config_path: Option<PathBuf>) {
        self.ipc_socket = ipc_socket;
        self.config_path = config_path;
    }

    /// Returns a reference to the underlying [`DisplayConfigManager`].
    #[must_use]
    pub fn manager(&self) -> &DisplayConfigManager {
        &self.manager
    }

    /// Returns a mutable reference to the underlying [`DisplayConfigManager`].
    pub fn manager_mut(&mut self) -> &mut DisplayConfigManager {
        &mut self.manager
    }

    fn apply_changes(&mut self) {
        match self
            .manager
            .apply_and_save(self.ipc_socket.as_deref(), self.config_path.as_deref())
        {
            Ok(0) => {
                self.status_message =
                    "Saved monitors.toml (compositor IPC socket offline).".to_string();
            }
            Ok(count) => {
                self.status_message =
                    format!("Applied & saved {count} output(s) via compositor IPC.");
            }
            Err(err) => {
                self.status_message = format!("Apply error: {err}");
            }
        }
    }

    fn compute_canvas_transform(&self, cx: f32, cy: f32, cw: f32, ch: f32) -> CanvasTransform {
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;

        for mon in self.manager.monitors() {
            let (mx, my, mw, mh) = mon.logical_rect();
            min_x = min_x.min(mx);
            min_y = min_y.min(my);
            max_x = max_x.max(mx + mw);
            max_y = max_y.max(my + mh);
        }

        if min_x == i32::MAX {
            min_x = 0;
            min_y = 0;
            max_x = 1920;
            max_y = 1080;
        }

        let span_w = ((max_x - min_x).max(1920)) as f32;
        let span_h = ((max_y - min_y).max(1080)) as f32;
        let pad = self.manifest.metrics.padding * 4.0;
        let avail_w = (cw - pad * 2.0).max(100.0);
        let avail_h = (ch - pad * 2.0).max(100.0);
        let scale = (avail_w / span_w).min(avail_h / span_h) * 0.85;

        let drawn_w = (max_x - min_x) as f32 * scale;
        let drawn_h = (max_y - min_y) as f32 * scale;
        let offset_x = cx + (cw - drawn_w) * 0.5;
        let offset_y = cy + (ch - drawn_h) * 0.5;

        CanvasTransform {
            min_lx: min_x as f32,
            min_ly: min_y as f32,
            scale,
            offset_x,
            offset_y,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_button(
        &mut self,
        canvas: &mut Pixmap,
        renderer: &VectorThemeRenderer,
        ctx: &RenderContext,
        region: HitRegion,
        label: &str,
        active: bool,
        text_color: [u8; 4],
    ) -> Result<(), ThemeError> {
        let s = ctx.scale_factor;
        let phys_rect = RenderRect {
            x: (region.x * s).round() as i32,
            y: (region.y * s).round() as i32,
            width: ((region.w * s).round() as u32).max(1),
            height: ((region.h * s).round() as u32).max(1),
        };
        let hovered = self.hovered_action == Some(region.action);
        let btn_px = if active {
            renderer.render_surface_to_pixmap(
                ctx,
                SemanticSurface::Titlebar { active: true },
                phys_rect,
            )?
        } else {
            renderer.render_widget_to_pixmap(
                ctx,
                SemanticWidget::Button {
                    label: String::new(),
                    hovered,
                    pressed: false,
                    focused: false,
                },
                phys_rect,
            )?
        };
        canvas.draw_pixmap(
            phys_rect.x,
            phys_rect.y,
            btn_px.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.92);
        let raster = self
            .text_engine
            .rasterize_text_with_style(label, &style, s, text_color);
        let tx = phys_rect.x + ((phys_rect.width as i32 - raster.width as i32) / 2).max(0);
        let ty = phys_rect.y + ((phys_rect.height as i32 - raster.height as i32) / 2).max(0);
        blit_rgba_clipped(canvas, &raster.pixels, raster.width, raster.height, tx, ty);
        self.hit_regions.push(region);
        Ok(())
    }
}

impl WindowApp for DisplayManagerWindow {
    fn title(&self) -> &str {
        "Krystal Display Arrangement (HyprMonFG)"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let s = ctx.scale_factor;
        let renderer = VectorThemeRenderer::new(self.manifest.clone());

        let win_rect = RenderRect {
            x: 0,
            y: 0,
            width: ctx.physical_width.max(1),
            height: ctx.physical_height.max(1),
        };
        let mut canvas = renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::WindowFrame { active: true },
            win_rect,
        )?;

        let text_rgba = hex_to_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = hex_to_rgba_bytes(&self.manifest.colors.text_muted)?;
        let on_accent_rgba = hex_to_rgba_bytes(&self.manifest.colors.text_on_accent)?;
        let accent_color = parse_hex_color(&self.manifest.colors.accent)?;
        let border_color = parse_hex_color(&self.manifest.colors.border)?;
        let success_color = parse_hex_color(&self.manifest.colors.status_success)?;
        let warning_color = parse_hex_color(&self.manifest.colors.status_warning)?;

        let pad = self.manifest.metrics.padding.max(6.0);
        let logical_w = self.logical_width as f32;
        let logical_h = self.logical_height as f32;

        self.hit_regions.clear();
        self.canvas_monitor_rects.clear();

        // Header title
        let title_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.2);
        let title_raster = self.text_engine.rasterize_text_with_style(
            "Display Arrangement & HiDPI Configurator",
            &title_style,
            s,
            text_rgba,
        );
        blit_rgba_clipped(
            &mut canvas,
            &title_raster.pixels,
            title_raster.width,
            title_raster.height,
            (pad * 2.0 * s).round() as i32,
            (pad * 1.5 * s).round() as i32,
        );

        // Top 2D Arrangement Canvas
        let header_h = 36.0;
        let controls_h = 310.0;
        let canvas_x = pad * 2.0;
        let canvas_y = header_h + pad;
        let canvas_w = (logical_w - pad * 4.0).max(200.0);
        let canvas_h = (logical_h - header_h - controls_h - pad * 3.0).max(160.0);

        let canvas_phys = RenderRect {
            x: (canvas_x * s).round() as i32,
            y: (canvas_y * s).round() as i32,
            width: (canvas_w * s).round() as u32,
            height: (canvas_h * s).round() as u32,
        };
        let panel_px =
            renderer.render_surface_to_pixmap(ctx, SemanticSurface::Panel, canvas_phys)?;
        canvas.draw_pixmap(
            canvas_phys.x,
            canvas_phys.y,
            panel_px.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        // Subtle grid lines inside canvas using theme border color
        let grid_color = Color::from_rgba(
            border_color.red(),
            border_color.green(),
            border_color.blue(),
            0.25,
        )
        .unwrap_or(border_color);
        let grid_step = 32.0 * s;
        let mut gx = canvas_phys.x as f32 + grid_step;
        while gx < (canvas_phys.x + canvas_phys.width as i32) as f32 {
            stroke_line(
                &mut canvas,
                gx,
                canvas_phys.y as f32,
                gx,
                (canvas_phys.y + canvas_phys.height as i32) as f32,
                grid_color,
                1.0,
            );
            gx += grid_step;
        }
        let mut gy = canvas_phys.y as f32 + grid_step;
        while gy < (canvas_phys.y + canvas_phys.height as i32) as f32 {
            stroke_line(
                &mut canvas,
                canvas_phys.x as f32,
                gy,
                (canvas_phys.x + canvas_phys.width as i32) as f32,
                gy,
                grid_color,
                1.0,
            );
            gy += grid_step;
        }

        let ct = self.compute_canvas_transform(canvas_x, canvas_y, canvas_w, canvas_h);
        self.canvas_transform = Some(ct);

        let selected_idx = self.manager.selected_index();
        let mon_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.95);
        let sub_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.8);

        for (idx, mon) in self.manager.monitors().iter().enumerate() {
            let (lx, ly, lw, lh) = mon.logical_rect();
            let mx = ct.offset_x + (lx as f32 - ct.min_lx) * ct.scale;
            let my = ct.offset_y + (ly as f32 - ct.min_ly) * ct.scale;
            let mw = (lw as f32 * ct.scale).max(48.0);
            let mh = (lh as f32 * ct.scale).max(36.0);
            self.canvas_monitor_rects.push((idx, mx, my, mw, mh));

            let m_phys = RenderRect {
                x: (mx * s).round() as i32,
                y: (my * s).round() as i32,
                width: (mw * s).round() as u32,
                height: (mh * s).round() as u32,
            };
            let card_px = renderer.render_surface_to_pixmap(ctx, SemanticSurface::Card, m_phys)?;
            canvas.draw_pixmap(
                m_phys.x,
                m_phys.y,
                card_px.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );

            // Selection / primary / mirror outline
            let outline_color = if idx == selected_idx {
                accent_color
            } else if mon.mirror_of.is_some() {
                warning_color
            } else if mon.primary {
                success_color
            } else {
                border_color
            };
            let stroke_w = if idx == selected_idx {
                (self.manifest.metrics.border_width * 2.5 * s).max(2.0)
            } else {
                (self.manifest.metrics.border_width * s).max(1.0)
            };
            stroke_rect(
                &mut canvas,
                m_phys.x as f32,
                m_phys.y as f32,
                m_phys.width as f32,
                m_phys.height as f32,
                outline_color,
                stroke_w,
            );

            let badge = if mon.primary {
                format!("{} ★", mon.name)
            } else if let Some(ref target) = mon.mirror_of {
                format!("{} ⇄ {}", mon.name, target)
            } else {
                mon.name.clone()
            };
            let name_raster = self
                .text_engine
                .rasterize_text_with_style(&badge, &mon_style, s, text_rgba);
            let info_text = format!(
                "{}x{} {:.2}x",
                mon.current_mode.width, mon.current_mode.height, mon.scale_factor
            );
            let info_raster = self
                .text_engine
                .rasterize_text_with_style(&info_text, &sub_style, s, muted_rgba);

            let nx = m_phys.x + ((m_phys.width as i32 - name_raster.width as i32) / 2).max(4);
            let ny = m_phys.y + ((m_phys.height as i32 - name_raster.height as i32) / 2 - 8).max(4);
            blit_rgba_clipped(
                &mut canvas,
                &name_raster.pixels,
                name_raster.width,
                name_raster.height,
                nx,
                ny,
            );

            let ix = m_phys.x + ((m_phys.width as i32 - info_raster.width as i32) / 2).max(4);
            let iy = ny + name_raster.height as i32 + (2.0 * s).round() as i32;
            blit_rgba_clipped(
                &mut canvas,
                &info_raster.pixels,
                info_raster.width,
                info_raster.height,
                ix,
                iy,
            );
        }

        // Bottom Controls Panel
        let ctrl_x = pad * 2.0;
        let ctrl_y = canvas_y + canvas_h + pad;
        let ctrl_w = canvas_w;
        let ctrl_h = controls_h - pad;
        let ctrl_phys = RenderRect {
            x: (ctrl_x * s).round() as i32,
            y: (ctrl_y * s).round() as i32,
            width: (ctrl_w * s).round() as u32,
            height: (ctrl_h * s).round() as u32,
        };
        let ctrl_px = renderer.render_surface_to_pixmap(ctx, SemanticSurface::Panel, ctrl_phys)?;
        canvas.draw_pixmap(
            ctrl_phys.x,
            ctrl_phys.y,
            ctrl_px.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let inner_x = ctrl_x + pad * 2.0;
        let mut row_y = ctrl_y + pad * 1.5;
        let btn_h = 28.0;

        // Row 1: Monitor tabs
        let mut tab_x = inner_x;
        let monitor_names: Vec<(usize, String)> = self
            .manager
            .monitors()
            .iter()
            .enumerate()
            .map(|(i, m)| (i, m.name.clone()))
            .collect();
        for (i, name) in monitor_names {
            let active = i == selected_idx;
            let txt_col = if active { on_accent_rgba } else { text_rgba };
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: tab_x,
                    y: row_y,
                    w: 110.0,
                    h: btn_h,
                    action: HitAction::SelectMonitor(i),
                },
                &name,
                active,
                txt_col,
            )?;
            tab_x += 118.0;
        }
        row_y += btn_h + pad * 1.5;

        if let Some(sel) = self.manager.selected_monitor().cloned() {
            // Row 2: Mode + Transform + VRR
            let mode_label = format!("Mode: {}", sel.current_mode.label());
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: inner_x,
                    y: row_y,
                    w: 250.0,
                    h: btn_h,
                    action: HitAction::CycleMode,
                },
                &mode_label,
                false,
                text_rgba,
            )?;

            let tf_label = format!("Rotation: {}", sel.transform.label());
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: inner_x + 260.0,
                    y: row_y,
                    w: 185.0,
                    h: btn_h,
                    action: HitAction::CycleTransform,
                },
                &tf_label,
                false,
                text_rgba,
            )?;

            let vrr_label = if sel.vrr_enabled {
                "VRR: On"
            } else {
                "VRR: Off"
            };
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: inner_x + 455.0,
                    y: row_y,
                    w: 105.0,
                    h: btn_h,
                    action: HitAction::ToggleVrr,
                },
                vrr_label,
                sel.vrr_enabled,
                if sel.vrr_enabled {
                    on_accent_rgba
                } else {
                    text_rgba
                },
            )?;

            row_y += btn_h + pad * 1.5;

            // Row 3: Fractional HiDPI Scale pills + Primary + Mirror
            let scale_lbl = self.text_engine.rasterize_text_with_style(
                "Scale:",
                &TextStyle::from_manifest(&self.manifest),
                s,
                text_rgba,
            );
            blit_rgba_clipped(
                &mut canvas,
                &scale_lbl.pixels,
                scale_lbl.width,
                scale_lbl.height,
                (inner_x * s).round() as i32,
                ((row_y + 6.0) * s).round() as i32,
            );

            let mut sx = inner_x + 56.0;
            for (s_idx, &scale_val) in SUPPORTED_SCALES.iter().enumerate() {
                let active = (sel.scale_factor - scale_val).abs() < 0.01;
                let lbl = format!("{scale_val:.2}x");
                self.render_button(
                    &mut canvas,
                    &renderer,
                    ctx,
                    HitRegion {
                        x: sx,
                        y: row_y,
                        w: 62.0,
                        h: btn_h,
                        action: HitAction::SetScale(s_idx),
                    },
                    &lbl,
                    active,
                    if active { on_accent_rgba } else { text_rgba },
                )?;
                sx += 68.0;
            }

            let primary_lbl = if sel.primary {
                "Primary ★"
            } else {
                "Set Primary"
            };
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: sx + 8.0,
                    y: row_y,
                    w: 112.0,
                    h: btn_h,
                    action: HitAction::SetPrimary,
                },
                primary_lbl,
                sel.primary,
                if sel.primary {
                    on_accent_rgba
                } else {
                    text_rgba
                },
            )?;

            let mirror_lbl = if sel.mirror_of.is_some() {
                "Extend"
            } else {
                "Mirror"
            };
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: sx + 128.0,
                    y: row_y,
                    w: 96.0,
                    h: btn_h,
                    action: HitAction::ToggleMirror,
                },
                mirror_lbl,
                sel.mirror_of.is_some(),
                if sel.mirror_of.is_some() {
                    on_accent_rgba
                } else {
                    text_rgba
                },
            )?;

            row_y += btn_h + pad * 1.5;

            // Row 4: Virtual Desktops & Switch Animation controls + live preview
            let active_desk = self.manager.virtual_desktops().active_desktop();
            let desk_count = self.manager.virtual_desktops().desktop_count();
            let active_anim = self.manager.switch_animation();

            let vd_lbl = self.text_engine.rasterize_text_with_style(
                "Desktops:",
                &TextStyle::from_manifest(&self.manifest),
                s,
                text_rgba,
            );
            blit_rgba_clipped(
                &mut canvas,
                &vd_lbl.pixels,
                vd_lbl.width,
                vd_lbl.height,
                (inner_x * s).round() as i32,
                ((row_y + 6.0) * s).round() as i32,
            );

            let mut dx = inner_x + 74.0;
            for d in 1..=desk_count {
                let is_active = d == active_desk;
                let win_count = self.manager.virtual_desktops().windows_on_desktop(d).len();
                let lbl = if win_count > 0 {
                    format!("D{d} ({win_count})")
                } else {
                    format!("D{d}")
                };
                self.render_button(
                    &mut canvas,
                    &renderer,
                    ctx,
                    HitRegion {
                        x: dx,
                        y: row_y,
                        w: 58.0,
                        h: btn_h,
                        action: HitAction::SelectDesktop(d),
                    },
                    &lbl,
                    is_active,
                    if is_active { on_accent_rgba } else { text_rgba },
                )?;
                dx += 64.0;
            }

            let anim_lbl = format!("Anim: {}", active_anim.label());
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: dx + 6.0,
                    y: row_y,
                    w: 170.0,
                    h: btn_h,
                    action: HitAction::CycleDesktopAnimation,
                },
                &anim_lbl,
                false,
                text_rgba,
            )?;

            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: dx + 184.0,
                    y: row_y,
                    w: 84.0,
                    h: btn_h,
                    action: HitAction::PreviewDesktopAnimation,
                },
                "Preview",
                false,
                text_rgba,
            )?;

            // Live transition preview card & per-monitor window summary
            let preview_w = 180.0;
            let preview_h = 56.0;
            let preview_x = ctrl_x + ctrl_w - pad * 2.0 - preview_w;
            let preview_y = row_y;
            let preview_ctx = RenderContext {
                physical_width: (preview_w * s).round().max(1.0) as u32,
                physical_height: (preview_h * s).round().max(1.0) as u32,
                scale_factor: s,
            };
            let next_desk = if active_desk < desk_count {
                active_desk + 1
            } else {
                1
            };
            let preview_px = render_transition_preview(
                &self.manifest,
                &mut self.text_engine,
                &preview_ctx,
                active_anim,
                active_desk,
                next_desk,
                self.preview_progress,
            )?;
            canvas.draw_pixmap(
                (preview_x * s).round() as i32,
                (preview_y * s).round() as i32,
                preview_px.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );

            row_y += btn_h + pad;

            let mon_wins = self
                .manager
                .virtual_desktops()
                .windows_on_desktop_monitor(active_desk, &sel.name);
            let win_summary = if mon_wins.is_empty() {
                format!("Desktop {active_desk} on {}: no assigned windows", sel.name)
            } else {
                let ids: Vec<String> = mon_wins
                    .iter()
                    .map(|w| {
                        if w.title.is_empty() {
                            format!("#{}", w.window_id)
                        } else {
                            format!("{} (#{})", w.title, w.window_id)
                        }
                    })
                    .collect();
                format!("Desktop {active_desk} on {}: {}", sel.name, ids.join(", "))
            };
            let win_raster = self.text_engine.rasterize_text_with_style(
                &win_summary,
                &TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.84),
                s,
                muted_rgba,
            );
            blit_rgba_clipped(
                &mut canvas,
                &win_raster.pixels,
                win_raster.width,
                win_raster.height,
                (inner_x * s).round() as i32,
                ((row_y + 2.0) * s).round() as i32,
            );

            row_y += 22.0 + pad;

            // Row 5: Status message + Reset / Apply buttons
            let status_text = format!(
                "{}  |  pos=({}, {})  size={}x{}",
                self.status_message,
                sel.logical_x,
                sel.logical_y,
                sel.logical_size().0,
                sel.logical_size().1
            );
            let status_raster = self.text_engine.rasterize_text_with_style(
                &status_text,
                &TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.88),
                s,
                muted_rgba,
            );
            blit_rgba_clipped(
                &mut canvas,
                &status_raster.pixels,
                status_raster.width,
                status_raster.height,
                (inner_x * s).round() as i32,
                ((row_y + 6.0) * s).round() as i32,
            );

            let apply_x = ctrl_x + ctrl_w - pad * 2.0 - 96.0;
            let reset_x = apply_x - 104.0;
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: reset_x,
                    y: row_y,
                    w: 96.0,
                    h: btn_h,
                    action: HitAction::Reset,
                },
                "Reset",
                false,
                text_rgba,
            )?;
            self.render_button(
                &mut canvas,
                &renderer,
                ctx,
                HitRegion {
                    x: apply_x,
                    y: row_y,
                    w: 96.0,
                    h: btn_h,
                    action: HitAction::Apply,
                },
                "Apply",
                true,
                on_accent_rgba,
            )?;
        }

        Ok(canvas)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                if let Some(drag_idx) = self.dragging_index
                    && let Some(ct) = self.canvas_transform
                    && ct.scale > 0.0
                {
                    let dx =
                        ((event.x - self.drag_start_pointer.0) as f32 / ct.scale).round() as i32;
                    let dy =
                        ((event.y - self.drag_start_pointer.1) as f32 / ct.scale).round() as i32;
                    let target_x = self.drag_start_logical.0 + dx;
                    let target_y = self.drag_start_logical.1 + dy;
                    self.manager
                        .move_monitor_with_snap(drag_idx, target_x, target_y);
                    return true;
                }
                let next_hover = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(event.x, event.y))
                    .map(|r| r.action);
                if next_hover != self.hovered_action {
                    self.hovered_action = next_hover;
                    return true;
                }
                false
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                // Check canvas monitor boxes first for drag-and-drop
                for &(idx, mx, my, mw, mh) in &self.canvas_monitor_rects {
                    if event.x >= mx as f64
                        && event.x <= (mx + mw) as f64
                        && event.y >= my as f64
                        && event.y <= (my + mh) as f64
                    {
                        self.manager.select_monitor(idx);
                        if let Some(mon) = self.manager.monitors().get(idx) {
                            self.dragging_index = Some(idx);
                            self.drag_start_pointer = (event.x, event.y);
                            self.drag_start_logical = (mon.logical_x, mon.logical_y);
                        }
                        return true;
                    }
                }

                // Check control hit regions
                if let Some(action) = self
                    .hit_regions
                    .iter()
                    .find(|r| r.contains(event.x, event.y))
                    .map(|r| r.action)
                {
                    let sel = self.manager.selected_index();
                    match action {
                        HitAction::SelectMonitor(i) => {
                            self.manager.select_monitor(i);
                        }
                        HitAction::CycleMode => {
                            self.manager.cycle_mode(sel);
                        }
                        HitAction::SetScale(s_idx) => {
                            if let Some(&scale) = SUPPORTED_SCALES.get(s_idx) {
                                self.manager.set_scale(sel, scale);
                            }
                        }
                        HitAction::CycleTransform => {
                            self.manager.cycle_transform(sel);
                        }
                        HitAction::ToggleVrr => {
                            self.manager.toggle_vrr(sel);
                        }
                        HitAction::SetPrimary => {
                            self.manager.set_primary(sel);
                        }
                        HitAction::ToggleMirror => {
                            self.manager.toggle_mirror(sel);
                        }
                        HitAction::SelectDesktop(d) => {
                            let (prev, curr) = self.manager.switch_virtual_desktop(d);
                            self.status_message = format!(
                                "Switched Desktop {prev} -> Desktop {curr} ({})",
                                self.manager.switch_animation().label()
                            );
                        }
                        HitAction::CycleDesktopAnimation => {
                            let next = self.manager.cycle_switch_animation();
                            self.status_message =
                                format!("Desktop switch animation: {}", next.label());
                        }
                        HitAction::PreviewDesktopAnimation => {
                            self.preview_progress = if self.preview_progress >= 0.74 {
                                0.25
                            } else {
                                self.preview_progress + 0.25
                            };
                            self.status_message = format!(
                                "Previewing {} ({:.0}%)",
                                self.manager.switch_animation().label(),
                                self.preview_progress * 100.0
                            );
                        }
                        HitAction::Reset => {
                            self.manager.reset();
                            self.status_message = "Reset to last saved configuration.".to_string();
                        }
                        HitAction::Apply => {
                            self.apply_changes();
                        }
                    }
                    return true;
                }
                false
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => self.dragging_index.take().is_some(),
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        let sel = self.manager.selected_index();
        let count = self.manager.monitors().len();
        match event.keysym {
            KEYSYM_TAB if count > 0 => {
                self.manager.select_monitor((sel + 1) % count);
                true
            }
            KEYSYM_LEFT => {
                if let Some(mon) = self.manager.monitors().get(sel) {
                    let (lx, ly) = (mon.logical_x - 32, mon.logical_y);
                    self.manager.move_monitor_with_snap(sel, lx, ly);
                    return true;
                }
                false
            }
            KEYSYM_RIGHT => {
                if let Some(mon) = self.manager.monitors().get(sel) {
                    let (lx, ly) = (mon.logical_x + 32, mon.logical_y);
                    self.manager.move_monitor_with_snap(sel, lx, ly);
                    return true;
                }
                false
            }
            KEYSYM_UP => {
                if let Some(mon) = self.manager.monitors().get(sel) {
                    let (lx, ly) = (mon.logical_x, mon.logical_y - 32);
                    self.manager.move_monitor_with_snap(sel, lx, ly);
                    return true;
                }
                false
            }
            KEYSYM_DOWN => {
                if let Some(mon) = self.manager.monitors().get(sel) {
                    let (lx, ly) = (mon.logical_x, mon.logical_y + 32);
                    self.manager.move_monitor_with_snap(sel, lx, ly);
                    return true;
                }
                false
            }
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                self.apply_changes();
                true
            }
            KEYSYM_ESCAPE => {
                self.manager.reset();
                self.status_message = "Reset to last saved configuration.".to_string();
                true
            }
            _ => false,
        }
    }
}

fn hex_to_rgba_bytes(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round() as u8,
        (c.green() * 255.0).round() as u8,
        (c.blue() * 255.0).round() as u8,
        (c.alpha() * 255.0).round() as u8,
    ])
}

fn stroke_line(canvas: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn stroke_rect(canvas: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color, width: f32) {
    if let Some(rect) = Rect::from_xywh(x, y, w.max(1.0), h.max(1.0)) {
        let path = PathBuilder::from_rect(rect);
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width,
            ..Stroke::default()
        };
        canvas.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn blit_rgba_clipped(
    canvas: &mut Pixmap,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    if src_w == 0 || src_h == 0 || src.len() < (src_w * src_h * 4) as usize {
        return;
    }
    let cw = canvas.width() as i32;
    let ch = canvas.height() as i32;
    let dst_data = canvas.data_mut();

    for sy in 0..src_h as i32 {
        let dy = dst_y + sy;
        if dy < 0 || dy >= ch {
            continue;
        }
        for sx in 0..src_w as i32 {
            let dx = dst_x + sx;
            if dx < 0 || dx >= cw {
                continue;
            }
            let s_idx = ((sy as u32 * src_w + sx as u32) * 4) as usize;
            let sa = src[s_idx + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let d_idx = ((dy as u32 * cw as u32 + dx as u32) * 4) as usize;
            let inv_a = 1.0 - sa;
            // Source from cosmic-text is straight RGBA; canvas is premultiplied RGBA8.
            let sr = src[s_idx] as f32 * sa;
            let sg = src[s_idx + 1] as f32 * sa;
            let sb = src[s_idx + 2] as f32 * sa;

            dst_data[d_idx] = (sr + dst_data[d_idx] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 1] = (sg + dst_data[d_idx + 1] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 2] = (sb + dst_data[d_idx + 2] as f32 * inv_a).min(255.0) as u8;
            dst_data[d_idx + 3] =
                (sa * 255.0 + dst_data[d_idx + 3] as f32 * inv_a).min(255.0) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::handle_request;
    use crate::state::CompositorState;
    use smithay::reexports::wayland_server::Display;
    use theme_engine::WindowHost;

    #[test]
    fn magnetic_snap_dual_monitor_edges_and_overlap() {
        let mut mgr = DisplayConfigManager::demo_dual_setup();
        mgr.set_scale(1, 1.0); // DP-1 is now 2560x1440 logical
        // eDP-1 is at (0, 0) 1920x1080.
        // Drag DP-1 near right edge (1920 + 15, 12) -> should snap to (1920, 0)
        mgr.move_monitor_with_snap(1, 1935, 12);
        assert_eq!(mgr.monitors()[1].logical_x, 1920);
        assert_eq!(mgr.monitors()[1].logical_y, 0);

        // Drag DP-1 near left edge (-2560 - 10, 8) -> should snap to (-2560, 0)
        mgr.move_monitor_with_snap(1, -2570, 8);
        assert_eq!(mgr.monitors()[1].logical_x, -2560);
        assert_eq!(mgr.monitors()[1].logical_y, 0);

        // Drag DP-1 above eDP-1 (10, -1440 + 15) -> should snap to (0, -1440)
        mgr.move_monitor_with_snap(1, 10, -1425);
        assert_eq!(mgr.monitors()[1].logical_x, 0);
        assert_eq!(mgr.monitors()[1].logical_y, -1440);

        // Drag DP-1 below eDP-1 (10, 1080 - 12) -> should snap to (0, 1080)
        mgr.move_monitor_with_snap(1, 10, 1068);
        assert_eq!(mgr.monitors()[1].logical_x, 0);
        assert_eq!(mgr.monitors()[1].logical_y, 1080);

        // Drag DP-1 directly overlapping eDP-1 -> must resolve without overlap
        mgr.move_monitor_with_snap(1, 500, 300);
        let a = mgr.monitors()[0].logical_rect();
        let b = mgr.monitors()[1].logical_rect();
        assert!(!rects_overlap(a, b));
    }

    #[test]
    fn magnetic_snap_triple_monitor_alignment() {
        let mut mgr = DisplayConfigManager::demo_triple_setup();
        // DP-1 has scale 1.25 -> logical 2048x1152 at (1920, 0), right edge = 3968.
        // HDMI-A-1 is Rotate90 -> logical 1080x1920.
        // Drag HDMI-A-1 near DP-1's right edge (3968 + 14, 15) -> snaps to (3968, 0)
        mgr.move_monitor_with_snap(2, 3982, 15);
        assert_eq!(mgr.monitors()[2].logical_x, 3968);
        assert_eq!(mgr.monitors()[2].logical_y, 0);
        assert_eq!(mgr.monitors()[2].logical_size(), (1080, 1920));
    }

    #[test]
    fn fractional_scale_transform_vrr_primary_and_mirror_updates() {
        let mut mgr = DisplayConfigManager::demo_dual_setup();

        for &scale in &SUPPORTED_SCALES {
            assert!(mgr.set_scale(1, scale));
            assert!((mgr.monitors()[1].scale_factor - scale).abs() < f64::EPSILON);
        }
        assert!(!mgr.set_scale(1, 0.0));
        assert!(!mgr.set_scale(1, -1.5));

        assert!(mgr.set_transform(1, MonitorTransform::Rotate90));
        mgr.set_scale(1, 1.0);
        assert_eq!(mgr.monitors()[1].logical_size(), (1440, 2560));
        assert!(mgr.cycle_transform(1));
        assert_eq!(mgr.monitors()[1].transform, MonitorTransform::Rotate180);
        assert_eq!(mgr.monitors()[1].logical_size(), (2560, 1440));

        let prev_vrr = mgr.monitors()[0].vrr_enabled;
        assert!(mgr.toggle_vrr(0));
        assert_eq!(mgr.monitors()[0].vrr_enabled, !prev_vrr);

        assert!(mgr.set_primary(1));
        assert!(mgr.monitors()[1].primary);
        assert!(!mgr.monitors()[0].primary);

        // Mirror eDP-1 onto DP-1
        assert!(mgr.toggle_mirror(0));
        assert_eq!(mgr.monitors()[0].mirror_of.as_deref(), Some("DP-1"));
        assert_eq!(mgr.monitors()[0].logical_x, mgr.monitors()[1].logical_x);
        assert_eq!(mgr.monitors()[0].logical_y, mgr.monitors()[1].logical_y);

        // Unmirror extends again
        assert!(mgr.toggle_mirror(0));
        assert!(mgr.monitors()[0].mirror_of.is_none());
    }

    #[test]
    fn monitors_toml_save_load_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("krystal-displays-test-{}", std::process::id()));
        let path = dir.join("krystal").join("monitors.toml");

        let mut mgr = DisplayConfigManager::demo_triple_setup();
        mgr.set_scale(1, 1.5);
        mgr.set_transform(2, MonitorTransform::Rotate270);
        mgr.toggle_vrr(0);
        mgr.move_monitor_with_snap(1, 1925, 4);
        mgr.save_to_path(&path).expect("save monitors.toml");

        let loaded = DisplayConfigManager::load_from_path(&path).expect("load monitors.toml");
        assert_eq!(mgr.monitors(), loaded.monitors());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn output_config_and_ipc_dispatch_configure() {
        let mgr = DisplayConfigManager::demo_dual_setup();
        let configs = mgr.to_output_configs();
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].name, "eDP-1");
        assert_eq!(configs[1].name, "DP-1");
        assert_eq!(
            configs[1].placement,
            OutputPlacement::Explicit(Point::from((1920, 0)))
        );

        let display: Display<CompositorState> = Display::new().unwrap();
        let mut state = CompositorState::new(&display.handle());
        for req in mgr.to_ipc_requests() {
            let resp = handle_request(&mut state, &req);
            assert!(
                resp.error.is_none(),
                "unexpected IPC error: {:?}",
                resp.error
            );
            assert_eq!(resp.result.unwrap()["configured"], true);
        }
        assert_eq!(state.outputs.len(), 2);
    }

    #[test]
    fn window_host_render_once_headless_all_themes_1x_and_15x() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let theme_files = [
            "themes/plastik.toml",
            "themes/aqua-fruit-2000.toml",
            "themes/frutiger-aero.toml",
            "themes/liquid-glass.toml",
        ];

        for rel in theme_files {
            let theme_path = root.join(rel);
            let raw = fs::read_to_string(&theme_path)
                .unwrap_or_else(|e| panic!("read {}: {e}", theme_path.display()));
            let manifest = ThemeManifest::from_toml_str(&raw)
                .unwrap_or_else(|e| panic!("parse {}: {e}", theme_path.display()));

            let mut window =
                DisplayManagerWindow::new(DisplayConfigManager::demo_dual_setup(), manifest);

            let px_1x = WindowHost::render_once_headless(&mut window, 960, 760, 1.0)
                .unwrap_or_else(|e| panic!("render 1.0x {rel}: {e}"));
            assert_eq!(px_1x.width(), 960);
            assert_eq!(px_1x.height(), 760);

            let px_15x = WindowHost::render_once_headless(&mut window, 960, 760, 1.5)
                .unwrap_or_else(|e| panic!("render 1.5x {rel}: {e}"));
            assert_eq!(px_15x.width(), 1440);
            assert_eq!(px_15x.height(), 1140);
        }
    }

    #[test]
    fn monitors_toml_persists_virtual_desktop_count_and_switch_animation() {
        let dir = std::env::temp_dir().join(format!("krystal-vd-cfg-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("monitors.toml");

        let mut mgr = DisplayConfigManager::demo_dual_setup();
        mgr.set_virtual_desktop_count(6);
        mgr.set_switch_animation(DesktopSwitchAnimation::CubeRotate);
        mgr.switch_virtual_desktop(3);
        mgr.save_to_path(&path).expect("save monitors.toml");

        let loaded = DisplayConfigManager::load_from_path(&path).expect("load monitors.toml");
        assert_eq!(loaded.virtual_desktops().desktop_count(), 6);
        assert_eq!(loaded.virtual_desktops().active_desktop(), 3);
        assert_eq!(
            loaded.switch_animation(),
            DesktopSwitchAnimation::CubeRotate
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_manager_window_renders_virtual_desktops_and_animation_controls() {
        use crate::virtual_desktops::DesktopWindowPlacement;

        let mut mgr = DisplayConfigManager::demo_dual_setup();
        mgr.set_switch_animation(DesktopSwitchAnimation::ZoomOutIn);
        mgr.virtual_desktops_mut().assign_window(
            1,
            DesktopWindowPlacement::new(11, "eDP-1", (0, 0, 960, 1080)).with_title("Konsole"),
        );
        mgr.virtual_desktops_mut().assign_window(
            1,
            DesktopWindowPlacement::new(12, "DP-1", (1920, 0, 1280, 1440)).with_title("Kate"),
        );

        let mut window = DisplayManagerWindow::new(mgr, ThemeManifest::plastik_2026());
        let px_1x = WindowHost::render_once_headless(&mut window, 960, 760, 1.0)
            .expect("render 1.0x with virtual desktops");
        assert_eq!(px_1x.width(), 960);
        assert_eq!(px_1x.height(), 760);

        // Verify hit regions include desktop tabs & animation selector
        assert!(
            window
                .hit_regions
                .iter()
                .any(|r| matches!(r.action, HitAction::SelectDesktop(2)))
        );
        assert!(
            window
                .hit_regions
                .iter()
                .any(|r| r.action == HitAction::CycleDesktopAnimation)
        );
        assert!(
            window
                .hit_regions
                .iter()
                .any(|r| r.action == HitAction::PreviewDesktopAnimation)
        );

        let px_15x = WindowHost::render_once_headless(&mut window, 960, 760, 1.5)
            .expect("render 1.5x with virtual desktops");
        assert_eq!(px_15x.width(), 1440);
        assert_eq!(px_15x.height(), 1140);
    }
}
