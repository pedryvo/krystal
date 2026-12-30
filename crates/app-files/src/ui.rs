use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    IconCache, RasterizedText, RenderContext, RenderRect, ScaledMetrics, SemanticSurface,
    SemanticWidget, TextEngine, ThemeManifest, ThemeRenderer, VectorThemeRenderer,
};
use tiny_skia::{
    Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Stroke,
    Transform,
};

/// Display mode for the right-hand file view pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    IconGrid,
    DetailList,
    Columns,
}

/// Single file or directory item displayed in the active file pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileItem {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub mime_type: Option<String>,
    pub icon_id: String,
}

impl FileItem {
    /// Creates a `FileItem` with an automatically resolved Crystal SVG icon ID.
    pub fn new(
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        is_dir: bool,
        size_bytes: u64,
    ) -> Self {
        let name = name.into();
        let path = path.into();
        let icon_id = resolve_icon_id(&name, is_dir, None);
        Self {
            name,
            path,
            is_dir,
            size_bytes,
            mime_type: None,
            icon_id,
        }
    }

    /// Formats the file size for detail list display.
    pub fn size_label(&self) -> String {
        if self.is_dir {
            return "<DIR>".to_string();
        }
        if self.size_bytes < 1024 {
            format!("{} B", self.size_bytes)
        } else if self.size_bytes < 1024 * 1024 {
            format!("{:.1} KB", self.size_bytes as f64 / 1024.0)
        } else {
            format!("{:.1} MB", self.size_bytes as f64 / (1024.0 * 1024.0))
        }
    }
}

/// Resolves a semantic Crystal icon identifier from filename, directory flag, and optional MIME type.
pub fn resolve_icon_id(name: &str, is_dir: bool, mime_type: Option<&str>) -> String {
    if is_dir {
        return "folder".to_string();
    }
    if let Some(mime) = mime_type {
        if mime.starts_with("image/") {
            return "image-x-generic".to_string();
        }
        if mime.starts_with("audio/") {
            return "audio-x-generic".to_string();
        }
        if mime.starts_with("text/") {
            return "text-plain".to_string();
        }
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png" | "jpg" | "jpeg" | "svg" | "webp" | "gif") => "image-x-generic".to_string(),
        Some("mp3" | "flac" | "ogg" | "wav" | "opus") => "audio-x-generic".to_string(),
        Some("txt" | "md" | "rs" | "toml" | "json" | "yaml" | "yml") => "text-plain".to_string(),
        _ => "file".to_string(),
    }
}

/// Node in the left-pane expandable directory tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeNode {
    pub name: String,
    pub path: PathBuf,
    pub expanded: bool,
    pub has_children: bool,
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    /// Creates a collapsed tree node.
    pub fn new(name: impl Into<String>, path: impl Into<PathBuf>, has_children: bool) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            expanded: false,
            has_children,
            children: Vec::new(),
        }
    }

    /// Creates a tree node with explicit children.
    pub fn with_children(
        name: impl Into<String>,
        path: impl Into<PathBuf>,
        children: Vec<TreeNode>,
        expanded: bool,
    ) -> Self {
        let has_children = !children.is_empty();
        Self {
            name: name.into(),
            path: path.into(),
            expanded,
            has_children,
            children,
        }
    }
}

/// Flattened visible tree row produced by [`DirectoryTree::visible_nodes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibleTreeNode {
    pub name: String,
    pub path: PathBuf,
    pub depth: usize,
    pub expanded: bool,
    pub has_children: bool,
}

/// Expandable directory tree for the classic Konqueror left sidebar pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryTree {
    pub roots: Vec<TreeNode>,
}

impl DirectoryTree {
    /// Creates a directory tree with the given root nodes.
    pub fn new(roots: Vec<TreeNode>) -> Self {
        Self { roots }
    }

    /// Builds a directory tree rooted at `root_path` by reading immediate subdirectories.
    pub fn from_filesystem(root_path: impl AsRef<Path>) -> Result<Self> {
        let root_path = root_path.as_ref().to_path_buf();
        let name = root_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| root_path.display().to_string());

        let children = read_dir_children(&root_path).unwrap_or_default();
        let mut root = TreeNode::with_children(name, root_path, children, true);
        root.has_children = !root.children.is_empty();
        Ok(Self { roots: vec![root] })
    }

    /// Toggles expansion state for the node matching `target_path`.
    /// Returns `true` if the node was found.
    pub fn toggle_expand(&mut self, target_path: &Path) -> bool {
        for root in &mut self.roots {
            if toggle_node_recursive(root, target_path) {
                return true;
            }
        }
        false
    }

    /// Sets expansion state explicitly for `target_path`.
    pub fn set_expanded(&mut self, target_path: &Path, expanded: bool) -> bool {
        for root in &mut self.roots {
            if set_expanded_recursive(root, target_path, expanded) {
                return true;
            }
        }
        false
    }

    /// Returns all currently visible tree nodes in pre-order traversal.
    pub fn visible_nodes(&self) -> Vec<VisibleTreeNode> {
        let mut out = Vec::new();
        for root in &self.roots {
            collect_visible_nodes(root, 0, &mut out);
        }
        out
    }
}

fn toggle_node_recursive(node: &mut TreeNode, target_path: &Path) -> bool {
    if node.path == target_path {
        if node.has_children || !node.children.is_empty() {
            node.expanded = !node.expanded;
            if node.expanded && node.children.is_empty() && node.path.exists() {
                node.children = read_dir_children(&node.path).unwrap_or_default();
            }
        }
        return true;
    }
    for child in &mut node.children {
        if toggle_node_recursive(child, target_path) {
            return true;
        }
    }
    false
}

fn set_expanded_recursive(node: &mut TreeNode, target_path: &Path, expanded: bool) -> bool {
    if node.path == target_path {
        if expanded && node.children.is_empty() && node.path.exists() {
            node.children = read_dir_children(&node.path).unwrap_or_default();
        }
        node.expanded = expanded;
        return true;
    }
    for child in &mut node.children {
        if set_expanded_recursive(child, target_path, expanded) {
            return true;
        }
    }
    false
}

fn collect_visible_nodes(node: &TreeNode, depth: usize, out: &mut Vec<VisibleTreeNode>) {
    out.push(VisibleTreeNode {
        name: node.name.clone(),
        path: node.path.clone(),
        depth,
        expanded: node.expanded,
        has_children: node.has_children || !node.children.is_empty(),
    });
    if node.expanded {
        for child in &node.children {
            collect_visible_nodes(child, depth + 1, out);
        }
    }
}

fn read_dir_children(dir: &Path) -> Result<Vec<TreeNode>> {
    let mut children = Vec::new();
    let entries =
        fs::read_dir(dir).with_context(|| format!("failed to read directory {}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let has_children = fs::read_dir(&path)
                .map(|mut rd| rd.any(|sub| sub.map(|s| s.path().is_dir()).unwrap_or(false)))
                .unwrap_or(false);
            children.push(TreeNode::new(name, path, has_children));
        }
    }
    children.sort_by_key(|a| a.name.to_lowercase());
    Ok(children)
}

fn read_dir_items(dir: &Path) -> Result<Vec<FileItem>> {
    let mut items = Vec::new();
    let entries =
        fs::read_dir(dir).with_context(|| format!("failed to read directory {}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let meta = entry.metadata().ok();
        let is_dir = meta
            .as_ref()
            .map(|m| m.is_dir())
            .unwrap_or_else(|| path.is_dir());
        let size_bytes = if is_dir {
            0
        } else {
            meta.as_ref().map(|m| m.len()).unwrap_or(0)
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        items.push(FileItem::new(name, path, is_dir, size_bytes));
    }
    items.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(items)
}

/// Top address bar holding breadcrumb segments and editable path input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddressBarState {
    pub breadcrumbs: Vec<(String, PathBuf)>,
    pub input_text: String,
    pub editing: bool,
}

impl AddressBarState {
    /// Builds an `AddressBarState` synchronized with `path`.
    pub fn from_path(path: &Path) -> Self {
        Self {
            breadcrumbs: build_breadcrumbs(path),
            input_text: path.display().to_string(),
            editing: false,
        }
    }

    /// Updates breadcrumbs and path input text when navigating to `path`.
    pub fn set_path(&mut self, path: &Path) {
        self.breadcrumbs = build_breadcrumbs(path);
        self.input_text = path.display().to_string();
        self.editing = false;
    }

    /// Enters text-editing mode for direct path entry.
    pub fn begin_edit(&mut self) {
        self.editing = true;
    }

    /// Commits the current `input_text` as a `PathBuf` and exits edit mode.
    pub fn commit_edit(&mut self) -> PathBuf {
        self.editing = false;
        let path = PathBuf::from(self.input_text.trim());
        self.breadcrumbs = build_breadcrumbs(&path);
        path
    }
}

fn build_breadcrumbs(path: &Path) -> Vec<(String, PathBuf)> {
    let mut crumbs = Vec::new();
    let mut accumulated = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => {
                accumulated.push(Path::new("/"));
                crumbs.push(("/".to_string(), accumulated.clone()));
            }
            Component::Normal(seg) => {
                accumulated.push(seg);
                crumbs.push((seg.to_string_lossy().into_owned(), accumulated.clone()));
            }
            Component::Prefix(prefix) => {
                accumulated.push(prefix.as_os_str());
                crumbs.push((
                    prefix.as_os_str().to_string_lossy().into_owned(),
                    accumulated.clone(),
                ));
            }
            Component::CurDir | Component::ParentDir => {}
        }
    }
    if crumbs.is_empty() {
        crumbs.push((path.display().to_string(), path.to_path_buf()));
    }
    crumbs
}

/// Actions exposed by the top navigation toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    Back,
    Forward,
    Up,
    Reload,
    ToggleViewMode,
    TogglePreview,
}

impl ToolbarAction {
    /// Human-readable short label for toolbar buttons.
    pub fn label(self) -> &'static str {
        match self {
            Self::Back => "‹ Back",
            Self::Forward => "Fwd ›",
            Self::Up => "↑ Up",
            Self::Reload => "↻",
            Self::ToggleViewMode => "View",
            Self::TogglePreview => "Preview",
        }
    }
}

/// Single Konqueror-style file manager tab with independent navigation history and view mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileTab {
    pub id: u64,
    pub title: String,
    pub current_path: PathBuf,
    pub history: Vec<PathBuf>,
    pub history_index: usize,
    pub view_mode: ViewMode,
    pub selected_paths: Vec<PathBuf>,
    pub entries: Vec<FileItem>,
    #[serde(default)]
    pub scroll_offset: i32,
}

