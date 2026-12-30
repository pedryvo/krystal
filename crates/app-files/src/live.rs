//! Live interactive controller for `app-files`, unifying UI state/rendering,
//! real filesystem operations/watching/trash, `FilesAction` plugin context menus,
//! mandatory `DiffPreviewModal` confirmation, and Unix IPC JSON-RPC handling.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use krystal_protocol::ipc::{IpcError, IpcRequest, IpcResponse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use theme_engine::{
    RenderContext, RenderRect, ThemeError, ThemeManifest, WindowApp, WindowKeyEvent,
    WindowKeyState, WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};

use crate::ai_diff::{
    ActionKind, BatchProposal, DiffError, DiffPreviewModal, ExecutionSummary, FileDiffEntry,
    FilesContextMenuBuilder, FilesContextMenuItem, execute_proposal,
};
use crate::fs::{
    FileEntry, FileOp, FileOpQueue, FsError, FsWatcher, ListOptions, OpHandle, OpProgress, list_dir,
};
use crate::ui::{
    DragAction, DragDropState, FileItem, FileManagerLayout, FileManagerRenderer, FileManagerState,
    ToolbarAction, ViewMode, compute_layout,
};

const DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(400);
static PROPOSAL_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Mouse button kind for pointer input events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Keyboard modifier flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// Logical key codes handled by [`LiveFileManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Backspace,
    Delete,
    Escape,
    Enter,
    Char(char),
}

/// State of the right-click context menu populated with `PluginSlot::FilesAction` plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuState {
    pub x: i32,
    pub y: i32,
    pub target_paths: Vec<PathBuf>,
    pub items: Vec<FilesContextMenuItem>,
}

/// High-level outcome returned by [`LiveFileManager`] input handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputOutcome {
    None,
    Navigated(PathBuf),
    Selected(Vec<PathBuf>),
    OpenedFile(PathBuf),
    TreeToggled(PathBuf),
    TabChanged(usize),
    ViewModeToggled(ViewMode),
    QueuedOp {
        op_id: u64,
        kind: &'static str,
    },
    ContextMenuOpened(usize),
    ModalOpened {
        proposal_id: String,
    },
    ModalApplied {
        proposal_id: String,
        op_ids: Vec<u64>,
    },
    ModalCancelled {
        proposal_id: String,
    },
    Dropped {
        target: PathBuf,
        count: usize,
    },
}

/// Unified live controller for `app-files`.
pub struct LiveFileManager {
    pub state: FileManagerState,
    pub renderer: FileManagerRenderer,
    pub render_ctx: RenderContext,
    pub op_queue: FileOpQueue,
    pub watcher: Option<FsWatcher>,
    watched_path: Option<PathBuf>,
    watch_rx: Option<tokio::sync::broadcast::Receiver<crate::fs::FsWatchEvent>>,
    pub list_options: ListOptions,
    pub plugins_dir: Option<PathBuf>,
    pub context_menu: Option<ContextMenuState>,
    proposals: HashMap<String, DiffPreviewModal>,
    active_modal_id: Option<String>,
    pending_ops: Vec<OpHandle>,
    last_click: Option<(PathBuf, Instant)>,
    pointer_press_pos: Option<(i32, i32)>,
}

impl LiveFileManager {
    /// Creates a new [`LiveFileManager`] rooted at `root_path` with the given theme and render context.
    pub fn new(
        root_path: impl AsRef<Path>,
        manifest: ThemeManifest,
        render_ctx: RenderContext,
    ) -> Result<Self> {
        Self::with_op_queue(root_path, manifest, render_ctx, FileOpQueue::new())
    }

    /// Creates a new [`LiveFileManager`] with a custom [`FileOpQueue`] (e.g. for mock trash backends).
    pub fn with_op_queue(
        root_path: impl AsRef<Path>,
        manifest: ThemeManifest,
        render_ctx: RenderContext,
        op_queue: FileOpQueue,
    ) -> Result<Self> {
        let root_path = root_path.as_ref().to_path_buf();
        let state = FileManagerState::from_filesystem(&root_path)
            .unwrap_or_else(|_| FileManagerState::new(&root_path));
        let renderer = FileManagerRenderer::new(manifest);

        let watcher = match FsWatcher::new(128) {
            Ok(w) => Some(w),
            Err(err) => {
                warn!(
                    ?err,
                    "failed to initialize FsWatcher; continuing without live watch"
                );
                None
            }
        };

        let mut manager = Self {
            state,
            renderer,
            render_ctx,
            op_queue,
            watcher,
            watched_path: None,
            watch_rx: None,
            list_options: ListOptions::default(),
            plugins_dir: default_plugins_dir(),
            context_menu: None,
            proposals: HashMap::new(),
            active_modal_id: None,
            pending_ops: Vec::new(),
            last_click: None,
            pointer_press_pos: None,
        };

        let _ = manager.reload_active_tab();
        Ok(manager)
    }

    /// Sets the directory scanned for `PluginSlot::FilesAction` plugins.
    pub fn set_plugins_dir(&mut self, dir: impl Into<PathBuf>) {
        self.plugins_dir = Some(dir.into());
    }

    /// Computes the current physical-pixel layout geometry.
    #[must_use]
    pub fn layout(&self) -> FileManagerLayout {
        compute_layout(&self.state, self.renderer.manifest(), &self.render_ctx)
    }

    /// Renders the current state into an offscreen physical-pixel `Pixmap`.
    pub fn render_offscreen(&mut self) -> Result<Pixmap> {
        self.renderer
            .render_offscreen(&self.state, &self.render_ctx)
    }

    /// Reloads the active tab's entries via `fs::list_dir` and updates the active `FsWatcher`.
    pub fn reload_active_tab(&mut self) -> Result<Vec<FileEntry>> {
        let current_path = self.state.active_tab().current_path.clone();
        let entries = list_dir(&current_path, &self.list_options)?;
        self.state.active_tab_mut().entries = entries.iter().map(file_item_from_entry).collect();
        self.sync_watcher(&current_path);
        Ok(entries)
    }

    /// Navigates the active tab to `path`, reloads `fs::list_dir`, and updates `FsWatcher`.
    pub fn navigate_to(&mut self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref().to_path_buf();
        self.state.navigate_active_tab(&path);
        self.reload_active_tab()?;
        Ok(())
    }

    /// Polls `FsWatcher` for filesystem changes in the active directory and reloads if needed.
    pub fn poll_fs_events(&mut self) -> bool {
        let Some(rx) = &mut self.watch_rx else {
            return false;
        };
        let mut changed = false;
        while rx.try_recv().is_ok() {
            changed = true;
        }
        if changed {
            let _ = self.reload_active_tab();
        }
        changed
    }

