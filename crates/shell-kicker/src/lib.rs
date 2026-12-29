//! KDE 3.5 Kicker-style Wayland panel (`wlr-layer-shell`) for `kde35-rs`.

pub mod panel;

pub use panel::{
    AppletSlotItem, DEFAULT_LOGICAL_WIDTH, KickerPanelState, PanelLayerConfig, PanelLayout,
    SlotKind, TaskbarItem, TrayItem, calculate_exclusive_zone, load_theme_manifest,
};