impl FileTab {
    /// Creates a new tab rooted at `initial_path`.
    pub fn new(id: u64, initial_path: impl Into<PathBuf>) -> Self {
        let path = initial_path.into();
        let title = tab_title_for_path(&path);
        Self {
            id,
            title,
            current_path: path.clone(),
            history: vec![path],
            history_index: 0,
            view_mode: ViewMode::IconGrid,
            selected_paths: Vec::new(),
            entries: Vec::new(),
            scroll_offset: 0,
        }
    }

    /// Navigates to `path`, truncating forward history if needed.
    pub fn navigate_to(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        if path == self.current_path {
            return;
        }
        self.history.truncate(self.history_index + 1);
        self.history.push(path.clone());
        self.history_index = self.history.len() - 1;
        self.current_path = path;
        self.title = tab_title_for_path(&self.current_path);
        self.selected_paths.clear();
    }

    /// Returns `true` if backward history navigation is available.
    pub fn can_go_back(&self) -> bool {
        self.history_index > 0
    }

    /// Returns `true` if forward history navigation is available.
    pub fn can_go_forward(&self) -> bool {
        self.history_index + 1 < self.history.len()
    }

    /// Returns `true` if the current path has a parent directory.
    pub fn can_go_up(&self) -> bool {
        self.current_path.parent().is_some()
    }

    /// Moves one step back in history.
    pub fn go_back(&mut self) -> bool {
        if !self.can_go_back() {
            return false;
        }
        self.history_index -= 1;
        self.current_path = self.history[self.history_index].clone();
        self.title = tab_title_for_path(&self.current_path);
        self.selected_paths.clear();
        true
    }

    /// Moves one step forward in history.
    pub fn go_forward(&mut self) -> bool {
        if !self.can_go_forward() {
            return false;
        }
        self.history_index += 1;
        self.current_path = self.history[self.history_index].clone();
        self.title = tab_title_for_path(&self.current_path);
        self.selected_paths.clear();
        true
    }

    /// Navigates to the parent directory if one exists.
    pub fn go_up(&mut self) -> bool {
        let Some(parent) = self.current_path.parent().map(Path::to_path_buf) else {
            return false;
        };
        self.navigate_to(parent);
        true
    }

    /// Reloads `entries` from the real filesystem for `current_path`.
    pub fn reload_from_filesystem(&mut self) -> Result<()> {
        self.entries = read_dir_items(&self.current_path)?;
        Ok(())
    }
}

fn tab_title_for_path(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

/// Operation kind for drag-and-drop gestures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DragAction {
    Move,
    Copy,
    Link,
}

/// Payload carried during a drag-and-drop operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DragPayload {
    pub sources: Vec<PathBuf>,
    pub action: DragAction,
    pub label: String,
}

impl DragPayload {
    /// Creates a `DragPayload` for one or more source paths.
    pub fn new(sources: Vec<PathBuf>, action: DragAction) -> Self {
        let label = if sources.len() == 1 {
            sources[0]
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("item")
                .to_string()
        } else {
            format!("{} items", sources.len())
        };
        Self {
            sources,
            action,
            label,
        }
    }
}

/// Target region highlighted during a drag-and-drop hover.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropTarget {
    TreeFolder(PathBuf),
    GridFolder(PathBuf),
    Breadcrumb(PathBuf),
}

impl DropTarget {
    /// Returns the destination directory path represented by this drop target.
    pub fn path(&self) -> &Path {
        match self {
            Self::TreeFolder(p) | Self::GridFolder(p) | Self::Breadcrumb(p) => p,
        }
    }
}

/// State machine for drag-and-drop interactions across tree, grid, and breadcrumbs.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DragDropState {
    #[default]
    Idle,
    Dragging {
        payload: DragPayload,
        pointer_x: i32,
        pointer_y: i32,
        hovered_target: Option<DropTarget>,
    },
    Completed {
        payload: DragPayload,
        target: PathBuf,
    },
    Cancelled,
}

impl DragDropState {
    /// Returns the currently hovered drop target path, if any.
    pub fn hovered_target_path(&self) -> Option<&Path> {
        match self {
            Self::Dragging {
                hovered_target: Some(target),
                ..
            } => Some(target.path()),
            _ => None,
        }
    }
}

fn default_show_preview() -> bool {
    true
}

/// Complete state of the Folio-inspired Krate file manager UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileManagerState {
    tabs: Vec<FileTab>,
    active_tab: usize,
    next_tab_id: u64,
    pub tree: DirectoryTree,
    pub address_bar: AddressBarState,
    pub drag_state: DragDropState,
    #[serde(default = "default_show_preview")]
    pub show_preview: bool,
}

impl FileManagerState {
    /// Creates a new `FileManagerState` with a single tab at `initial_path`.
    pub fn new(initial_path: impl Into<PathBuf>) -> Self {
        let initial_path = initial_path.into();
        let tab = FileTab::new(1, initial_path.clone());
        let root_name = tab_title_for_path(&initial_path);
        let tree = DirectoryTree::new(vec![TreeNode::new(root_name, initial_path.clone(), false)]);
        let address_bar = AddressBarState::from_path(&initial_path);
        Self {
            tabs: vec![tab],
            active_tab: 0,
            next_tab_id: 2,
            tree,
            address_bar,
            drag_state: DragDropState::Idle,
            show_preview: true,
        }
    }

    /// Creates a `FileManagerState` populated from the real filesystem at `initial_path`.
    pub fn from_filesystem(initial_path: impl AsRef<Path>) -> Result<Self> {
        let path = initial_path.as_ref().to_path_buf();
        let mut state = Self::new(&path);
        state.tree = DirectoryTree::from_filesystem(&path)?;
        state.tabs[0].reload_from_filesystem()?;
        Ok(state)
    }

    /// Returns all open tabs.
    pub fn tabs(&self) -> &[FileTab] {
        &self.tabs
    }

    /// Returns the index of the currently active tab.
    pub fn active_tab_index(&self) -> usize {
        self.active_tab
    }

    /// Returns a reference to the active [`FileTab`].
    pub fn active_tab(&self) -> &FileTab {
        &self.tabs[self.active_tab]
    }

    /// Returns a mutable reference to the active [`FileTab`].
    pub fn active_tab_mut(&mut self) -> &mut FileTab {
        &mut self.tabs[self.active_tab]
    }

    /// Opens a new tab at `path`, makes it active, and returns its tab ID.
    pub fn open_tab(&mut self, path: impl Into<PathBuf>) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let path = path.into();
        let tab = FileTab::new(id, path.clone());
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
        self.address_bar.set_path(&path);
        id
    }

    /// Switches active tab by index. Returns `false` if `index` is out of bounds.
    pub fn switch_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        self.active_tab = index;
        let path = self.tabs[self.active_tab].current_path.clone();
        self.address_bar.set_path(&path);
        true
    }

    /// Switches active tab by `tab_id`. Returns `false` if no matching tab exists.
    pub fn switch_tab_by_id(&mut self, tab_id: u64) -> bool {
        let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        self.switch_tab(index)
    }

    /// Closes the tab at `index` unless it is the last remaining tab.
    pub fn close_tab(&mut self, index: usize) -> bool {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        let path = self.tabs[self.active_tab].current_path.clone();
        self.address_bar.set_path(&path);
        true
    }

    /// Executes a toolbar action on the active tab.
    pub fn trigger_toolbar(&mut self, action: ToolbarAction) {
        let changed = match action {
            ToolbarAction::Back => self.tabs[self.active_tab].go_back(),
            ToolbarAction::Forward => self.tabs[self.active_tab].go_forward(),
            ToolbarAction::Up => self.tabs[self.active_tab].go_up(),
            ToolbarAction::Reload => {
                let _ = self.tabs[self.active_tab].reload_from_filesystem();
                false
            }
            ToolbarAction::ToggleViewMode => {
                let tab = &mut self.tabs[self.active_tab];
                tab.view_mode = match tab.view_mode {
                    ViewMode::IconGrid => ViewMode::DetailList,
                    ViewMode::DetailList => ViewMode::Columns,
                    ViewMode::Columns => ViewMode::IconGrid,
                };
                false
            }
            ToolbarAction::TogglePreview => {
                self.show_preview = !self.show_preview;
                false
            }
        };
        if changed {
            let path = self.tabs[self.active_tab].current_path.clone();
            self.address_bar.set_path(&path);
        }
    }

    /// Navigates the active tab to `path` and updates the address bar.
    pub fn navigate_active_tab(&mut self, path: impl Into<PathBuf>) {
        let path = path.into();
        self.tabs[self.active_tab].navigate_to(path.clone());
        self.address_bar.set_path(&path);
    }

    /// Starts a drag-and-drop operation with `sources` and `action` at `(pointer_x, pointer_y)`.
    pub fn start_drag(
        &mut self,
        sources: Vec<PathBuf>,
        action: DragAction,
        pointer_x: i32,
        pointer_y: i32,
    ) {
        if sources.is_empty() {
            return;
        }
        let payload = DragPayload::new(sources, action);
        self.drag_state = DragDropState::Dragging {
            payload,
            pointer_x,
            pointer_y,
            hovered_target: None,
        };
    }

    /// Updates pointer coordinates during a drag and hit-tests valid drop targets in `layout`.
    pub fn update_drag(&mut self, pointer_x: i32, pointer_y: i32, layout: &FileManagerLayout) {
        let DragDropState::Dragging {
            payload,
            pointer_x: px,
            pointer_y: py,
            hovered_target,
        } = &mut self.drag_state
        else {
            return;
        };

        *px = pointer_x;
        *py = pointer_y;
        *hovered_target = hit_test_drop_target(pointer_x, pointer_y, layout, &payload.sources);
    }

    /// Completes the drag-and-drop gesture if hovering over a valid target, or cancels it.
    pub fn complete_drop(&mut self) -> Option<(DragPayload, PathBuf)> {
        let current = std::mem::take(&mut self.drag_state);
        match current {
            DragDropState::Dragging {
                payload,
                hovered_target: Some(target),
                ..
            } => {
                let target_path = target.path().to_path_buf();
                self.drag_state = DragDropState::Completed {
                    payload: payload.clone(),
                    target: target_path.clone(),
                };
                Some((payload, target_path))
            }
            DragDropState::Dragging { .. } => {
                self.drag_state = DragDropState::Cancelled;
                None
            }
            other => {
                self.drag_state = other;
                None
            }
        }
    }

    /// Cancels an active drag-and-drop gesture.
    pub fn cancel_drag(&mut self) {
        if matches!(self.drag_state, DragDropState::Dragging { .. }) {
            self.drag_state = DragDropState::Cancelled;
        }
    }
}