    /// Returns the currently open [`DiffPreviewModal`], if any.
    #[must_use]
    pub fn active_modal(&self) -> Option<&DiffPreviewModal> {
        self.active_modal_id
            .as_deref()
            .and_then(|id| self.proposals.get(id))
    }

    /// Returns a mutable reference to the currently open [`DiffPreviewModal`], if any.
    pub fn active_modal_mut(&mut self) -> Option<&mut DiffPreviewModal> {
        let id = self.active_modal_id.clone()?;
        self.proposals.get_mut(&id)
    }

    /// Returns any stored [`DiffPreviewModal`] by `proposal_id`.
    #[must_use]
    pub fn modal_by_id(&self, proposal_id: &str) -> Option<&DiffPreviewModal> {
        self.proposals.get(proposal_id)
    }

    /// Handles a pointer click at physical coordinates `(x, y)`.
    pub fn handle_pointer_click(
        &mut self,
        x: i32,
        y: i32,
        button: PointerButton,
    ) -> Result<InputOutcome> {
        let layout = self.layout();

        if button == PointerButton::Right {
            return self.handle_right_click(x, y, &layout);
        }
        if button != PointerButton::Left {
            return Ok(InputOutcome::None);
        }

        self.context_menu = None;

        // 1. Toolbar buttons
        for (action, rect) in &layout.toolbar_buttons {
            if rect_contains(*rect, x, y) {
                return self.trigger_toolbar_and_reload(*action);
            }
        }

        // 2. Tab bar
        for (tab_id, rect) in &layout.tab_rects {
            if rect_contains(*rect, x, y) && self.state.switch_tab_by_id(*tab_id) {
                let _ = self.reload_active_tab();
                return Ok(InputOutcome::TabChanged(self.state.active_tab_index()));
            }
        }

        // 3. Breadcrumbs
        for (path, _, rect) in &layout.breadcrumb_rects {
            if rect_contains(*rect, x, y) {
                self.navigate_to(path)?;
                return Ok(InputOutcome::Navigated(path.clone()));
            }
        }

        // 4. Folio Favorite Places & Directory tree rows
        for row in &layout.place_rows {
            if rect_contains(row.bounds, x, y) {
                self.navigate_to(&row.path)?;
                return Ok(InputOutcome::Navigated(row.path.clone()));
            }
        }
        for row in &layout.tree_rows {
            if rect_contains(row.toggle_rect, x, y) {
                self.state.tree.toggle_expand(&row.path);
                return Ok(InputOutcome::TreeToggled(row.path.clone()));
            }
            if rect_contains(row.bounds, x, y) {
                self.navigate_to(&row.path)?;
                return Ok(InputOutcome::Navigated(row.path.clone()));
            }
        }

        // 5. File grid / list items
        for cell in &layout.item_cells {
            if rect_contains(cell.bounds, x, y) {
                let now = Instant::now();
                let is_double_click = self.last_click.as_ref().is_some_and(|(p, t)| {
                    p == &cell.path && now.duration_since(*t) <= DOUBLE_CLICK_WINDOW
                });

                if is_double_click {
                    self.last_click = None;
                    return self.activate_item(&cell.path, cell.is_dir);
                }

                self.last_click = Some((cell.path.clone(), now));
                self.state.active_tab_mut().selected_paths = vec![cell.path.clone()];
                return Ok(InputOutcome::Selected(vec![cell.path.clone()]));
            }
        }

        // Clicked empty space in right pane: clear selection
        if rect_contains(layout.right_pane_bounds, x, y) {
            self.state.active_tab_mut().selected_paths.clear();
        }

        Ok(InputOutcome::None)
    }

    /// Handles an explicit pointer double-click at physical coordinates `(x, y)`.
    pub fn handle_pointer_double_click(&mut self, x: i32, y: i32) -> Result<InputOutcome> {
        let layout = self.layout();
        self.context_menu = None;

        for row in &layout.tree_rows {
            if rect_contains(row.bounds, x, y) {
                self.state.tree.toggle_expand(&row.path);
                self.navigate_to(&row.path)?;
                return Ok(InputOutcome::Navigated(row.path.clone()));
            }
        }

        for cell in &layout.item_cells {
            if rect_contains(cell.bounds, x, y) {
                return self.activate_item(&cell.path, cell.is_dir);
            }
        }

        Ok(InputOutcome::None)
    }

    /// Starts a drag-and-drop operation from the item under `(x, y)`.
    pub fn begin_drag(&mut self, x: i32, y: i32, action: DragAction) -> bool {
        let layout = self.layout();
        let Some(cell) = layout
            .item_cells
            .iter()
            .find(|c| rect_contains(c.bounds, x, y))
        else {
            return false;
        };

        let selected = &self.state.active_tab().selected_paths;
        let sources = if selected.contains(&cell.path) {
            selected.clone()
        } else {
            vec![cell.path.clone()]
        };

        self.state.start_drag(sources, action, x, y);
        true
    }

    /// Updates pointer coordinates during an active drag-and-drop gesture.
    pub fn update_drag(&mut self, x: i32, y: i32) {
        let layout = self.layout();
        self.state.update_drag(x, y, &layout);
    }

    /// Completes an active drag-and-drop gesture, enqueuing Copy or Move on [`FileOpQueue`].
    pub fn end_drag(&mut self) -> Result<InputOutcome> {
        let Some((payload, target_dir)) = self.state.complete_drop() else {
            return Ok(InputOutcome::None);
        };

        let count = payload.sources.len();
        match payload.action {
            DragAction::Copy => {
                let handle = self.op_queue.enqueue(FileOp::Copy {
                    sources: payload.sources,
                    dest_dir: target_dir.clone(),
                });
                self.pending_ops.push(handle);
            }
            DragAction::Move => {
                let handle = self.op_queue.enqueue(FileOp::Move {
                    sources: payload.sources,
                    dest_dir: target_dir.clone(),
                });
                self.pending_ops.push(handle);
            }
            DragAction::Link => {
                for src in &payload.sources {
                    if let Some(name) = src.file_name() {
                        let link_path = target_dir.join(name);
                        #[cfg(unix)]
                        std::os::unix::fs::symlink(src, &link_path)?;
                    }
                }
                let _ = self.reload_active_tab();
            }
        }

        Ok(InputOutcome::Dropped {
            target: target_dir,
            count,
        })
    }

