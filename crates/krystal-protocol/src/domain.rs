//! Shared domain types referenced across `krystal` IPC, D-Bus, and MCP contracts.

use serde::{Deserialize, Serialize};

/// Canonical identifier for core `krystal` services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ServiceId {
    Compositor,
    ThemeEngine,
    ShellKicker,
    AppFiles,
    AppAmarok,
    PluginHost,
    AiHub,
}

impl ServiceId {
    /// Returns the canonical D-Bus well-known bus name for this service.
    #[must_use]
    pub const fn dbus_bus_name(self) -> &'static str {
        match self {
            Self::Compositor => "org.krystal.Compositor",
            Self::ThemeEngine => "org.krystal.ThemeEngine",
            Self::ShellKicker => "org.krystal.ShellKicker",
            Self::AppFiles => "org.krystal.Files",
            Self::AppAmarok => "org.krystal.Amarok",
            Self::PluginHost => "org.krystal.PluginHost",
            Self::AiHub => "org.krystal.AiHub",
        }
    }

    /// Returns the canonical D-Bus object path for this service.
    #[must_use]
    pub const fn dbus_object_path(self) -> &'static str {
        match self {
            Self::Compositor => "/org/krystal/Compositor",
            Self::ThemeEngine => "/org/krystal/ThemeEngine",
            Self::ShellKicker => "/org/krystal/ShellKicker",
            Self::AppFiles => "/org/krystal/Files",
            Self::AppAmarok => "/org/krystal/Amarok",
            Self::PluginHost => "/org/krystal/PluginHost",
            Self::AiHub => "/org/krystal/AiHub",
        }
    }
}

/// Metadata describing a managed Wayland/Xwayland window in `compositor`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u64,
    pub app_id: String,
    pub title: String,
    pub workspace: u32,
    pub focused: bool,
    pub floating: bool,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    /// Physical output scale factor reported by the compositor (e.g. `1.0`, `1.5`, `2.0`).
    pub scale_factor: f64,
}

/// Tiling layout or directional snap target for `compositor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileDirection {
    Left,
    Right,
    Up,
    Down,
    Grid,
    MasterStack,
}

/// Capture mode for `compositor` screenshot requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenshotMode {
    Full,
    Output,
    Window,
    Area,
}

/// External desktop targets synchronized by `theme-engine`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExternalSyncTarget {
    Alacritty,
    Ghostty,
    Foot,
    Gtk3,
    Gtk4,
    Qt,
    Wallpaper,
}

/// Directory entry returned by `app-files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_epoch_ms: Option<u64>,
    pub mime_type: Option<String>,
}

/// Atomic filesystem operation inside an `app-files` batch diff proposal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FileDiffOp {
    Rename { from: String, to: String },
    Move { from: String, to: String },
    Delete { path: String },
    CreateDir { path: String },
}

/// Proposed batch filesystem change requiring explicit user confirmation in `app-files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchProposal {
    pub proposal_id: String,
    pub summary: String,
    pub operations: Vec<FileDiffOp>,
    pub requires_confirmation: bool,
    pub confirmation_token: Option<String>,
}

/// Music track metadata returned by `app-amarok`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackInfo {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub path: String,
}

/// Playback state for `app-amarok` and MPRIS integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
}

/// Declarative plugin extension slot in `plugin-host`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginSlot {
    KickerApplet,
    KrunnerProvider,
    FilesAction,
    AmarokPanel,
}

/// Runtime lifecycle status for an isolated plugin process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntimeStatus {
    Running,
    Stopped,
    Crashed,
    Disabled,
}

/// Summary descriptor for an installed plugin in `plugin-host`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub slot: PluginSlot,
    pub enabled: bool,
    pub status: PluginRuntimeStatus,
}