fn hit_test_drop_target(
    x: i32,
    y: i32,
    layout: &FileManagerLayout,
    sources: &[PathBuf],
) -> Option<DropTarget> {
    for row in &layout.tree_rows {
        if rect_contains(row.bounds, x, y) && !sources.iter().any(|s| s == &row.path) {
            return Some(DropTarget::TreeFolder(row.path.clone()));
        }
    }
    for cell in &layout.item_cells {
        if cell.is_dir
            && rect_contains(cell.bounds, x, y)
            && !sources.iter().any(|s| s == &cell.path)
        {
            return Some(DropTarget::GridFolder(cell.path.clone()));
        }
    }
    for (path, _, rect) in &layout.breadcrumb_rects {
        if rect_contains(*rect, x, y) && !sources.iter().any(|s| s == path) {
            return Some(DropTarget::Breadcrumb(path.clone()));
        }
    }
    None
}

fn rect_contains(rect: RenderRect, x: i32, y: i32) -> bool {
    x >= rect.x && y >= rect.y && x < rect.x + rect.width as i32 && y < rect.y + rect.height as i32
}

/// Physical-pixel layout geometry for a directory tree row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRowLayout {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub expanded: bool,
    pub has_children: bool,
    pub bounds: RenderRect,
    pub toggle_rect: RenderRect,
}

/// Physical-pixel layout geometry for a file/directory item in the right pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemCellLayout {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub icon_id: String,
    pub size_label: String,
    pub bounds: RenderRect,
    pub icon_rect: RenderRect,
    pub label_rect: RenderRect,
}

/// Complete physical-pixel layout for the Folio-inspired Krate file manager.
#[derive(Debug, Clone, PartialEq)]
pub struct FileManagerLayout {
    pub window_bounds: RenderRect,
    pub toolbar_bounds: RenderRect,
    pub toolbar_buttons: Vec<(ToolbarAction, RenderRect)>,
    pub address_bar_bounds: RenderRect,
    pub breadcrumb_rects: Vec<(PathBuf, String, RenderRect)>,
    pub path_input_rect: RenderRect,
    pub tab_bar_bounds: RenderRect,
    pub tab_rects: Vec<(u64, RenderRect)>,
    pub body_bounds: RenderRect,
    pub left_pane_bounds: RenderRect,
    pub splitter_bounds: RenderRect,
    pub right_pane_bounds: RenderRect,
    pub preview_pane_bounds: Option<RenderRect>,
    pub place_rows: Vec<TreeRowLayout>,
    pub tree_rows: Vec<TreeRowLayout>,
    pub item_cells: Vec<ItemCellLayout>,
}

/// Computes physical-pixel layout geometry from `state`, `manifest`, and `ctx`.
///
/// All dimensions are derived from [`ScaledMetrics::from_manifest`] and `ctx.scale_factor`
/// with zero hardcoded colors, fonts, or radii.
pub fn compute_layout(
    state: &FileManagerState,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
) -> FileManagerLayout {
    let metrics = ScaledMetrics::from_manifest(manifest, ctx);
    let pad = metrics.padding.round().max(1.0) as i32;
    let pad_u = pad as u32;
    let total_w = ctx.physical_width.max(1);
    let total_h = ctx.physical_height.max(1);

    let window_bounds = RenderRect {
        x: 0,
        y: 0,
        width: total_w,
        height: total_h,
    };

    // 1. Top toolbar
    let toolbar_h = metrics.panel_height.round().max(1.0) as u32;
    let toolbar_bounds = RenderRect {
        x: 0,
        y: 0,
        width: total_w,
        height: toolbar_h.min(total_h),
    };
    let actions = [
        ToolbarAction::Back,
        ToolbarAction::Forward,
        ToolbarAction::Up,
        ToolbarAction::Reload,
        ToolbarAction::ToggleViewMode,
        ToolbarAction::TogglePreview,
    ];
    let btn_h = toolbar_bounds.height.saturating_sub(pad_u).max(1);
    let btn_w = (metrics.icon_medium * 3.0).round().max(metrics.icon_medium) as u32;
    let mut toolbar_buttons = Vec::with_capacity(actions.len());
    let mut bx = pad;
    let by = (toolbar_bounds.height.saturating_sub(btn_h) / 2) as i32;
    for action in actions {
        toolbar_buttons.push((
            action,
            RenderRect {
                x: bx,
                y: by,
                width: btn_w,
                height: btn_h,
            },
        ));
        bx += btn_w as i32 + pad;
    }

    // 2. Address bar (breadcrumbs on left, path input on right)
    let addr_y = toolbar_bounds.height as i32;
    let addr_h = (metrics.titlebar_height + metrics.padding * 0.5)
        .round()
        .max(1.0) as u32;
    let address_bar_bounds = RenderRect {
        x: 0,
        y: addr_y,
        width: total_w,
        height: addr_h.min(total_h.saturating_sub(addr_y as u32)).max(1),
    };
    let mut breadcrumb_rects = Vec::new();
    let mut cx = pad;
    let cy = address_bar_bounds.y + (pad / 2);
    let ch = address_bar_bounds.height.saturating_sub(pad_u).max(1);
    let max_crumbs_w = (total_w / 2) as i32;
    for (label, path) in &state.address_bar.breadcrumbs {
        let est_w = ((label.chars().count().max(1) as f32) * metrics.base_font_px * 0.65
            + metrics.padding * 2.0)
            .round() as u32;
        if cx + est_w as i32 > max_crumbs_w && !breadcrumb_rects.is_empty() {
            break;
        }
        breadcrumb_rects.push((
            path.clone(),
            label.clone(),
            RenderRect {
                x: cx,
                y: cy,
                width: est_w,
                height: ch,
            },
        ));
        cx += est_w as i32 + (pad / 2).max(1);
    }
    let path_input_x = cx.max(pad);
    let path_input_rect = RenderRect {
        x: path_input_x,
        y: cy,
        width: total_w.saturating_sub(path_input_x as u32 + pad_u).max(1),
        height: ch,
    };

    // 3. Tab bar
    let tab_y = address_bar_bounds.y + address_bar_bounds.height as i32;
    let tab_h = metrics.titlebar_height.round().max(1.0) as u32;
    let tab_bar_bounds = RenderRect {
        x: 0,
        y: tab_y,
        width: total_w,
        height: tab_h.min(total_h.saturating_sub(tab_y as u32)).max(1),
    };
    let tab_count = state.tabs().len().max(1) as u32;
    let max_tab_w = (metrics.icon_large * 5.0).round() as u32;
    let avail_tab_w = total_w.saturating_sub(pad_u * 2);
    let tab_w = (avail_tab_w / tab_count)
        .min(max_tab_w)
        .max(metrics.icon_large as u32);
    let mut tab_rects = Vec::with_capacity(state.tabs().len());
    let mut tx = pad;
    for tab in state.tabs() {
        tab_rects.push((
            tab.id,
            RenderRect {
                x: tx,
                y: tab_bar_bounds.y + (pad / 2).min(2),
                width: tab_w,
                height: tab_bar_bounds.height.saturating_sub(pad_u / 2).max(1),
            },
        ));
        tx += tab_w as i32 + (pad / 2).max(1);
    }

    // 4. Folio 3-pane Flexbox body powered by `wayflex` (Sidebar + Splitter + Canvas + Preview)
    let body_y = tab_bar_bounds.y + tab_bar_bounds.height as i32;
    let body_h = total_h.saturating_sub(body_y as u32).max(1);
    let body_bounds = RenderRect {
        x: 0,
        y: body_y,
        width: total_w,
        height: body_h,
    };

    let scale = ctx.scale_factor.max(0.5);
    let body_logical_w = (total_w as f32 / scale).max(1.0);
    let body_logical_h = (body_h as f32 / scale).max(1.0);
    let splitter_logical_w = (metrics.border_width.max(2.0 * scale) / scale).max(2.0);
    let left_min_logical = ((metrics.icon_large * 4.5) / scale).max(180.0);
    let show_preview_pane = state.show_preview && (body_logical_w - left_min_logical) >= 600.0;

    use theme_engine::wayflex::prelude as wf;
    let mut body_row: wf::Node = wf::row().tw("w-full h-full overflow-hidden").children([
        wf::col().id("krate.left").style(wf::FlexStyle {
            width: wf::Dim::Percent(0.25),
            min_width: wf::Dim::Px(left_min_logical),
            max_width: wf::Dim::Percent(0.50),
            height: wf::Dim::Percent(1.0),
            flex_shrink: 0.0,
            ..Default::default()
        }),
        wf::div()
            .id("krate.splitter")
            .tw("shrink-0 h-full")
            .w(wf::Dim::Px(splitter_logical_w)),
        wf::col().id("krate.center").tw("flex-1 min-w-0 h-full"),
    ]);
    if show_preview_pane {
        body_row = body_row.child(
            wf::col()
                .id("krate.preview")
                .tw("w-[22%] min-w-[200px] max-w-[270px] shrink-0 h-full"),
        );
    }

    let body_wf = wf::compute_layout(&body_row, body_logical_w, body_logical_h, scale);
    let offset_rect = |id: &str| -> RenderRect {
        let mut r = theme_engine::wayflex_ui::physical_to_render_rect(
            body_wf.physical_rect(body_wf.find_by_id(id).expect("krate wayflex pane").rect),
        );
        r.y += body_y;
        r
    };
    let left_pane_bounds = offset_rect("krate.left");
    let splitter_bounds = offset_rect("krate.splitter");
    let right_pane_bounds = offset_rect("krate.center");
    let preview_pane_bounds = if show_preview_pane {
        Some(offset_rect("krate.preview"))
    } else {
        None
    };

    // 5. Left pane Folio Favorites + directory tree rows
    let row_h = (metrics.icon_small.max(metrics.base_font_px) + metrics.padding)
        .round()
        .max(1.0) as u32;
    let indent_step = metrics.icon_small.round().max(1.0) as i32;
    let mut place_rows = Vec::new();
    let mut ry = left_pane_bounds.y + pad + ctx.scale_px_rounded(18.0) as i32;
    let places = folio_favorite_places();
    let toggle_size = metrics.icon_small.round().max(1.0) as u32;
    for (label, path) in places {
        if ry + row_h as i32 > left_pane_bounds.y + (left_pane_bounds.height as i32 / 2) {
            break;
        }
        let row_rect = RenderRect {
            x: left_pane_bounds.x + pad / 2,
            y: ry,
            width: left_pane_bounds.width.saturating_sub(pad_u).max(1),
            height: row_h,
        };
        let icon_rect = RenderRect {
            x: left_pane_bounds.x + pad,
            y: ry + ((row_h.saturating_sub(toggle_size)) / 2) as i32,
            width: toggle_size,
            height: toggle_size,
        };
        place_rows.push(TreeRowLayout {
            path,
            name: label,
            depth: 0,
            expanded: false,
            has_children: false,
            bounds: row_rect,
            toggle_rect: icon_rect,
        });
        ry += row_h as i32;
    }

    ry += ctx.scale_px_rounded(22.0) as i32;
    let mut tree_rows = Vec::new();
    for node in state.tree.visible_nodes() {
        if ry + row_h as i32 > left_pane_bounds.y + left_pane_bounds.height as i32 {
            break;
        }
        let indent = (node.depth as i32) * indent_step;
        let row_rect = RenderRect {
            x: left_pane_bounds.x + pad / 2,
            y: ry,
            width: left_pane_bounds.width.saturating_sub(pad_u).max(1),
            height: row_h,
        };
        let toggle_rect = RenderRect {
            x: left_pane_bounds.x + pad + indent,
            y: ry + ((row_h.saturating_sub(toggle_size)) / 2) as i32,
            width: toggle_size,
            height: toggle_size,
        };
        tree_rows.push(TreeRowLayout {
            path: node.path,
            name: node.name,
            depth: node.depth,
            expanded: node.expanded,
            has_children: node.has_children,
            bounds: row_rect,
            toggle_rect,
        });
        ry += row_h as i32;
    }

    // 6. Right pane item cells (IconGrid vs DetailList)
    let active_tab = state.active_tab();
    let mut item_cells = Vec::new();
    match active_tab.view_mode {
        ViewMode::IconGrid => {
            let icon_sz = metrics.icon_large.round().max(1.0) as u32;
            let cell_w = (metrics.icon_large * 2.5 + metrics.padding * 2.0)
                .round()
                .max(icon_sz as f32) as u32;
            let cell_h = (metrics.icon_large + metrics.base_font_px * 2.0 + metrics.padding * 2.0)
                .round()
                .max(icon_sz as f32) as u32;
            let avail_w = right_pane_bounds.width.saturating_sub(pad_u).max(cell_w);
            let cols = (avail_w / (cell_w + pad_u).max(1)).max(1);

            for (idx, item) in active_tab.entries.iter().enumerate() {
                let col = (idx as u32) % cols;
                let row = (idx as u32) / cols;
                let cx = right_pane_bounds.x + pad + (col * (cell_w + pad_u)) as i32;
                let cy = right_pane_bounds.y + pad + (row * (cell_h + pad_u)) as i32
                    - active_tab.scroll_offset;
                if cy + cell_h as i32 <= right_pane_bounds.y {
                    continue;
                }
                if cy >= right_pane_bounds.y + right_pane_bounds.height as i32 {
                    break;
                }
                let cell_rect = RenderRect {
                    x: cx,
                    y: cy,
                    width: cell_w,
                    height: cell_h,
                };
                let icon_rect = RenderRect {
                    x: cx + ((cell_w.saturating_sub(icon_sz)) / 2) as i32,
                    y: cy + (pad / 2),
                    width: icon_sz,
                    height: icon_sz,
                };
                let label_y = icon_rect.y + icon_sz as i32 + (pad / 2);
                let label_rect = RenderRect {
                    x: cx + (pad / 2),
                    y: label_y,
                    width: cell_w.saturating_sub(pad_u).max(1),
                    height: cell_h
                        .saturating_sub((label_y - cy) as u32 + (pad_u / 2))
                        .max(1),
                };
                item_cells.push(ItemCellLayout {
                    path: item.path.clone(),
                    name: item.name.clone(),
                    is_dir: item.is_dir,
                    icon_id: item.icon_id.clone(),
                    size_label: item.size_label(),
                    bounds: cell_rect,
                    icon_rect,
                    label_rect,
                });
            }
        }
        ViewMode::DetailList | ViewMode::Columns => {
            let icon_sz = metrics.icon_small.round().max(1.0) as u32;
            let list_row_h = (metrics.icon_small.max(metrics.base_font_px) + metrics.padding)
                .round()
                .max(1.0) as u32;
            let col_start_x = if active_tab.view_mode == ViewMode::Columns {
                right_pane_bounds.x + (right_pane_bounds.width as i32 / 3)
            } else {
                right_pane_bounds.x
            };
            let col_avail_w = if active_tab.view_mode == ViewMode::Columns {
                right_pane_bounds
                    .width
                    .saturating_sub(right_pane_bounds.width / 3)
            } else {
                right_pane_bounds.width
            };
            let row_w = col_avail_w.saturating_sub(pad_u * 2).max(1);
            let mut ly = right_pane_bounds.y + pad - active_tab.scroll_offset;
            for item in &active_tab.entries {
                if ly + list_row_h as i32 <= right_pane_bounds.y {
                    ly += list_row_h as i32;
                    continue;
                }
                if ly + list_row_h as i32 > right_pane_bounds.y + right_pane_bounds.height as i32 {
                    break;
                }
                let row_rect = RenderRect {
                    x: col_start_x + pad,
                    y: ly,
                    width: row_w,
                    height: list_row_h,
                };
                let icon_rect = RenderRect {
                    x: row_rect.x + (pad / 2),
                    y: ly + ((list_row_h.saturating_sub(icon_sz)) / 2) as i32,
                    width: icon_sz,
                    height: icon_sz,
                };
                let label_x = icon_rect.x + icon_sz as i32 + pad;
                let label_rect = RenderRect {
                    x: label_x,
                    y: ly,
                    width: row_w
                        .saturating_sub((label_x - row_rect.x) as u32 + pad_u)
                        .max(1),
                    height: list_row_h,
                };
                item_cells.push(ItemCellLayout {
                    path: item.path.clone(),
                    name: item.name.clone(),
                    is_dir: item.is_dir,
                    icon_id: item.icon_id.clone(),
                    size_label: item.size_label(),
                    bounds: row_rect,
                    icon_rect,
                    label_rect,
                });
                ly += list_row_h as i32;
            }
        }
    }

    FileManagerLayout {
        window_bounds,
        toolbar_bounds,
        toolbar_buttons,
        address_bar_bounds,
        breadcrumb_rects,
        path_input_rect,
        tab_bar_bounds,
        tab_rects,
        body_bounds,
        left_pane_bounds,
        splitter_bounds,
        right_pane_bounds,
        preview_pane_bounds,
        place_rows,
        tree_rows,
        item_cells,
    }
}

