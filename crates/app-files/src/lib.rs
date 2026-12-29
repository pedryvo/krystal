//! `app-files` — Classic Konqueror File Manager mode (no KHTML) for `kde35-rs`.

pub mod ai_diff;
pub mod fs;
pub mod live;
pub mod ui;

pub use live::{
    ContextMenuState, HeadlessSummary, InputOutcome, KeyCode, KeyModifiers, LiveFileManager,
    PointerButton,
};

pub use ui::{
    AddressBarState, DirectoryTree, DragAction, DragDropState, DragPayload, DropTarget,
    FileItem, FileManagerLayout, FileManagerRenderer, FileManagerState, FileTab, TreeNode,
    ViewMode,
};