    /// Handles keyboard shortcuts (`Backspace`, `Ctrl+T`, `Ctrl+W`, `Delete`, `Escape`).
    pub fn handle_key(&mut self, key: KeyCode, modifiers: KeyModifiers) -> Result<InputOutcome> {
        match key {
            KeyCode::Backspace if !modifiers.ctrl && !modifiers.alt => {
                self.trigger_toolbar_and_reload(ToolbarAction::Up)
            }
            KeyCode::Char('1') if modifiers.ctrl => {
                self.state.active_tab_mut().view_mode = ViewMode::IconGrid;
                Ok(InputOutcome::ViewModeToggled(ViewMode::IconGrid))
            }
            KeyCode::Char('2') if modifiers.ctrl => {
                self.state.active_tab_mut().view_mode = ViewMode::DetailList;
                Ok(InputOutcome::ViewModeToggled(ViewMode::DetailList))
            }
            KeyCode::Char('3') if modifiers.ctrl => {
                self.state.active_tab_mut().view_mode = ViewMode::Columns;
                Ok(InputOutcome::ViewModeToggled(ViewMode::Columns))
            }
            KeyCode::Char(' ') if !modifiers.ctrl && !modifiers.alt => {
                self.state.show_preview = !self.state.show_preview;
                Ok(InputOutcome::ViewModeToggled(
                    self.state.active_tab().view_mode,
                ))
            }
            KeyCode::Char('t' | 'T') if modifiers.ctrl => {
                let current_path = self.state.active_tab().current_path.clone();
                self.state.open_tab(current_path);
                let _ = self.reload_active_tab();
                Ok(InputOutcome::TabChanged(self.state.active_tab_index()))
            }
            KeyCode::Char('w' | 'W') if modifiers.ctrl => {
                let idx = self.state.active_tab_index();
                if self.state.close_tab(idx) {
                    let _ = self.reload_active_tab();
                    Ok(InputOutcome::TabChanged(self.state.active_tab_index()))
                } else {
                    Ok(InputOutcome::None)
                }
            }
            KeyCode::Delete => {
                let selected = self.state.active_tab().selected_paths.clone();
                if selected.is_empty() {
                    return Ok(InputOutcome::None);
                }
                let handle = self.op_queue.enqueue(FileOp::Trash { paths: selected });
                let op_id = handle.id;
                self.pending_ops.push(handle);
                Ok(InputOutcome::QueuedOp {
                    op_id,
                    kind: "trash",
                })
            }
            KeyCode::Enter => {
                if let Some(first) = self.state.active_tab().selected_paths.first().cloned() {
                    return self.activate_item(&first, first.is_dir());
                }
                Ok(InputOutcome::None)
            }
            KeyCode::Escape => {
                self.context_menu = None;
                self.state.cancel_drag();
                if let Some(id) = self.active_modal_id.take() {
                    if let Some(modal) = self.proposals.get_mut(&id) {
                        modal.cancel();
                    }
                    return Ok(InputOutcome::ModalCancelled { proposal_id: id });
                }
                Ok(InputOutcome::None)
            }
            _ => Ok(InputOutcome::None),
        }
    }

    /// Loads `PluginSlot::FilesAction` plugins and opens the right-click context menu for `target_paths`.
    pub fn open_context_menu(
        &mut self,
        x: i32,
        y: i32,
        target_paths: Vec<PathBuf>,
    ) -> Result<usize> {
        let items = match &self.plugins_dir {
            Some(dir) if dir.exists() => FilesContextMenuBuilder::load_from_plugins_dir(dir)?,
            _ => Vec::new(),
        };
        let count = items.len();
        self.context_menu = Some(ContextMenuState {
            x,
            y,
            target_paths,
            items,
        });
        Ok(count)
    }

    /// Opens a mandatory [`DiffPreviewModal`] for a [`BatchProposal`] (no operations execute yet).
    pub fn propose_batch(&mut self, proposal: BatchProposal) -> String {
        let proposal_id = proposal.proposal_id.clone();
        let modal = DiffPreviewModal::new(proposal);
        self.proposals.insert(proposal_id.clone(), modal);
        self.active_modal_id = Some(proposal_id.clone());
        self.context_menu = None;
        proposal_id
    }

    /// Proposes a batch action from a `FilesAction` plugin and opens [`DiffPreviewModal`].
    pub fn propose_from_files_action(
        &mut self,
        plugin_id: impl Into<String>,
        summary: impl Into<String>,
        entries: Vec<FileDiffEntry>,
    ) -> Result<String, DiffError> {
        if entries.is_empty() {
            return Err(DiffError::InvalidProposal(
                "proposal must contain at least one diff entry".to_string(),
            ));
        }
        let seq = PROPOSAL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let proposal_id = format!("prop-{seq}");
        let proposal = BatchProposal::new(proposal_id, Some(plugin_id.into()), summary, entries);
        Ok(self.propose_batch(proposal))
    }

    /// Explicitly confirms (`Apply`) the active [`DiffPreviewModal`] and executes its operations via [`FileOpQueue`].
    pub fn apply_active_modal(&mut self) -> Result<ExecutionSummary, DiffError> {
        let proposal_id = self
            .active_modal_id
            .clone()
            .ok_or_else(|| DiffError::InvalidProposal("no active diff modal".to_string()))?;
        let token = {
            let modal = self.proposals.get_mut(&proposal_id).ok_or_else(|| {
                DiffError::InvalidProposal(format!("unknown proposal '{proposal_id}'"))
            })?;
            modal.apply()?
        };
        self.apply_proposal_with_token(&proposal_id, &token)
    }

    /// Executes a previously proposed batch ONLY if its [`DiffPreviewModal`] was confirmed
    /// and `confirmation_token` matches the modal-issued token.
    pub fn apply_proposal_with_token(
        &mut self,
        proposal_id: &str,
        confirmation_token: &str,
    ) -> Result<ExecutionSummary, DiffError> {
        let modal = self
            .proposals
            .get(proposal_id)
            .ok_or_else(|| DiffError::InvalidProposal(format!("unknown proposal '{proposal_id}'")))?
            .clone();

        let op_queue = self.op_queue.clone();
        let mut enqueued_handles = Vec::new();

        let summary = execute_proposal(&modal, Some(confirmation_token), |proposal| {
            let mut count = 0usize;
            for entry in &proposal.entries {
                match entry.kind {
                    ActionKind::Rename => {
                        let to = entry.after.as_ref().ok_or_else(|| {
                            DiffError::InvalidProposal("rename entry missing destination".into())
                        })?;
                        enqueued_handles.push(op_queue.enqueue(FileOp::Rename {
                            from: entry.before.clone(),
                            to: to.clone(),
                        }));
                        count += 1;
                    }
                    ActionKind::Move => {
                        let to = entry.after.as_ref().ok_or_else(|| {
                            DiffError::InvalidProposal("move entry missing destination".into())
                        })?;
                        if to.is_dir() {
                            enqueued_handles.push(op_queue.enqueue(FileOp::Move {
                                sources: vec![entry.before.clone()],
                                dest_dir: to.clone(),
                            }));
                        } else {
                            if let Some(parent) = to.parent() {
                                std::fs::create_dir_all(parent)?;
                            }
                            enqueued_handles.push(op_queue.enqueue(FileOp::Rename {
                                from: entry.before.clone(),
                                to: to.clone(),
                            }));
                        }
                        count += 1;
                    }
                    ActionKind::Optimize => {
                        let to = entry.after.as_ref().unwrap_or(&entry.before);
                        if to != &entry.before {
                            enqueued_handles.push(op_queue.enqueue(FileOp::Rename {
                                from: entry.before.clone(),
                                to: to.clone(),
                            }));
                        } else if !entry.before.exists() {
                            return Err(DiffError::Io(std::io::Error::new(
                                std::io::ErrorKind::NotFound,
                                format!("source not found: {}", entry.before.display()),
                            )));
                        }
                        count += 1;
                    }
                    ActionKind::Delete => {
                        enqueued_handles.push(op_queue.enqueue(FileOp::Trash {
                            paths: vec![entry.before.clone()],
                        }));
                        count += 1;
                    }
                }
            }
            Ok(count)
        })?;

        self.pending_ops.extend(enqueued_handles);
        if self.active_modal_id.as_deref() == Some(proposal_id) {
            self.active_modal_id = None;
        }
        Ok(summary)
    }