/// Offscreen renderer for the 2-pane Konqueror file manager using `theme-engine` and `cosmic-text`.
pub struct FileManagerRenderer {
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
}

impl FileManagerRenderer {
    /// Creates a new `FileManagerRenderer` for `manifest`.
    pub fn new(manifest: ThemeManifest) -> Self {
        let text_engine = TextEngine::from_manifest(&manifest);
        let renderer = VectorThemeRenderer::new(manifest);
        Self {
            renderer,
            text_engine,
        }
    }

    /// Creates a new `FileManagerRenderer` with a pre-populated [`IconCache`].
    pub fn with_icon_cache(manifest: ThemeManifest, icon_cache: IconCache) -> Self {
        let text_engine = TextEngine::from_manifest(&manifest);
        let renderer = VectorThemeRenderer::with_icon_cache(manifest, icon_cache);
        Self {
            renderer,
            text_engine,
        }
    }

    /// Returns the active [`ThemeManifest`].
    pub fn manifest(&self) -> &ThemeManifest {
        self.renderer.manifest()
    }

    /// Renders the entire 2-pane file manager UI into an offscreen physical-pixel `Pixmap`.
    pub fn render_offscreen(
        &mut self,
        state: &FileManagerState,
        ctx: &RenderContext,
    ) -> Result<Pixmap> {
        if ctx.physical_width == 0 || ctx.physical_height == 0 {
            bail!("render target dimensions must be positive");
        }

        let manifest = self.renderer.manifest().clone();
        let metrics = ScaledMetrics::from_manifest(&manifest, ctx);
        let layout = compute_layout(state, &manifest, ctx);

        let mut dst = Pixmap::new(ctx.physical_width, ctx.physical_height)
            .context("failed to allocate offscreen file manager pixmap")?;

        let surface_color = parse_hex_color(&manifest.colors.surface)?;
        let panel_color = parse_hex_color(&manifest.colors.panel)?;
        let accent_color = parse_hex_color(&manifest.colors.accent)?;
        let border_color = parse_hex_color(&manifest.colors.border)?;
        let highlight_color = parse_hex_color(&manifest.colors.highlight)?;
        let text_rgba = parse_text_rgba(&manifest)?;
        let hinting = manifest.text.hinting_mode;

        // 1. Window frame
        let frame_pix = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::WindowFrame { active: true },
            layout.window_bounds,
        )?;
        composite_pixmap(&mut dst, &frame_pix, 0, 0);

