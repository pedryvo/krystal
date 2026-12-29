//! `shell-kicker` — Classic KDE 3.5 bottom panel (`wlr-layer-shell`), K-Menu,
//! Power User Menu, Taskbar, System Tray (SNI), and theme-driven rendering.

pub mod live_integrations;
pub mod menu;
pub mod panel;
pub mod tasks;
pub mod tray;

pub use panel::{DEFAULT_LOGICAL_WIDTH, KickerPanelState, load_theme_manifest};