    /// Cancels the active [`DiffPreviewModal`].
    pub fn cancel_active_modal(&mut self) -> Option<String> {
        let id = self.active_modal_id.take()?;
        if let Some(modal) = self.proposals.get_mut(&id) {
            modal.cancel();
        }
        Some(id)
    }

    /// Awaits all currently queued [`FileOpQueue`] handles and reloads the active tab.
    pub async fn wait_pending_ops(&mut self) -> Result<Vec<OpProgress>, FsError> {
        let handles = std::mem::take(&mut self.pending_ops);
        let mut results = Vec::with_capacity(handles.len());
        for handle in handles {
            results.push(handle.wait().await?);
        }
        let _ = self.reload_active_tab();
        Ok(results)
    }

    /// Returns the number of currently tracked pending operation handles.
    #[must_use]
    pub fn pending_op_count(&self) -> usize {
        self.pending_ops.len()
    }

    /// Handles a single JSON-RPC 2.0 request for `app_files.*` methods.
    pub async fn handle_ipc_request(&mut self, req: &IpcRequest) -> IpcResponse {
        if let Err(err) = req.validate() {
            return IpcResponse::err(Some(req.id.clone()), IpcError::new(-32600, err.to_string()));
        }

        match req.method.as_str() {
            "app_files.dir.list" | "files.dir.list" => self.ipc_dir_list(req),
            "app_files.path.open" | "files.path.open" => self.ipc_path_open(req),
            "app_files.batch.propose" | "files.batch.propose" => self.ipc_batch_propose(req),
            "app_files.batch.apply" | "files.batch.apply" => self.ipc_batch_apply(req).await,
            other => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(-32601, format!("method not found: {other}")),
            ),
        }
    }

    fn ipc_dir_list(&self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            path: PathBuf,
            #[serde(default)]
            include_hidden: bool,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(-32602, format!("invalid params: {err}")),
                );
            }
        };

        let opts = ListOptions {
            include_hidden: params.include_hidden,
            ..self.list_options
        };
        match list_dir(&params.path, &opts) {
            Ok(entries) => IpcResponse::ok(
                req.id.clone(),
                json!({
                    "path": params.path,
                    "entries": entries,
                }),
            ),
            Err(err) => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(-32000, format!("failed to list directory: {err}")),
            ),
        }
    }

    fn ipc_path_open(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            path: PathBuf,
            #[serde(default)]
            new_tab: bool,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(-32602, format!("invalid params: {err}")),
                );
            }
        };

        if params.new_tab {
            self.state.open_tab(&params.path);
            if let Err(err) = self.reload_active_tab() {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(-32000, format!("failed to open path: {err}")),
                );
            }
        } else if let Err(err) = self.navigate_to(&params.path) {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(-32000, format!("failed to open path: {err}")),
            );
        }

        IpcResponse::ok(
            req.id.clone(),
            json!({
                "opened": true,
                "path": params.path,
                "tab_id": self.state.active_tab().id,
            }),
        )
    }

    fn ipc_batch_propose(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct RawOp {
            op: String,
            #[serde(default)]
            from: Option<PathBuf>,
            #[serde(default)]
            to: Option<PathBuf>,
            #[serde(default)]
            source: Option<PathBuf>,
            #[serde(default)]
            destination: Option<PathBuf>,
            #[serde(default)]
            path: Option<PathBuf>,
        }

        #[derive(Deserialize)]
        struct Params {
            #[serde(default)]
            proposal_id: Option<String>,
            #[serde(default)]
            root_path: Option<PathBuf>,
            summary: String,
            operations: Vec<RawOp>,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(-32602, format!("invalid params: {err}")),
                );
            }
        };

        let mut entries = Vec::with_capacity(params.operations.len());
        for raw in params.operations {
            let from = raw.from.or(raw.source).or(raw.path.clone());
            let to = raw.to.or(raw.destination);
            let entry = match raw.op.as_str() {
                "rename" => match (from, to) {
                    (Some(f), Some(t)) => FileDiffEntry::rename(f, t),
                    _ => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(-32602, "rename op requires 'from' and 'to'"),
                        );
                    }
                },
                "move" => match (from, to) {
                    (Some(f), Some(t)) => FileDiffEntry::move_path(f, t),
                    _ => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(-32602, "move op requires 'from' and 'to'"),
                        );
                    }
                },
                "delete" => match from {
                    Some(p) => FileDiffEntry::delete(p),
                    None => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(-32602, "delete op requires 'path'"),
                        );
                    }
                },
                "optimize" => match from {
                    Some(f) => {
                        let t = to.unwrap_or_else(|| f.clone());
                        FileDiffEntry::optimize(f, t, None)
                    }
                    None => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(-32602, "optimize op requires 'from'"),
                        );
                    }
                },
                other => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(-32602, format!("unsupported batch op '{other}'")),
                    );
                }
            };
            entries.push(entry);
        }

        if entries.is_empty() {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(-32602, "operations must not be empty"),
            );
        }

        let seq = PROPOSAL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let proposal_id = params
            .proposal_id
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("ipc-prop-{seq}"));
        let proposal = BatchProposal::new(proposal_id, None, params.summary.clone(), entries);
        let entries_count = proposal.entries.len();
        let id = self.propose_batch(proposal);

        let _ = params.root_path;
        IpcResponse::ok(
            req.id.clone(),
            json!({
                "proposal_id": id,
                "requires_confirmation": true,
                "summary": params.summary,
                "entries_count": entries_count,
            }),
        )
    }

    async fn ipc_batch_apply(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            proposal_id: String,
            confirmation_token: String,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(-32602, format!("invalid params: {err}")),
                );
            }
        };

        if params.confirmation_token.trim().is_empty() {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(
                    -32001,
                    "app_files.batch.apply requires a non-empty confirmation_token from DiffPreviewModal",
                ),
            );
        }

        let summary =
            match self.apply_proposal_with_token(&params.proposal_id, &params.confirmation_token) {
                Ok(s) => s,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(-32002, err.to_string()),
                    );
                }
            };

        if let Err(err) = self.wait_pending_ops().await {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(-32000, format!("batch execution failed: {err}")),
            );
        }

        IpcResponse::ok(
            req.id.clone(),
            json!({
                "proposal_id": summary.proposal_id,
                "applied": summary.applied,
                "operations_completed": summary.operations_completed,
            }),
        )
    }

    fn handle_right_click(
        &mut self,
        x: i32,
        y: i32,
        layout: &FileManagerLayout,
    ) -> Result<InputOutcome> {
        let target_paths = if let Some(cell) = layout
            .item_cells
            .iter()
            .find(|c| rect_contains(c.bounds, x, y))
        {
            let selected = &self.state.active_tab().selected_paths;
            if selected.contains(&cell.path) {
                selected.clone()
            } else {
                self.state.active_tab_mut().selected_paths = vec![cell.path.clone()];
                vec![cell.path.clone()]
            }
        } else if let Some(row) = layout
            .tree_rows
            .iter()
            .find(|r| rect_contains(r.bounds, x, y))
        {
            vec![row.path.clone()]
        } else {
            vec![self.state.active_tab().current_path.clone()]
        };

        let count = self.open_context_menu(x, y, target_paths)?;
        Ok(InputOutcome::ContextMenuOpened(count))
    }

    fn trigger_toolbar_and_reload(&mut self, action: ToolbarAction) -> Result<InputOutcome> {
        let before = self.state.active_tab().current_path.clone();
        self.state.trigger_toolbar(action);
        let after = self.state.active_tab().current_path.clone();

        match action {
            ToolbarAction::ToggleViewMode => Ok(InputOutcome::ViewModeToggled(
                self.state.active_tab().view_mode,
            )),
            ToolbarAction::TogglePreview => Ok(InputOutcome::ViewModeToggled(
                self.state.active_tab().view_mode,
            )),
            ToolbarAction::Reload => {
                let _ = self.reload_active_tab()?;
                Ok(InputOutcome::Navigated(after))
            }
            ToolbarAction::Back | ToolbarAction::Forward | ToolbarAction::Up => {
                if after != before {
                    let _ = self.reload_active_tab()?;
                    Ok(InputOutcome::Navigated(after))
                } else {
                    Ok(InputOutcome::None)
                }
            }
        }
    }

    fn activate_item(&mut self, path: &Path, is_dir: bool) -> Result<InputOutcome> {
        if is_dir {
            self.navigate_to(path)?;
            Ok(InputOutcome::Navigated(path.to_path_buf()))
        } else {
            self.state.active_tab_mut().selected_paths = vec![path.to_path_buf()];
            Ok(InputOutcome::OpenedFile(path.to_path_buf()))
        }
    }

    fn sync_watcher(&mut self, path: &Path) {
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        if self.watched_path.as_deref() == Some(path) {
            return;
        }
        if let Some(prev) = self.watched_path.take() {
            let _ = watcher.unwatch(prev);
        }
        if watcher.watch(path, false).is_ok() {
            self.watched_path = Some(path.to_path_buf());
            if self.watch_rx.is_none() {
                self.watch_rx = Some(watcher.subscribe());
            }
        }
    }

    fn logical_to_physical(&self, x: f64, y: f64) -> (i32, i32) {
        let scale =
            if self.render_ctx.scale_factor.is_finite() && self.render_ctx.scale_factor > 0.0 {
                f64::from(self.render_ctx.scale_factor)
            } else {
                1.0
            };
        ((x * scale).round() as i32, (y * scale).round() as i32)
    }
}

