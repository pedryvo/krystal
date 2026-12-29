//! `shell-kicker` — Classic Krystal bottom panel (`wlr-layer-shell`), K-Menu,
//! Power User Menu, Taskbar, System Tray (SNI), and theme-driven rendering.

pub mod live_integrations;
pub mod live_shell;
pub mod menu;
pub mod menu_styles;
pub mod notifications;
pub mod panel;
pub mod quick_settings;
pub mod tasks;
pub mod tray;

pub use live_shell::{
    AppletRpcOutcome, KeyModifiers, KickerShellConfig, KickerShellController, ShellActionEvent,
    ShellKeyEvent,
};
pub use panel::{DEFAULT_LOGICAL_WIDTH, KickerPanelState, load_theme_manifest};