        // 2. Top toolbar (Folio Aero sapphire glass / Metro flat header)
        let is_metro = manifest.preset.eq_ignore_ascii_case("metro");
        let tb = layout.toolbar_bounds;
        if is_metro {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                tb.x as f32,
                tb.y as f32,
                tb.width as f32,
                tb.height as f32,
                0.0,
                tiny_skia::Color::from_rgba8(24, 24, 24, 255),
                tiny_skia::Color::from_rgba8(20, 20, 20, 255),
                None,
            );
        } else {
            theme_engine::aero_kit::draw_aero_frame(
                &mut dst,
                tb.x as f32,
                tb.y as f32,
                tb.width as f32,
                tb.height as f32,
                0.0,
                tiny_skia::Color::from_rgba8(24, 62, 104, 246),
                tiny_skia::Color::from_rgba8(14, 38, 68, 250),
                ctx.scale_factor,
                56,
            );
        }

        for (action, rect) in &layout.toolbar_buttons {
            let label = match action {
                ToolbarAction::ToggleViewMode => match state.active_tab().view_mode {
                    ViewMode::IconGrid => "⊞ Grid",
                    ViewMode::DetailList => "☰ List",
                    ViewMode::Columns => "⫴ Cols",
                },
                ToolbarAction::TogglePreview => {
                    if state.show_preview {
                        "ⓘ Preview"
                    } else {
                        "ⓘ Hidden"
                    }
                }
                _ => action.label(),
            };
            let is_active = (*action == ToolbarAction::TogglePreview && state.show_preview)
                || (*action == ToolbarAction::ToggleViewMode);
            if is_metro {
                fill_rounded_rect(
                    &mut dst,
                    *rect,
                    if is_active {
                        accent_color
                    } else {
                        tiny_skia::Color::from_rgba8(44, 44, 44, 255)
                    },
                    0.0,
                );
            } else if is_active {
                theme_engine::aero_kit::draw_aero_bevel_button(
                    &mut dst,
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                    5.0 * ctx.scale_factor,
                    tiny_skia::Color::from_rgba8(66, 178, 248, 238),
                    tiny_skia::Color::from_rgba8(20, 112, 198, 242),
                    tiny_skia::Color::from_rgba8(152, 224, 255, 220),
                    ctx.scale_factor,
                );
            } else {
                theme_engine::aero_kit::draw_aero_bevel_button(
                    &mut dst,
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                    5.0 * ctx.scale_factor,
                    tiny_skia::Color::from_rgba8(54, 102, 152, 200),
                    tiny_skia::Color::from_rgba8(26, 62, 104, 210),
                    tiny_skia::Color::from_rgba8(136, 196, 242, 150),
                    ctx.scale_factor,
                );
            }
            let raster = self.text_engine.rasterize_text(
                &ellipsize_text(
                    label,
                    rect.width.saturating_sub(6).max(16),
                    ctx.scale_factor,
                ),
                ctx.scale_factor * 0.92,
                hinting,
                [244, 250, 255, 255],
            );
            composite_centered_text(&mut dst, &raster, *rect);
        }

        // 3. Address bar (breadcrumbs + path input)
        fill_rounded_rect(&mut dst, layout.address_bar_bounds, panel_color, 0.0);
        stroke_rect_outline(
            &mut dst,
            layout.address_bar_bounds,
            border_color,
            metrics.border_width.max(1.0),
            0.0,
        );

        let hovered_drop = state.drag_state.hovered_target_path();
        for (path, label, rect) in &layout.breadcrumb_rects {
            let is_drop_target = hovered_drop.is_some_and(|p| p == path);
            let bg = if is_drop_target {
                with_alpha(accent_color, 0.35)
            } else {
                with_alpha(highlight_color, 0.35)
            };
            fill_rounded_rect(&mut dst, *rect, bg, metrics.corner_radius);
            if is_drop_target {
                stroke_rect_outline(
                    &mut dst,
                    *rect,
                    accent_color,
                    metrics.border_width.max(1.0),
                    metrics.corner_radius,
                );
            }
            let raster =
                self.text_engine
                    .rasterize_text(label, ctx.scale_factor, hinting, text_rgba);
            composite_centered_text(&mut dst, &raster, *rect);
        }

        fill_rounded_rect(
            &mut dst,
            layout.path_input_rect,
            surface_color,
            metrics.corner_radius,
        );
        stroke_rect_outline(
            &mut dst,
            layout.path_input_rect,
            if state.address_bar.editing {
                accent_color
            } else {
                border_color
            },
            metrics.border_width.max(1.0),
            metrics.corner_radius,
        );
        let input_raster = self.text_engine.rasterize_text(
            &state.address_bar.input_text,
            ctx.scale_factor,
            hinting,
            text_rgba,
        );
        composite_left_text(
            &mut dst,
            &input_raster,
            layout.path_input_rect,
            metrics.padding.round() as i32,
        );

        // 4. Tab bar
        fill_rounded_rect(&mut dst, layout.tab_bar_bounds, panel_color, 0.0);
        let active_id = state.active_tab().id;
        for (tab_id, rect) in &layout.tab_rects {
            let is_active = *tab_id == active_id;
            let tab_title = state
                .tabs()
                .iter()
                .find(|t| t.id == *tab_id)
                .map(|t| t.title.as_str())
                .unwrap_or("");
            let btn_pix = self.renderer.render_widget_to_pixmap(
                ctx,
                SemanticWidget::Button {
                    label: tab_title.to_string(),
                    pressed: is_active,
                    hovered: false,
                    focused: is_active,
                },
                *rect,
            )?;
            composite_pixmap(&mut dst, &btn_pix, rect.x, rect.y);
            if is_active {
                stroke_rect_outline(
                    &mut dst,
                    *rect,
                    accent_color,
                    metrics.border_width.max(1.0),
                    metrics.corner_radius,
                );
            }
            let raster =
                self.text_engine
                    .rasterize_text(tab_title, ctx.scale_factor, hinting, text_rgba);
            composite_centered_text(&mut dst, &raster, *rect);
        }

        // 5. Left pane: Folio-style translucent Aero/Metro sidebar
        let is_metro = manifest.preset.eq_ignore_ascii_case("metro");
        let lp = layout.left_pane_bounds;
        if is_metro {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                lp.x as f32,
                lp.y as f32,
                lp.width as f32,
                lp.height as f32,
                0.0,
                tiny_skia::Color::from_rgba8(32, 32, 32, 255),
                tiny_skia::Color::from_rgba8(24, 24, 24, 255),
                None,
            );
        } else {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                lp.x as f32,
                lp.y as f32,
                lp.width as f32,
                lp.height as f32,
                0.0,
                tiny_skia::Color::from_rgba8(232, 244, 254, 252),
                tiny_skia::Color::from_rgba8(210, 232, 250, 252),
                None,
            );
        }

        let active_path = &state.active_tab().current_path;
        let sidebar_text_rgba = if is_metro {
            [240, 246, 252, 255]
        } else {
            [18, 42, 68, 255]
        };
        let section_label_rgba = if is_metro {
            [156, 174, 194, 255]
        } else {
            [68, 104, 138, 255]
        };
        let fav_hdr = self.text_engine.rasterize_text(
            "FAVORITES",
            ctx.scale_factor * 0.78,
            hinting,
            section_label_rgba,
        );
        composite_left_text(
            &mut dst,
            &fav_hdr,
            RenderRect {
                x: lp.x + ctx.scale_px_rounded(10.0) as i32,
                y: lp.y + ctx.scale_px_rounded(6.0) as i32,
                width: lp.width.saturating_sub(16).max(16),
                height: ctx.scale_px_rounded(16.0),
            },
            0,
        );
        for row in &layout.place_rows {
            let is_selected = &row.path == active_path;
            if is_selected {
                if is_metro {
                    fill_rounded_rect(&mut dst, row.bounds, accent_color, 0.0);
                } else {
                    theme_engine::aero_kit::draw_aero_bevel_button(
                        &mut dst,
                        row.bounds.x as f32,
                        row.bounds.y as f32,
                        row.bounds.width as f32,
                        row.bounds.height as f32,
                        5.0 * ctx.scale_factor,
                        tiny_skia::Color::from_rgba8(186, 226, 255, 240),
                        tiny_skia::Color::from_rgba8(122, 194, 246, 235),
                        tiny_skia::Color::from_rgba8(70, 148, 210, 210),
                        ctx.scale_factor,
                    );
                }
            }
            let glyph = glyph_for_entry_name(&row.name, true);
            theme_engine::aero_kit::draw_icon_glyph(
                &mut dst,
                glyph,
                row.toggle_rect.x as f32,
                row.toggle_rect.y as f32,
                row.toggle_rect.width.max(12),
            );
            let text_x = row.toggle_rect.x
                + row.toggle_rect.width as i32
                + (metrics.padding * 0.5).round() as i32;
            let avail_w = row
                .bounds
                .width
                .saturating_sub((text_x - row.bounds.x) as u32 + 6)
                .max(16);
            let raster = self.text_engine.rasterize_text(
                &ellipsize_text(&row.name, avail_w, ctx.scale_factor),
                ctx.scale_factor,
                hinting,
                if is_selected && is_metro {
                    [255, 255, 255, 255]
                } else {
                    sidebar_text_rgba
                },
            );
            composite_left_text(
                &mut dst,
                &raster,
                RenderRect {
                    x: text_x,
                    y: row.bounds.y,
                    width: avail_w,
                    height: row.bounds.height,
                },
                0,
            );
        }
        if let Some(first_tree) = layout.tree_rows.first() {
            let folder_hdr = self.text_engine.rasterize_text(
                "FOLDERS",
                ctx.scale_factor * 0.78,
                hinting,
                section_label_rgba,
            );
            composite_left_text(
                &mut dst,
                &folder_hdr,
                RenderRect {
                    x: lp.x + ctx.scale_px_rounded(10.0) as i32,
                    y: (first_tree.bounds.y - ctx.scale_px_rounded(18.0) as i32).max(lp.y),
                    width: lp.width.saturating_sub(16).max(16),
                    height: ctx.scale_px_rounded(16.0),
                },
                0,
            );
        }
        for row in &layout.tree_rows {
            let is_selected = &row.path == active_path;
            let is_drop = hovered_drop.is_some_and(|p| p == row.path);
            if is_selected || is_drop {
                if is_metro {
                    fill_rounded_rect(&mut dst, row.bounds, accent_color, 0.0);
                } else {
                    theme_engine::aero_kit::draw_aero_bevel_button(
                        &mut dst,
                        row.bounds.x as f32,
                        row.bounds.y as f32,
                        row.bounds.width as f32,
                        row.bounds.height as f32,
                        5.0 * ctx.scale_factor,
                        tiny_skia::Color::from_rgba8(186, 226, 255, 240),
                        tiny_skia::Color::from_rgba8(122, 194, 246, 235),
                        tiny_skia::Color::from_rgba8(70, 148, 210, 210),
                        ctx.scale_factor,
                    );
                }
            }

            let sidebar_glyph = glyph_for_entry_name(&row.name, true);
            theme_engine::aero_kit::draw_icon_glyph(
                &mut dst,
                sidebar_glyph,
                row.toggle_rect.x as f32,
                row.toggle_rect.y as f32,
                row.toggle_rect.width.max(12),
            );

            let prefix = if row.has_children {
                if row.expanded { "▾ " } else { "▸ " }
            } else {
                ""
            };
            let text_x = row.toggle_rect.x
                + row.toggle_rect.width as i32
                + (metrics.padding * 0.5).round() as i32;
            let avail_w = row
                .bounds
                .width
                .saturating_sub((text_x - row.bounds.x) as u32 + 6)
                .max(16);
            let label = ellipsize_text(&format!("{prefix}{}", row.name), avail_w, ctx.scale_factor);
            let raster = self.text_engine.rasterize_text(
                &label,
                ctx.scale_factor,
                hinting,
                if is_selected && is_metro {
                    [255, 255, 255, 255]
                } else {
                    sidebar_text_rgba
                },
            );
            let text_rect = RenderRect {
                x: text_x,
                y: row.bounds.y,
                width: avail_w,
                height: row.bounds.height,
            };
            composite_left_text(&mut dst, &raster, text_rect, 0);
        }

        // 6. Splitter
        let sep_pix = self.renderer.render_widget_to_pixmap(
            ctx,
            SemanticWidget::Separator,
            layout.splitter_bounds,
        )?;
        composite_pixmap(
            &mut dst,
            &sep_pix,
            layout.splitter_bounds.x,
            layout.splitter_bounds.y,
        );

        // 7. Right pane: Icon Grid / Detail List / Miller Columns (or illustrated empty state)
        fill_rounded_rect(&mut dst, layout.right_pane_bounds, surface_color, 0.0);
        if state.active_tab().view_mode == ViewMode::Columns {
            let col1_w = layout.right_pane_bounds.width / 3;
            let col1 = RenderRect {
                x: layout.right_pane_bounds.x,
                y: layout.right_pane_bounds.y,
                width: col1_w,
                height: layout.right_pane_bounds.height,
            };
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                col1.x as f32,
                col1.y as f32,
                col1.width as f32,
                col1.height as f32,
                0.0,
                if is_metro {
                    tiny_skia::Color::from_rgba8(28, 28, 28, 255)
                } else {
                    tiny_skia::Color::from_rgba8(240, 248, 255, 255)
                },
                if is_metro {
                    tiny_skia::Color::from_rgba8(24, 24, 24, 255)
                } else {
                    tiny_skia::Color::from_rgba8(230, 242, 252, 255)
                },
                Some((border_color, 1.0)),
            );
            if let Some(parent) = state.active_tab().current_path.parent()
                && let Ok(parent_items) = read_dir_items(parent)
            {
                let mut py = col1.y + ctx.scale_px_rounded(8.0) as i32;
                let pr_h = ctx.scale_px_rounded(24.0) as i32;
                for p_item in parent_items.iter().take(24) {
                    if py + pr_h > col1.y + col1.height as i32 - ctx.scale_px_rounded(32.0) as i32 {
                        break;
                    }
                    let is_curr = p_item.path == state.active_tab().current_path;
                    let r_rect = RenderRect {
                        x: col1.x + 4,
                        y: py,
                        width: col1.width.saturating_sub(8).max(16),
                        height: pr_h as u32,
                    };
                    if is_curr {
                        fill_rounded_rect(
                            &mut dst,
                            r_rect,
                            with_alpha(accent_color, 0.28),
                            if is_metro { 0.0 } else { 4.0 },
                        );
                    }
                    let lbl = ellipsize_text(
                        &p_item.name,
                        r_rect.width.saturating_sub(12).max(16),
                        ctx.scale_factor,
                    );
                    let r_txt = self.text_engine.rasterize_text(
                        &lbl,
                        ctx.scale_factor * 0.92,
                        hinting,
                        text_rgba,
                    );
                    composite_left_text(&mut dst, &r_txt, r_rect, 6);
                    py += pr_h + 2;
                }
            }
        }
        if layout.item_cells.is_empty() {
            render_empty_folder_state(
                &self.renderer,
                &mut self.text_engine,
                &mut dst,
                ctx,
                layout.right_pane_bounds,
                &metrics,
            )?;
        }
        let active_tab = state.active_tab();
        let status_h = ctx.scale_px_rounded(28.0);

        for cell in &layout.item_cells {
            if cell.bounds.y + cell.bounds.height as i32
                > layout.right_pane_bounds.y + layout.right_pane_bounds.height as i32
                    - status_h as i32
            {
                continue;
            }
            let is_selected = active_tab.selected_paths.iter().any(|p| p == &cell.path);
            let is_drop = cell.is_dir && hovered_drop.is_some_and(|p| p == cell.path);
            if is_selected || is_drop {
                if is_metro {
                    fill_rounded_rect(&mut dst, cell.bounds, accent_color, 0.0);
                } else {
                    theme_engine::aero_kit::draw_aero_bevel_button(
                        &mut dst,
                        cell.bounds.x as f32,
                        cell.bounds.y as f32,
                        cell.bounds.width as f32,
                        cell.bounds.height as f32,
                        6.0 * ctx.scale_factor,
                        tiny_skia::Color::from_rgba8(194, 232, 255, 228),
                        tiny_skia::Color::from_rgba8(136, 204, 248, 220),
                        tiny_skia::Color::from_rgba8(72, 150, 212, 225),
                        ctx.scale_factor,
                    );
                }
            }

            let glyph = glyph_for_entry_name(&cell.name, cell.is_dir);
            let icon_px = cell.icon_rect.width.min(cell.icon_rect.height).max(16);
            theme_engine::aero_kit::draw_icon_glyph(
                &mut dst,
                glyph,
                cell.icon_rect.x as f32 + (cell.icon_rect.width as f32 - icon_px as f32) * 0.5,
                cell.icon_rect.y as f32 + (cell.icon_rect.height as f32 - icon_px as f32) * 0.5,
                icon_px,
            );

            // KDS v1.1 Mandatory Text Truncation: never allow filenames to overlap adjacent cells.
            let max_label_w = match active_tab.view_mode {
                ViewMode::IconGrid => cell.bounds.width.saturating_sub(8).max(24),
                ViewMode::DetailList | ViewMode::Columns => cell
                    .label_rect
                    .width
                    .saturating_sub(ctx.scale_px_rounded(88.0))
                    .max(40),
            };
            let display_name = ellipsize_text(&cell.name, max_label_w, ctx.scale_factor);
            let label_color = if is_selected && is_metro {
                [255, 255, 255, 255]
            } else {
                text_rgba
            };
            let name_raster = self.text_engine.rasterize_text(
                &display_name,
                ctx.scale_factor,
                hinting,
                label_color,
            );
            match active_tab.view_mode {
                ViewMode::IconGrid => {
                    composite_centered_text(&mut dst, &name_raster, cell.label_rect);
                }
                ViewMode::DetailList | ViewMode::Columns => {
                    composite_left_text(&mut dst, &name_raster, cell.label_rect, 0);
                    let size_raster = self.text_engine.rasterize_text(
                        &cell.size_label,
                        ctx.scale_factor,
                        hinting,
                        label_color,
                    );
                    composite_right_text(
                        &mut dst,
                        &size_raster,
                        cell.label_rect,
                        metrics.padding.round() as i32,
                    );
                }
            }
        }

        // 7b. Folio-style bottom status bar across right pane.
        let status_rect = RenderRect {
            x: layout.right_pane_bounds.x,
            y: layout.right_pane_bounds.y
                + layout.right_pane_bounds.height.saturating_sub(status_h) as i32,
            width: layout.right_pane_bounds.width,
            height: status_h,
        };
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            &mut dst,
            status_rect.x as f32,
            status_rect.y as f32,
            status_rect.width as f32,
            status_rect.height as f32,
            0.0,
            if is_metro {
                tiny_skia::Color::from_rgba8(24, 24, 24, 255)
            } else {
                tiny_skia::Color::from_rgba8(232, 243, 252, 252)
            },
            if is_metro {
                tiny_skia::Color::from_rgba8(20, 20, 20, 255)
            } else {
                tiny_skia::Color::from_rgba8(214, 232, 248, 252)
            },
            Some((border_color, 1.0)),
        );
        let sel_count = active_tab.selected_paths.len();
        let mode_label = match active_tab.view_mode {
            ViewMode::IconGrid => "Grid",
            ViewMode::DetailList => "List",
            ViewMode::Columns => "Columns",
        };
        let status_text = format!(
            "{} items  •  {} selected  •  View: {}  •  Sort: Name ↑ (Folders first)",
            active_tab.entries.len(),
            sel_count,
            mode_label
        );
        let status_raster = self.text_engine.rasterize_text(
            &ellipsize_text(
                &status_text,
                status_rect.width.saturating_sub(24).max(40),
                ctx.scale_factor,
            ),
            ctx.scale_factor * 0.9,
            hinting,
            if is_metro {
                [210, 220, 232, 255]
            } else {
                [36, 62, 88, 255]
            },
        );
        composite_left_text(
            &mut dst,
            &status_raster,
            status_rect,
            ctx.scale_px_rounded(12.0) as i32,
        );

        // 7c. Folio Right-side Quick-Preview Inspector Pane (toggled via Space / Preview button)
        if let Some(pp) = layout.preview_pane_bounds {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                pp.x as f32,
                pp.y as f32,
                pp.width as f32,
                pp.height as f32,
                0.0,
                if is_metro {
                    tiny_skia::Color::from_rgba8(28, 28, 28, 255)
                } else {
                    tiny_skia::Color::from_rgba8(236, 246, 254, 252)
                },
                if is_metro {
                    tiny_skia::Color::from_rgba8(22, 22, 22, 255)
                } else {
                    tiny_skia::Color::from_rgba8(216, 234, 248, 252)
                },
                Some((border_color, 1.0)),
            );
            let pad_p = ctx.scale_px_rounded(14.0) as i32;
            let mut py = pp.y + pad_p;
            let inner_w = pp.width.saturating_sub((pad_p * 2) as u32).max(24);
            let hdr = self.text_engine.rasterize_text(
                "QUICK PREVIEW  (SPACE)",
                ctx.scale_factor * 0.78,
                hinting,
                section_label_rgba,
            );
            composite_left_text(
                &mut dst,
                &hdr,
                RenderRect {
                    x: pp.x + pad_p,
                    y: py,
                    width: inner_w,
                    height: ctx.scale_px_rounded(18.0),
                },
                0,
            );
            py += ctx.scale_px_rounded(28.0) as i32;

            let selected_item = active_tab
                .selected_paths
                .first()
                .and_then(|sp| active_tab.entries.iter().find(|e| &e.path == sp));

            let icon_box_h = ctx.scale_px_rounded(96.0);
            let icon_box = RenderRect {
                x: pp.x + pad_p,
                y: py,
                width: inner_w,
                height: icon_box_h,
            };
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut dst,
                icon_box.x as f32,
                icon_box.y as f32,
                icon_box.width as f32,
                icon_box.height as f32,
                if is_metro {
                    0.0
                } else {
                    8.0 * ctx.scale_factor
                },
                if is_metro {
                    tiny_skia::Color::from_rgba8(38, 38, 38, 255)
                } else {
                    tiny_skia::Color::from_rgba8(248, 252, 255, 240)
                },
                if is_metro {
                    tiny_skia::Color::from_rgba8(30, 30, 30, 255)
                } else {
                    tiny_skia::Color::from_rgba8(224, 240, 252, 240)
                },
                Some((border_color, 1.0)),
            );

            let (title_text, kind_text, size_text, glyph) = if let Some(item) = selected_item {
                let kind = if item.is_dir {
                    "Directory"
                } else {
                    match item
                        .path
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "png" | "jpg" | "jpeg" | "webp" | "svg" => "Image File",
                        "mp3" | "flac" | "ogg" | "wav" | "opus" => "Audio Track",
                        "rs" | "toml" | "json" | "md" | "txt" => "Text / Source",
                        _ => "File",
                    }
                };
                (
                    item.name.clone(),
                    kind.to_string(),
                    item.size_label(),
                    glyph_for_entry_name(&item.name, item.is_dir),
                )
            } else {
                let dirs = active_tab.entries.iter().filter(|e| e.is_dir).count();
                let files = active_tab.entries.len().saturating_sub(dirs);
                (
                    active_tab.title.clone(),
                    "Current Folder".to_string(),
                    format!("{dirs} folders • {files} files"),
                    glyph_for_entry_name(&active_tab.title, true),
                )
            };

            let big_px = ctx
                .scale_px_rounded(56.0)
                .min(icon_box_h.saturating_sub(16));
            theme_engine::aero_kit::draw_icon_glyph(
                &mut dst,
                glyph,
                icon_box.x as f32 + (icon_box.width as f32 - big_px as f32) * 0.5,
                icon_box.y as f32 + (icon_box.height as f32 - big_px as f32) * 0.5,
                big_px,
            );
            py += icon_box_h as i32 + ctx.scale_px_rounded(14.0) as i32;

            for (idx, line) in [&title_text, &kind_text, &size_text]
                .into_iter()
                .enumerate()
            {
                let clr = if idx == 0 {
                    sidebar_text_rgba
                } else {
                    section_label_rgba
                };
                let r = self.text_engine.rasterize_text(
                    &ellipsize_text(line, inner_w, ctx.scale_factor),
                    ctx.scale_factor * if idx == 0 { 1.02 } else { 0.9 },
                    hinting,
                    clr,
                );
                composite_left_text(
                    &mut dst,
                    &r,
                    RenderRect {
                        x: pp.x + pad_p,
                        y: py,
                        width: inner_w,
                        height: ctx.scale_px_rounded(22.0),
                    },
                    0,
                );
                py += ctx.scale_px_rounded(24.0) as i32;
            }
        }

        // 8. Drag ghost badge if actively dragging
        if let DragDropState::Dragging {
            payload,
            pointer_x,
            pointer_y,
            ..
        } = &state.drag_state
        {
            let badge_w = (metrics.icon_large * 4.0).round().max(48.0) as u32;
            let badge_h = (metrics.titlebar_height).round().max(18.0) as u32;
            let badge_rect = RenderRect {
                x: (*pointer_x).max(0),
                y: (*pointer_y).max(0),
                width: badge_w,
                height: badge_h,
            };
            fill_rounded_rect(
                &mut dst,
                badge_rect,
                with_alpha(accent_color, 0.82),
                metrics.corner_radius,
            );
            stroke_rect_outline(
                &mut dst,
                badge_rect,
                highlight_color,
                metrics.border_width.max(1.0),
                metrics.corner_radius,
            );
            let badge_raster = self.text_engine.rasterize_text(
                &payload.label,
                ctx.scale_factor,
                hinting,
                text_rgba,
            );
            composite_centered_text(&mut dst, &badge_raster, badge_rect);
        }

        Ok(dst)
    }
}