impl WindowApp for LiveFileManager {
    fn title(&self) -> &str {
        "Krate"
    }

    fn initial_size(&self) -> (u32, u32) {
        let scale =
            if self.render_ctx.scale_factor.is_finite() && self.render_ctx.scale_factor > 0.0 {
                self.render_ctx.scale_factor
            } else {
                1.0
            };
        let w = ((self.render_ctx.physical_width as f32) / scale)
            .round()
            .max(1.0) as u32;
        let h = ((self.render_ctx.physical_height as f32) / scale)
            .round()
            .max(1.0) as u32;
        (w, h)
    }

    fn render(&mut self, ctx: &RenderContext) -> std::result::Result<Pixmap, ThemeError> {
        self.render_ctx = *ctx;
        let mut pixmap = self
            .renderer
            .render_offscreen(&self.state, ctx)
            .map_err(|err| ThemeError::Render(err.to_string()))?;
        if self.active_modal_id.is_some() {
            draw_diff_modal_overlay(&mut pixmap, self.renderer.manifest(), ctx);
        } else if let Some(menu) = &self.context_menu {
            draw_context_menu_overlay(&mut pixmap, self.renderer.manifest(), ctx, menu);
        }
        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let (phys_x, phys_y) = self.logical_to_physical(event.x, event.y);
        match event.kind {
            WindowPointerKind::Press { button } => {
                let mapped = match button {
                    WindowPointerButton::Left => {
                        self.pointer_press_pos = Some((phys_x, phys_y));
                        PointerButton::Left
                    }
                    WindowPointerButton::Right => PointerButton::Right,
                    WindowPointerButton::Middle => PointerButton::Middle,
                    WindowPointerButton::Other(_) => return false,
                };
                self.handle_pointer_click(phys_x, phys_y, mapped).is_ok()
            }
            WindowPointerKind::Motion => {
                if matches!(self.state.drag_state, DragDropState::Dragging { .. }) {
                    self.update_drag(phys_x, phys_y);
                    return true;
                }
                if let Some((ox, oy)) = self.pointer_press_pos
                    && (phys_x - ox).abs() + (phys_y - oy).abs() > 6
                    && self.begin_drag(ox, oy, DragAction::Move)
                {
                    self.update_drag(phys_x, phys_y);
                    return true;
                }
                false
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                self.pointer_press_pos = None;
                if matches!(self.state.drag_state, DragDropState::Dragging { .. }) {
                    let _ = self.end_drag();
                    return true;
                }
                false
            }
            WindowPointerKind::Scroll { delta_y, .. } => {
                if delta_y.abs() <= f64::EPSILON {
                    return false;
                }
                let scale = if self.render_ctx.scale_factor.is_finite()
                    && self.render_ctx.scale_factor > 0.0
                {
                    f64::from(self.render_ctx.scale_factor)
                } else {
                    1.0
                };
                let step = (delta_y * scale).round() as i32;
                let tab = self.state.active_tab_mut();
                let next = (tab.scroll_offset + step).max(0);
                if next != tab.scroll_offset {
                    tab.scroll_offset = next;
                    true
                } else {
                    false
                }
            }
            WindowPointerKind::Release { .. }
            | WindowPointerKind::Enter
            | WindowPointerKind::Leave => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        let key = match event.keysym {
            0xff08 => KeyCode::Backspace,
            0xffff => KeyCode::Delete,
            0xff1b => KeyCode::Escape,
            0xff0d => KeyCode::Enter,
            0x0020 => KeyCode::Char(' '),
            0x0031 => KeyCode::Char('1'),
            0x0032 => KeyCode::Char('2'),
            0x0033 => KeyCode::Char('3'),
            0x0074 | 0x0054 => KeyCode::Char('t'),
            0x0077 | 0x0057 => KeyCode::Char('w'),
            _ => match event.utf8.as_deref().and_then(|s| s.chars().next()) {
                Some(ch) => KeyCode::Char(ch),
                None => return false,
            },
        };
        let modifiers = KeyModifiers {
            ctrl: event.modifiers.ctrl,
            shift: event.modifiers.shift,
            alt: event.modifiers.alt,
        };
        matches!(self.handle_key(key, modifiers), Ok(outcome) if outcome != InputOutcome::None)
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let phys_w = ((width.max(1) as f32) * scale).round().max(1.0) as u32;
        let phys_h = ((height.max(1) as f32) * scale).round().max(1.0) as u32;
        self.render_ctx = RenderContext::new(scale, phys_w, phys_h);
    }
}

/// Serves `app_files.*` JSON-RPC 2.0 requests over a Unix domain socket.
pub async fn serve_ipc_socket(
    manager: Arc<Mutex<LiveFileManager>>,
    socket_path: impl AsRef<Path>,
) -> Result<()> {
    let socket_path = socket_path.as_ref();
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }

