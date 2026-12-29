//! Amarok 1.4-inspired music player UI and offscreen vector renderer for `kde35-rs`.

pub mod ui;

pub use ui::{
    AmarokLayout, AmarokPluginSlot, AmarokUiState, CollectionNode, CollectionNodeKind,
    PlaybackState, PluginSlotLayout, TrackEntry, TransportLayout, TransportState,
};
