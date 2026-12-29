//! `app-amarok` — Classic Amarok 1.4 music player for `kde35-rs`.

pub mod audio;
pub mod db;
pub mod ui;

pub use ui::{
    AmarokLayout, AmarokPluginSlot, AmarokUiState, CollectionNode, TrackEntry, TransportState,
};