    let listener = UnixListener::bind(socket_path).with_context(|| {
        format!(
            "failed to bind app-files IPC socket at {}",
            socket_path.display()
        )
    })?;
    info!(socket = %socket_path.display(), "app-files IPC socket listening");

    loop {
        let (stream, _) = listener.accept().await?;
        let mgr = Arc::clone(&manager);
        tokio::spawn(async move {
            if let Err(err) = handle_ipc_connection(mgr, stream).await {
                debug!(?err, "app-files IPC client disconnected");
            }
        });
    }
}

async fn handle_ipc_connection(
    manager: Arc<Mutex<LiveFileManager>>,
    stream: UnixStream,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut line = String::new();

    while reader.read_line(&mut line).await? > 0 {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let response = match serde_json::from_str::<IpcRequest>(trimmed) {
                Ok(req) => {
                    let mut guard = manager.lock().await;
                    guard.handle_ipc_request(&req).await
                }
                Err(err) => {
                    IpcResponse::err(None, IpcError::new(-32700, format!("parse error: {err}")))
                }
            };
            let mut payload = serde_json::to_string(&response)?;
            payload.push('\n');
            write_half.write_all(payload.as_bytes()).await?;
        }
        line.clear();
    }

    Ok(())
}

fn file_item_from_entry(entry: &FileEntry) -> FileItem {
    let mut item = FileItem::new(&entry.name, &entry.path, entry.is_dir, entry.size);
    item.mime_type = entry.mime_hint.clone();
    item.icon_id = entry.crystal_icon_id.clone();
    item
}

fn default_plugins_dir() -> Option<PathBuf> {
    let candidate = PathBuf::from("plugins");
    if candidate.is_dir() {
        return Some(candidate);
    }
    None
}

fn rect_contains(rect: RenderRect, x: i32, y: i32) -> bool {
    x >= rect.x && y >= rect.y && x < rect.x + rect.width as i32 && y < rect.y + rect.height as i32
}

/// Summary DTO for headless smoke-test output.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeadlessSummary {
    pub width: u32,
    pub height: u32,
    pub tabs: usize,
    pub active_path: PathBuf,
    pub entries: usize,
}

fn draw_diff_modal_overlay(pixmap: &mut Pixmap, manifest: &ThemeManifest, ctx: &RenderContext) {
    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;
    let modal_w = (w * 0.62).clamp(280.0 * ctx.scale_factor, 720.0 * ctx.scale_factor);
    let modal_h = (h * 0.48).clamp(180.0 * ctx.scale_factor, 420.0 * ctx.scale_factor);
    let x = ((w - modal_w) * 0.5).max(0.0);
    let y = ((h - modal_h) * 0.5).max(0.0);

    // Scrim derived from theme shadow token.
    if let Ok(shadow) = theme_engine::vector::parse_hex_color(&manifest.colors.shadow) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color_rgba8(
            (shadow.red() * 255.0) as u8,
            (shadow.green() * 255.0) as u8,
            (shadow.blue() * 255.0) as u8,
            128,
        );
        if let Some(rect) = tiny_skia::Rect::from_xywh(0.0, 0.0, w, h) {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }

    // Modal surface derived from theme surface token.
    if let Ok(surface) = theme_engine::vector::parse_hex_color(&manifest.colors.surface) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(surface);
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, modal_w, modal_h) {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }

    // Titlebar band derived from theme accent/titlebar token.
    let bar_h = manifest.metrics.titlebar_height * ctx.scale_factor;
    if let Ok(bar) = theme_engine::vector::parse_hex_color(&manifest.colors.titlebar_active) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(bar);
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, modal_w, bar_h.min(modal_h)) {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }

    // Footer Apply / Cancel button indicators derived from theme tokens.
    let btn_w = (96.0 * ctx.scale_factor).min(modal_w * 0.35);
    let btn_h = 28.0 * ctx.scale_factor;
    let pad = manifest.metrics.padding * ctx.scale_factor;
    let btn_y = (y + modal_h - btn_h - pad).max(y + bar_h);
    if let Ok(accent) = theme_engine::vector::parse_hex_color(&manifest.colors.accent) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(accent);
        if let Some(rect) =
            tiny_skia::Rect::from_xywh(x + modal_w - btn_w - pad, btn_y, btn_w, btn_h)
        {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }
    if let Ok(border) = theme_engine::vector::parse_hex_color(&manifest.colors.border) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(border);
        if let Some(rect) =
            tiny_skia::Rect::from_xywh(x + modal_w - btn_w * 2.0 - pad * 2.0, btn_y, btn_w, btn_h)
        {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }
}

