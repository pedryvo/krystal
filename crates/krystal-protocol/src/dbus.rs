//! D-Bus (`zbus`) interface identifiers and typed signal payloads for `krystal`.

use serde::{Deserialize, Serialize};

use crate::domain::{FileDiffOp, PlaybackState, PluginRuntimeStatus, PluginSlot};

/// Versioned D-Bus interface names exposed on the session bus.
pub mod interfaces {
    pub const COMPOSITOR: &str = "org.krystal.Compositor1";
    pub const THEME_ENGINE: &str = "org.krystal.ThemeEngine1";
    pub const SHELL_KICKER: &str = "org.krystal.ShellKicker1";
    pub const APP_FILES: &str = "org.krystal.Files1";
    pub const APP_AMAROK: &str = "org.krystal.Amarok1";
    pub const PLUGIN_HOST: &str = "org.krystal.PluginHost1";
    pub const AI_HUB: &str = "org.krystal.AiHub1";
}

/// Lifecycle event kind emitted by `org.krystal.Compositor1.WindowEvent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowEventKind {
    Opened,
    Closed,
    Focused,
    Moved,
    WorkspaceChanged,
}

/// Signal payload for `org.krystal.Compositor1.WindowEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowEventSignal {
    pub event: WindowEventKind,
    pub window_id: u64,
    pub app_id: String,
    pub title: String,
    pub workspace: u32,
}

/// Signal payload for `org.krystal.Compositor1.WorkspaceChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceChangedSignal {
    pub previous: u32,
    pub current: u32,
    pub output: String,
}

/// Signal payload for `org.krystal.ThemeEngine1.ThemeReloaded`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeReloadedSignal {
    pub theme_id: String,
    pub revision: u64,
    pub source: String,
    pub synced_targets: Vec<String>,
}

/// Urgency level for `org.krystal.ShellKicker1` desktop notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationUrgency {
    Low,
    Normal,
    Critical,
}

/// Signal payload for `org.krystal.ShellKicker1.NotificationPosted`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSignal {
    pub id: u64,
    pub app_name: String,
    pub summary: String,
    pub body: String,
    pub urgency: NotificationUrgency,
    pub timeout_ms: Option<u32>,
}

/// StatusNotifierItem (SNI) tray state for `org.krystal.ShellKicker1.TrayStatusChanged`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayStatus {
    Passive,
    Active,
    NeedsAttention,
}

/// Signal payload for `org.krystal.ShellKicker1.TrayStatusChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayStatusChangedSignal {
    pub item_id: String,
    pub status: TrayStatus,
    pub title: Option<String>,
}

/// Signal payload for `org.krystal.Files1.BatchProposalCreated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchProposalSignal {
    pub proposal_id: String,
    pub summary: String,
    pub operations: Vec<FileDiffOp>,
    pub requires_confirmation: bool,
    pub expires_at_epoch_ms: u64,
}

/// Signal payload for `org.krystal.Amarok1.PlaybackStateChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaybackStateChangedSignal {
    pub state: PlaybackState,
    pub track_id: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub position_ms: u64,
    pub duration_ms: u64,
}

/// Signal payload for `org.krystal.PluginHost1.PluginStateChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginStateChangedSignal {
    pub plugin_id: String,
    pub slot: PluginSlot,
    pub enabled: bool,
    pub status: PluginRuntimeStatus,
}
