//! `app-files` — Classic Konqueror File Manager mode (no KHTML) for `kde35-rs`.

pub mod ai_diff;
pub mod fs;
pub mod ui;

pub use ui::{
    AddressBarState, DirectoryTree, DragAction, DragDropState, DragPayload, DropTarget,
    FileItem, FileManagerLayout, FileManagerRenderer, FileManagerState, FileTab, TreeNode,
    ViewMode,
};