fn draw_context_menu_overlay(
    pixmap: &mut Pixmap,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    menu: &ContextMenuState,
) {
    let item_h = 26.0 * ctx.scale_factor;
    let pad = manifest.metrics.padding * ctx.scale_factor;
    let menu_w = 210.0 * ctx.scale_factor;
    let count = menu.items.len().max(1) as f32;
    let menu_h = count * item_h + pad * 2.0;
    let x = (menu.x as f32).clamp(0.0, (pixmap.width() as f32 - menu_w).max(0.0));
    let y = (menu.y as f32).clamp(0.0, (pixmap.height() as f32 - menu_h).max(0.0));

    if let Ok(surface) = theme_engine::vector::parse_hex_color(&manifest.colors.surface) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(surface);
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, menu_w, menu_h) {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }
    if let Ok(border) = theme_engine::vector::parse_hex_color(&manifest.colors.border) {
        let mut paint = tiny_skia::Paint::default();
        paint.set_color(border);
        if let Some(rect) = tiny_skia::Rect::from_xywh(x, y, menu_w, 1.5 * ctx.scale_factor) {
            pixmap.fill_rect(rect, &paint, tiny_skia::Transform::identity(), None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::TrashBackend;
    use krystal_protocol::ipc::RequestId;
    use serde_json::Value;
    use std::sync::Mutex as StdMutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_nanos();
            let path = std::env::temp_dir().join(format!("krystal_live_{prefix}_{nanos}"));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Default)]
    struct MockTrash {
        trashed: StdMutex<Vec<PathBuf>>,
    }

    impl TrashBackend for MockTrash {
        fn trash_paths(&self, paths: &[PathBuf]) -> std::result::Result<(), FsError> {
            let mut guard = self.trashed.lock().expect("lock");
            for p in paths {
                if p.exists() {
                    if p.is_dir() {
                        std::fs::remove_dir_all(p)?;
                    } else {
                        std::fs::remove_file(p)?;
                    }
                }
                guard.push(p.clone());
            }
            Ok(())
        }
    }

    fn cell_center(rect: RenderRect) -> (i32, i32) {
        (
            rect.x + (rect.width as i32) / 2,
            rect.y + (rect.height as i32) / 2,
        )
    }

    #[tokio::test]
    async fn clicking_folder_navigates_state_and_reloads_list_dir() {
        let tmp = TempDirGuard::new("nav");
        let sub = tmp.path.join("projects");
        std::fs::create_dir_all(&sub).expect("create subdir");
        std::fs::write(sub.join("readme.txt"), b"hello").expect("write child file");

        let mut mgr = LiveFileManager::new(
            &tmp.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
        )
        .expect("create live manager");

        assert_eq!(mgr.state.active_tab().current_path, tmp.path);
        let layout = mgr.layout();
        let folder_cell = layout
            .item_cells
            .iter()
            .find(|c| c.path == sub && c.is_dir)
            .expect("projects cell in layout");
        let (cx, cy) = cell_center(folder_cell.bounds);

        // Single click selects, double-click navigates & reloads fs::list_dir
        let sel = mgr
            .handle_pointer_click(cx, cy, PointerButton::Left)
            .expect("select click");
        assert_eq!(sel, InputOutcome::Selected(vec![sub.clone()]));

        let nav = mgr
            .handle_pointer_double_click(cx, cy)
            .expect("double-click folder");
        assert_eq!(nav, InputOutcome::Navigated(sub.clone()));
        assert_eq!(mgr.state.active_tab().current_path, sub);
        assert!(
            mgr.state
                .active_tab()
                .entries
                .iter()
                .any(|e| e.name == "readme.txt")
        );

        // Backspace goes up
        let up = mgr
            .handle_key(KeyCode::Backspace, KeyModifiers::default())
            .expect("backspace up");
        assert_eq!(up, InputOutcome::Navigated(tmp.path.clone()));
        assert_eq!(mgr.state.active_tab().current_path, tmp.path);
    }

    #[tokio::test]
    async fn toolbar_and_tab_shortcuts_work_end_to_end() {
        let tmp = TempDirGuard::new("tabs");
        let sub = tmp.path.join("docs");
        std::fs::create_dir_all(&sub).expect("create docs");

        let mut mgr = LiveFileManager::new(
            &tmp.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
        )
        .expect("create live manager");

        // Ctrl+T opens new tab
        let outcome = mgr
            .handle_key(
                KeyCode::Char('t'),
                KeyModifiers {
                    ctrl: true,
                    ..Default::default()
                },
            )
            .expect("ctrl+t");
        assert_eq!(outcome, InputOutcome::TabChanged(1));
        assert_eq!(mgr.state.tabs().len(), 2);

        // Toggle Grid/List via toolbar button click
        let layout = mgr.layout();
        let (_, toggle_rect) = layout
            .toolbar_buttons
            .iter()
            .find(|(a, _)| *a == ToolbarAction::ToggleViewMode)
            .expect("toggle button");
        let (tx, ty) = cell_center(*toggle_rect);
        let toggled = mgr
            .handle_pointer_click(tx, ty, PointerButton::Left)
            .expect("toggle click");
        assert_eq!(toggled, InputOutcome::ViewModeToggled(ViewMode::DetailList));

        // Ctrl+W closes tab
        let closed = mgr
            .handle_key(
                KeyCode::Char('w'),
                KeyModifiers {
                    ctrl: true,
                    ..Default::default()
                },
            )
            .expect("ctrl+w");
        assert_eq!(closed, InputOutcome::TabChanged(0));
        assert_eq!(mgr.state.tabs().len(), 1);
    }

    #[tokio::test]
    async fn delete_key_queues_trash_via_file_op_queue() {
        let tmp = TempDirGuard::new("trash");
        let victim = tmp.path.join("old.log");
        std::fs::write(&victim, b"stale").expect("write victim");

        let mock_trash = Arc::new(MockTrash::default());
        let queue = FileOpQueue::with_trash_backend(mock_trash.clone());
        let mut mgr = LiveFileManager::with_op_queue(
            &tmp.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
            queue,
        )
        .expect("create live manager");

        let layout = mgr.layout();
        let cell = layout
            .item_cells
            .iter()
            .find(|c| c.path == victim)
            .expect("victim cell");
        let (cx, cy) = cell_center(cell.bounds);
        mgr.handle_pointer_click(cx, cy, PointerButton::Left)
            .expect("select victim");

        let outcome = mgr
            .handle_key(KeyCode::Delete, KeyModifiers::default())
            .expect("delete key");
        assert!(matches!(
            outcome,
            InputOutcome::QueuedOp { kind: "trash", .. }
        ));

        let results = mgr.wait_pending_ops().await.expect("wait trash op");
        assert_eq!(results.len(), 1);
        assert!(!victim.exists());
        assert_eq!(
            mock_trash.trashed.lock().expect("lock").as_slice(),
            &[victim]
        );
    }

    #[tokio::test]
    async fn files_action_proposal_requires_modal_apply_before_queue_executes() {
        let tmp = TempDirGuard::new("ai_diff");
        let before = tmp.path.join("IMG_0001.jpg");
        let after = tmp.path.join("vacation_sunset.jpg");
        std::fs::write(&before, b"jpeg-bytes").expect("write image");

        let mut mgr = LiveFileManager::new(
            &tmp.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
        )
        .expect("create live manager");

        let plugins_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("plugins");
        mgr.set_plugins_dir(&plugins_dir);

        // Right-click on the file opens context menu with FilesAction plugins
        let layout = mgr.layout();
        let cell = layout
            .item_cells
            .iter()
            .find(|c| c.path == before)
            .expect("image cell");
        let (cx, cy) = cell_center(cell.bounds);
        let ctx_outcome = mgr
            .handle_pointer_click(cx, cy, PointerButton::Right)
            .expect("right click");
        assert_eq!(ctx_outcome, InputOutcome::ContextMenuOpened(2));

        let menu = mgr.context_menu.as_ref().expect("context menu open");
        assert!(
            menu.items
                .iter()
                .any(|i| i.plugin_id == "org.krystal.batch-image-opt")
        );
        assert!(
            menu.items
                .iter()
                .any(|i| i.plugin_id == "org.krystal.ai-summarize-rename")
        );

        // Propose rename via FilesAction -> opens DiffPreviewModal (no FS execution yet!)
        let proposal_id = mgr
            .propose_from_files_action(
                "org.krystal.ai-summarize-rename",
                "Rename image with descriptive name",
                vec![FileDiffEntry::rename(&before, &after)],
            )
            .expect("propose action");

        assert!(mgr.active_modal().expect("modal open").is_pending());
        assert!(before.exists());
        assert!(!after.exists());
        assert_eq!(mgr.pending_op_count(), 0);

        // Attempting apply_proposal_with_token before DiffPreviewModal::apply() must fail
        let err = mgr
            .apply_proposal_with_token(&proposal_id, "forged-token")
            .expect_err("must reject unconfirmed modal");
        assert!(matches!(err, DiffError::ConfirmationRequired { .. }));

        // Explicit Apply on DiffPreviewModal -> executes via FileOpQueue
        let summary = mgr.apply_active_modal().expect("explicit apply");
        assert!(summary.applied);
        assert_eq!(summary.operations_completed, 1);

        mgr.wait_pending_ops().await.expect("wait rename op");
        assert!(!before.exists());
        assert!(after.exists());
    }

    #[tokio::test]
    async fn ipc_handlers_support_dir_list_path_open_propose_and_apply() {
        let tmp = TempDirGuard::new("ipc");
        let sub = tmp.path.join("inbox");
        std::fs::create_dir_all(&sub).expect("create inbox");
        let src = sub.join("draft.txt");
        let dst = sub.join("final.txt");
        std::fs::write(&src, b"note").expect("write draft");

        let mut mgr = LiveFileManager::new(
            &tmp.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
        )
        .expect("create live manager");

        // 1. app_files.dir.list
        let list_resp = mgr
            .handle_ipc_request(&IpcRequest::new(
                RequestId::Number(1),
                "app_files.dir.list",
                json!({ "path": sub, "include_hidden": false }),
            ))
            .await;
        assert!(list_resp.error.is_none());
        let entries = list_resp
            .result
            .as_ref()
            .and_then(|v| v.get("entries"))
            .and_then(Value::as_array)
            .expect("entries array");
        assert_eq!(entries.len(), 1);

        // 2. app_files.path.open
        let open_resp = mgr
            .handle_ipc_request(&IpcRequest::new(
                RequestId::Number(2),
                "app_files.path.open",
                json!({ "path": sub, "new_tab": true }),
            ))
            .await;
        assert!(open_resp.error.is_none());
        assert_eq!(mgr.state.tabs().len(), 2);
        assert_eq!(mgr.state.active_tab().current_path, sub);

        // 3. app_files.batch.propose
        let propose_resp = mgr
            .handle_ipc_request(&IpcRequest::new(
                RequestId::Number(3),
                "app_files.batch.propose",
                json!({
                    "root_path": sub,
                    "summary": "Finalize draft",
                    "operations": [{ "op": "rename", "from": src, "to": dst }]
                }),
            ))
            .await;
        assert!(propose_resp.error.is_none());
        let proposal_id = propose_resp
            .result
            .as_ref()
            .and_then(|v| v.get("proposal_id"))
            .and_then(Value::as_str)
            .expect("proposal_id")
            .to_string();

        // 4. app_files.batch.apply with empty token fails
        let bad_apply = mgr
            .handle_ipc_request(&IpcRequest::new(
                RequestId::Number(4),
                "app_files.batch.apply",
                json!({ "proposal_id": proposal_id, "confirmation_token": "" }),
            ))
            .await;
        assert!(bad_apply.error.is_some());

        // 5. User clicks Apply in DiffPreviewModal -> token works via IPC apply
        let token = mgr
            .active_modal_mut()
            .expect("modal")
            .apply()
            .expect("apply");
        let good_apply = mgr
            .handle_ipc_request(&IpcRequest::new(
                RequestId::Number(5),
                "app_files.batch.apply",
                json!({ "proposal_id": proposal_id, "confirmation_token": token }),
            ))
            .await;
        assert!(good_apply.error.is_none());
        assert!(!src.exists());
        assert!(dst.exists());
    }

    #[test]
    fn window_host_render_once_headless_at_1x_and_1_5x() {
        let dir = TempDirGuard::new("windowhost");
        std::fs::write(dir.path.join("readme.txt"), b"hello").expect("write file");
        std::fs::create_dir(dir.path.join("docs")).expect("create dir");

        let mut mgr = LiveFileManager::new(
            &dir.path,
            ThemeManifest::plastik_2026(),
            RenderContext::new(1.0, 1280, 800),
        )
        .expect("LiveFileManager::new");

        let px_1x = theme_engine::WindowHost::render_once_headless(&mut mgr, 1280, 800, 1.0)
            .expect("render 1.0x");
        assert_eq!(px_1x.width(), 1280);
        assert_eq!(px_1x.height(), 800);
        assert!(px_1x.data().chunks_exact(4).any(|rgba| rgba[3] > 0));

        let px_15x = theme_engine::WindowHost::render_once_headless(&mut mgr, 1280, 800, 1.5)
            .expect("render 1.5x");
        assert_eq!(px_15x.width(), 1920);
        assert_eq!(px_15x.height(), 1200);
        assert!(px_15x.data().chunks_exact(4).any(|rgba| rgba[3] > 0));
    }
}
