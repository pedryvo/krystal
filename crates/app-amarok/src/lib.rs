//! `app-amarok` — Classic Amarok 1.4 music player for `kde35-rs`.

pub mod audio;
pub mod db;
pub mod live;
pub mod mixer;
pub mod ui;

pub use live::{ClickAction, LiveAmarokApp, default_socket_path, serve_ipc_socket};
pub use ui::{
    AmarokLayout, AmarokPluginSlot, AmarokUiState, CollectionNode, TrackEntry, TransportState,
};