fn ellipsize_text(text: &str, max_width_px: u32, scale: f32) -> String {
    let char_px = (7.4 * scale.max(0.5)).max(4.5);
    let max_chars = ((max_width_px as f32) / char_px).floor().max(2.0) as usize;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= max_chars {
        text.to_string()
    } else if max_chars <= 2 {
        "…".to_string()
    } else {
        let mut out: String = chars[..max_chars - 1].iter().collect();
        out.push('…');
        out
    }
}

fn glyph_for_entry_name(name: &str, is_dir: bool) -> theme_engine::aero_kit::IconGlyph {
    use theme_engine::aero_kit::IconGlyph;
    let lower = name.to_ascii_lowercase();
    if is_dir {
        return match lower.as_str() {
            "home" | "pedryvo" => IconGlyph::Home,
            "documents" | "docs" => IconGlyph::Documents,
            "pictures" | "photos" | "images" => IconGlyph::Pictures,
            "music" | "audio" => IconGlyph::Music,
            _ => IconGlyph::Krate,
        };
    }
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".webp")
        || lower.ends_with(".svg")
    {
        IconGlyph::Pictures
    } else if lower.ends_with(".mp3")
        || lower.ends_with(".flac")
        || lower.ends_with(".wav")
        || lower.ends_with(".ogg")
    {
        IconGlyph::Kadenza
    } else if lower.ends_with(".sh") || lower.ends_with(".rs") || lower.ends_with(".toml") {
        IconGlyph::Terminal
    } else {
        IconGlyph::Documents
    }
}

