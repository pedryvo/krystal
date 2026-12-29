//! Konqueror-inspired 2-pane file manager UI for kde35-rs (`app-files`).

pub mod ui;

pub use ui::{
    AddressBarState, DirectoryTree, DragAction, DragDropState, DragPayload, DropTarget, FileItem,
    FileManagerLayout, FileManagerRenderer, FileManagerState, FileTab, ItemCellLayout,
    ToolbarAction, TreeNode, TreeRowLayout, ViewMode, VisibleTreeNode, compute_layout,
};