/// Renders an illustrated empty-directory state (Crystal SVG `folder` icon + helpful message)
/// centered inside `bounds`.
pub fn render_empty_folder_state(
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    dst: &mut Pixmap,
    ctx: &RenderContext,
    bounds: RenderRect,
    metrics: &ScaledMetrics,
) -> Result<()> {
    if bounds.width == 0 || bounds.height == 0 {
        return Ok(());
    }

    let manifest = renderer.manifest();
    let text_rgba = parse_text_rgba(manifest)?;
    let surface_color = parse_hex_color(&manifest.colors.surface).with_context(|| {
        format!(
            "invalid manifest surface color '{}'",
            manifest.colors.surface
        )
    })?;
    let surf_u8 = surface_color.to_color_u8();
    let muted_rgba = [
        ((text_rgba[0] as f32 * 0.65) + (surf_u8.red() as f32 * 0.35)).round() as u8,
        ((text_rgba[1] as f32 * 0.65) + (surf_u8.green() as f32 * 0.35)).round() as u8,
        ((text_rgba[2] as f32 * 0.65) + (surf_u8.blue() as f32 * 0.35)).round() as u8,
        text_rgba[3],
    ];
    let hinting = manifest.text.hinting_mode;

    let icon_logical = manifest.metrics.icon_sizes.large.round().max(32.0) as u32;
    let icon_pix = if let Ok(mut cache) = renderer.icon_cache().lock() {
        cache
            .get_or_load_icon("folder", icon_logical, ctx.scale_factor)
            .ok()
    } else {
        None
    };

    let title_raster =
        text_engine.rasterize_text("This folder is empty", ctx.scale_factor, hinting, text_rgba);
    let hint_raster = text_engine.rasterize_text(
        "Drop files here or use New Folder to add items.",
        ctx.scale_factor,
        hinting,
        muted_rgba,
    );

    let pad = metrics.padding.round().max(6.0) as i32;
    let icon_h = icon_pix.as_ref().map(|p| p.height() as i32).unwrap_or(0);
    let total_h =
        icon_h + pad + title_raster.height as i32 + (pad / 2).max(2) + hint_raster.height as i32;
    let mut cursor_y = bounds.y + ((bounds.height as i32 - total_h) / 2).max(0);

    if let Some(icon) = icon_pix {
        let icon_x = bounds.x + ((bounds.width as i32 - icon.width() as i32) / 2).max(0);
        composite_pixmap(dst, &icon, icon_x, cursor_y);
        cursor_y += icon.height() as i32 + pad;
    }

    let title_rect = RenderRect {
        x: bounds.x + pad,
        y: cursor_y,
        width: bounds.width.saturating_sub((pad * 2).max(0) as u32).max(1),
        height: title_raster.height.max(1),
    };
    composite_centered_text(dst, &title_raster, title_rect);
    cursor_y += title_raster.height as i32 + (pad / 2).max(2);

    let hint_rect = RenderRect {
        x: bounds.x + pad,
        y: cursor_y,
        width: bounds.width.saturating_sub((pad * 2).max(0) as u32).max(1),
        height: hint_raster.height.max(1),
    };
    composite_centered_text(dst, &hint_raster, hint_rect);

    Ok(())
}

fn folio_favorite_places() -> Vec<(String, PathBuf)> {
    let mut places = Vec::new();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if home.is_dir() {
            places.push(("Home".to_string(), home.clone()));
        }
        for sub in ["Documents", "Downloads", "Pictures", "Music", "Videos"] {
            let candidate = home.join(sub);
            if candidate.is_dir() {
                places.push((sub.to_string(), candidate));
            }
        }
    }
    let root = PathBuf::from("/");
    if root.is_dir() {
        places.push(("Root (/)".to_string(), root));
    }
    places
}

fn parse_text_rgba(manifest: &ThemeManifest) -> Result<[u8; 4]> {
    let color = parse_hex_color(&manifest.colors.text)
        .with_context(|| format!("invalid manifest text color '{}'", manifest.colors.text))?;
    let c8 = color.to_color_u8();
    Ok([c8.red(), c8.green(), c8.blue(), c8.alpha()])
}

fn with_alpha(color: Color, alpha: f32) -> Color {
    Color::from_rgba(
        color.red(),
        color.green(),
        color.blue(),
        alpha.clamp(0.0, 1.0),
    )
    .unwrap_or(color)
}

fn build_rounded_rect(rect: RenderRect, radius: f32) -> Option<tiny_skia::Path> {
    let x = rect.x as f32;
    let y = rect.y as f32;
    let w = rect.width as f32;
    let h = rect.height as f32;
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.max(0.0).min(w * 0.5).min(h * 0.5);
    if r <= 0.01 {
        let rect = Rect::from_xywh(x, y, w, h)?;
        return Some(PathBuilder::from_rect(rect));
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

fn fill_rounded_rect(dst: &mut Pixmap, rect: RenderRect, color: Color, radius: f32) {
    let Some(path) = build_rounded_rect(rect, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    dst.fill_path(
        &path,
        &paint,
        FillRule::Winding,
        Transform::identity(),
        None,
    );
}

fn stroke_rect_outline(
    dst: &mut Pixmap,
    rect: RenderRect,
    color: Color,
    stroke_width: f32,
    radius: f32,
) {
    let Some(path) = build_rounded_rect(rect, radius) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_width.max(1.0),
        ..Stroke::default()
    };
    dst.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn composite_pixmap(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    dst.draw_pixmap(
        x,
        y,
        src.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

fn raster_to_pixmap(raster: &RasterizedText) -> Option<Pixmap> {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return None;
    }
    let mut text_pixmap = Pixmap::new(raster.width, raster.height)?;
    for (dst_px, src_px) in text_pixmap
        .pixels_mut()
        .iter_mut()
        .zip(raster.pixels.as_chunks::<4>().0)
    {
        if let Some(premul) =
            PremultipliedColorU8::from_rgba(src_px[0], src_px[1], src_px[2], src_px[3])
        {
            *dst_px = premul;
        }
    }
    Some(text_pixmap)
}

fn composite_centered_text(dst: &mut Pixmap, raster: &RasterizedText, bounds: RenderRect) {
    let Some(text_pixmap) = raster_to_pixmap(raster) else {
        return;
    };
    let offset_x = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

fn composite_left_text(
    dst: &mut Pixmap,
    raster: &RasterizedText,
    bounds: RenderRect,
    left_pad: i32,
) {
    let Some(text_pixmap) = raster_to_pixmap(raster) else {
        return;
    };
    let offset_x = bounds.x + left_pad;
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

fn composite_right_text(
    dst: &mut Pixmap,
    raster: &RasterizedText,
    bounds: RenderRect,
    right_pad: i32,
) {
    let Some(text_pixmap) = raster_to_pixmap(raster) else {
        return;
    };
    let offset_x = bounds.x + bounds.width as i32 - raster.width as i32 - right_pad;
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_themes_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("themes")
    }

    fn sample_state() -> FileManagerState {
        let mut state = FileManagerState::new("/home/user");
        let docs = TreeNode::with_children(
            "Documents",
            "/home/user/Documents",
            vec![TreeNode::new(
                "Reports",
                "/home/user/Documents/Reports",
                false,
            )],
            false,
        );
        let pics = TreeNode::new("Pictures", "/home/user/Pictures", false);
        state.tree = DirectoryTree::new(vec![TreeNode::with_children(
            "user",
            "/home/user",
            vec![docs, pics],
            true,
        )]);
        state.active_tab_mut().entries = vec![
            FileItem::new("Documents", "/home/user/Documents", true, 0),
            FileItem::new("Pictures", "/home/user/Pictures", true, 0),
            FileItem::new("notes.txt", "/home/user/notes.txt", false, 2048),
            FileItem::new("cover.png", "/home/user/cover.png", false, 154_000),
            FileItem::new("track.mp3", "/home/user/track.mp3", false, 4_200_000),
        ];
        state
    }

    #[test]
    fn tab_switching_and_history_navigation() {
        let mut state = sample_state();
        assert_eq!(state.tabs().len(), 1);
        assert_eq!(state.active_tab_index(), 0);
        assert_eq!(state.active_tab().current_path, PathBuf::from("/home/user"));

        let tab2_id = state.open_tab("/home/user/Documents");
        assert_eq!(state.tabs().len(), 2);
        assert_eq!(state.active_tab_index(), 1);
        assert_eq!(
            state.active_tab().current_path,
            PathBuf::from("/home/user/Documents")
        );
        assert_eq!(state.address_bar.input_text, "/home/user/Documents");

        assert!(state.switch_tab(0));
        assert_eq!(state.active_tab().current_path, PathBuf::from("/home/user"));
        assert_eq!(state.address_bar.input_text, "/home/user");

        assert!(state.switch_tab_by_id(tab2_id));
        assert_eq!(
            state.active_tab().current_path,
            PathBuf::from("/home/user/Documents")
        );

        state.trigger_toolbar(ToolbarAction::Up);
        assert_eq!(state.active_tab().current_path, PathBuf::from("/home/user"));
        state.trigger_toolbar(ToolbarAction::Back);
        assert_eq!(
            state.active_tab().current_path,
            PathBuf::from("/home/user/Documents")
        );
        state.trigger_toolbar(ToolbarAction::Forward);
        assert_eq!(state.active_tab().current_path, PathBuf::from("/home/user"));

        assert!(!state.switch_tab(99));
        assert!(state.close_tab(1));
        assert_eq!(state.tabs().len(), 1);
        assert!(!state.close_tab(0));
    }

    #[test]
    fn directory_tree_expansion_and_collapse() {
        let mut state = sample_state();
        let initial_visible = state.tree.visible_nodes();
        assert_eq!(initial_visible.len(), 3);
        assert_eq!(initial_visible[1].name, "Documents");
        assert!(!initial_visible[1].expanded);

        assert!(state.tree.toggle_expand(Path::new("/home/user/Documents")));
        let expanded_visible = state.tree.visible_nodes();
        assert_eq!(expanded_visible.len(), 4);
        assert_eq!(expanded_visible[2].name, "Reports");
        assert_eq!(expanded_visible[2].depth, 2);

        assert!(state.tree.toggle_expand(Path::new("/home/user/Documents")));
        let collapsed_visible = state.tree.visible_nodes();
        assert_eq!(collapsed_visible.len(), 3);
    }

    #[test]
    fn grid_and_list_layout_at_1x_and_15x() {
        let mut state = sample_state();
        let manifest = ThemeManifest::plastik_2026();

        let ctx_1x = RenderContext::new(1.0, 1024, 768);
        let ctx_15x = RenderContext::new(1.5, 1536, 1152);

        let grid_1x = compute_layout(&state, &manifest, &ctx_1x);
        let grid_15x = compute_layout(&state, &manifest, &ctx_15x);
        assert_eq!(grid_1x.item_cells.len(), 5);
        assert_eq!(grid_15x.item_cells.len(), 5);
        assert!(grid_15x.item_cells[0].icon_rect.width > grid_1x.item_cells[0].icon_rect.width);
        assert_eq!(grid_1x.item_cells[0].icon_rect.width, 32);
        assert_eq!(grid_15x.item_cells[0].icon_rect.width, 48);
        assert!(grid_15x.toolbar_bounds.height > grid_1x.toolbar_bounds.height);

        state.trigger_toolbar(ToolbarAction::ToggleViewMode);
        assert_eq!(state.active_tab().view_mode, ViewMode::DetailList);

        let list_1x = compute_layout(&state, &manifest, &ctx_1x);
        let list_15x = compute_layout(&state, &manifest, &ctx_15x);
        assert_eq!(list_1x.item_cells.len(), 5);
        assert_eq!(list_15x.item_cells.len(), 5);
        assert_eq!(list_1x.item_cells[0].icon_rect.width, 16);
        assert_eq!(list_15x.item_cells[0].icon_rect.width, 24);
        assert!(list_1x.item_cells[1].bounds.y > list_1x.item_cells[0].bounds.y);
        assert!(list_15x.item_cells[0].bounds.height > list_1x.item_cells[0].bounds.height);
    }

    #[test]
    fn drag_and_drop_state_machine_highlight_drop_and_cancel() {
        let mut state = sample_state();
        let manifest = ThemeManifest::plastik_2026();
        let ctx = RenderContext::new(1.0, 1024, 768);
        let layout = compute_layout(&state, &manifest, &ctx);

        let source = PathBuf::from("/home/user/notes.txt");
        state.start_drag(vec![source.clone()], DragAction::Move, 10, 10);
        assert!(matches!(state.drag_state, DragDropState::Dragging { .. }));

        // Hover over "Documents" folder in the left tree
        let docs_tree_row = layout
            .tree_rows
            .iter()
            .find(|r| r.path == Path::new("/home/user/Documents"))
            .expect("Documents row in tree");
        state.update_drag(
            docs_tree_row.bounds.x + 5,
            docs_tree_row.bounds.y + 5,
            &layout,
        );
        assert_eq!(
            state.drag_state.hovered_target_path(),
            Some(Path::new("/home/user/Documents"))
        );

        let completed = state.complete_drop();
        assert_eq!(
            completed.map(|(p, t)| (p.sources, t)),
            Some((vec![source.clone()], PathBuf::from("/home/user/Documents")))
        );
        assert!(matches!(state.drag_state, DragDropState::Completed { .. }));

        // Start a second drag and cancel when not over any target
        state.start_drag(vec![source], DragAction::Copy, 10, 10);
        state.update_drag(900, 700, &layout);
        assert_eq!(state.drag_state.hovered_target_path(), None);
        assert!(state.complete_drop().is_none());
        assert_eq!(state.drag_state, DragDropState::Cancelled);
    }

    #[test]
    fn offscreen_rendering_across_all_four_theme_presets() {
        let themes_dir = workspace_themes_dir();
        let presets = [
            "plastik.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
            "liquid-glass.toml",
        ];

        let mut state = sample_state();
        let mut rendered_hashes = Vec::new();

        for preset_file in presets {
            let path = themes_dir.join(preset_file);
            let raw = fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let manifest = ThemeManifest::from_toml_str(&raw)
                .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

            let mut renderer = FileManagerRenderer::new(manifest);

            let ctx_1x = RenderContext::new(1.0, 960, 640);
            let pix_grid = renderer
                .render_offscreen(&state, &ctx_1x)
                .expect("render grid at 1.0x");
            assert_eq!(pix_grid.width(), 960);
            assert_eq!(pix_grid.height(), 640);
            assert!(pix_grid.data().iter().any(|&b| b != 0));
            rendered_hashes.push(pix_grid.data().to_vec());

            state.trigger_toolbar(ToolbarAction::ToggleViewMode);
            let ctx_15x = RenderContext::new(1.5, 1440, 960);
            let pix_list = renderer
                .render_offscreen(&state, &ctx_15x)
                .expect("render detail list at 1.5x");
            assert_eq!(pix_list.width(), 1440);
            assert_eq!(pix_list.height(), 960);
            assert!(pix_list.data().iter().any(|&b| b != 0));
            state.trigger_toolbar(ToolbarAction::ToggleViewMode);
        }

        // Ensure presets produce visually distinct output
        assert_ne!(rendered_hashes[0], rendered_hashes[1]);
        assert_ne!(rendered_hashes[1], rendered_hashes[2]);
    }

    #[test]
    fn empty_folder_renders_illustrated_state_at_1x_and_15x() {
        let dir = std::env::temp_dir().join("krystal_app_files_empty_folder_test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create empty temp dir");

        let state = FileManagerState::from_filesystem(&dir).expect("open empty directory");
        assert!(state.active_tab().entries.is_empty());

        let manifest = ThemeManifest::plastik_2026();
        let mut renderer = FileManagerRenderer::new(manifest.clone());

        let ctx_1x = RenderContext::new(1.0, 960, 640);
        let pix_1x = renderer
            .render_offscreen(&state, &ctx_1x)
            .expect("render empty folder at 1.0x");
        assert!(pix_1x.data().iter().any(|&b| b != 0));

        // Direct helper invocation at 1.5x should produce non-empty pixels inside bounds
        let ctx_15x = RenderContext::new(1.5, 1440, 960);
        let metrics_15x = ScaledMetrics::from_manifest(&manifest, &ctx_15x);
        let mut standalone = Pixmap::new(600, 400).expect("allocate pixmap");
        render_empty_folder_state(
            &renderer.renderer,
            &mut renderer.text_engine,
            &mut standalone,
            &ctx_15x,
            RenderRect {
                x: 0,
                y: 0,
                width: 600,
                height: 400,
            },
            &metrics_15x,
        )
        .expect("render_empty_folder_state should succeed");
        assert!(standalone.data().iter().any(|&b| b != 0));

        let _ = fs::remove_dir_all(&dir);
    }
}
