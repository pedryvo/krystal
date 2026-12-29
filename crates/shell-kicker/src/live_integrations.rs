//! Live runtime integrations for `shell-kicker`:
//! - [`LiveTrayService`]: D-Bus `org.kde.StatusNotifierWatcher` registration and
//!   live property synchronization into [`crate::tray::TrayRegistry`].
//! - [`LiveTaskbarBridge`]: `compositor` JSON-RPC 2.0 Unix IPC client and
//!   `wlr-foreign-toplevel-management` event bridge into [`crate::tasks::TaskbarModel`]
//!   and [`crate::tasks::WorkspacePager`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use anyhow::{Context, Result, bail};
use kde35_protocol::domain::WindowInfo;
use kde35_protocol::ipc::{IpcRequest, IpcResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::RwLock;
use tracing::{debug, warn};
use zbus::Connection;

use crate::tasks::{
    ForeignToplevelEvent, TaskbarAction, TaskbarModel, ToplevelId, WorkspaceAction,
    WorkspacePager,
};
use crate::tray::{
    SniClient, SniItem, SniStatus, StatusNotifierWatcher, TrayError, TrayRegistry, WATCHER_BUS_NAME,
    WATCHER_OBJECT_PATH, parse_sni_service_and_path,
};

// ---------------------------------------------------------------------------
// LiveTrayService (D-Bus StatusNotifierWatcher -> TrayRegistry)
// ---------------------------------------------------------------------------

/// Live D-Bus StatusNotifierWatcher + SNI synchronization service backed by [`TrayRegistry`].
#[derive(Clone)]
pub struct LiveTrayService {
    registry: Arc<RwLock<TrayRegistry>>,
    connection: Option<Connection>,
}

impl LiveTrayService {
    /// Creates a new [`LiveTrayService`] sharing `registry`.
    #[must_use]
    pub fn new(registry: Arc<RwLock<TrayRegistry>>) -> Self {
        Self {
            registry,
            connection: None,
        }
    }

    /// Creates a new [`LiveTrayService`] with a fresh [`TrayRegistry`].
    #[must_use]
    pub fn with_new_registry() -> Self {
        Self::new(Arc::new(RwLock::new(TrayRegistry::new())))
    }

    /// Returns a shared handle to the underlying [`TrayRegistry`].
    #[must_use]
    pub fn registry(&self) -> &Arc<RwLock<TrayRegistry>> {
        &self.registry
    }

    /// Returns the active D-Bus connection if [`Self::start_on_connection`] has been called.
    #[must_use]
    pub fn connection(&self) -> Option<&Connection> {
        self.connection.as_ref()
    }

    /// Registers `org.kde.StatusNotifierWatcher` at `/StatusNotifierWatcher` on `connection`
    /// and requests the well-known bus name when connected to a message bus.
    pub async fn start_on_connection(&mut self, connection: Connection) -> Result<(), TrayError> {
        let watcher = StatusNotifierWatcher::new(Arc::clone(&self.registry));
        connection
            .object_server()
            .at(WATCHER_OBJECT_PATH, watcher)
            .await?;

        if connection.is_bus() {
            connection.request_name(WATCHER_BUS_NAME).await?;
        }

        self.connection = Some(connection);
        Ok(())
    }

    /// Registers an SNI item in [`TrayRegistry`] using SNI `service` + optional D-Bus `sender`.
    ///
    /// Returns the canonical registry ID (`<bus_name><object_path>`).
    pub async fn register_item(
        &self,
        service: &str,
        sender: Option<&str>,
    ) -> Result<String, TrayError> {
        let (bus_name, object_path) = parse_sni_service_and_path(service, sender)?;
        let item = SniItem::new(bus_name, object_path);
        let canonical_id = item.id.clone();
        let mut reg = self.registry.write().await;
        reg.register_item(item);
        Ok(canonical_id)
    }

    /// Queries an SNI item's properties over the active D-Bus connection and updates [`TrayRegistry`].
    pub async fn sync_to_registry(
        &self,
        service: &str,
        object_path: &str,
    ) -> Result<SniItem, TrayError> {
        let conn = self.connection.as_ref().ok_or_else(|| {
            TrayError::InvalidService("LiveTrayService has no active D-Bus connection".to_string())
        })?;
        let client = SniClient::new(conn.clone(), Arc::clone(&self.registry));
        client.sync_item(service, object_path).await
    }

    /// Updates an existing item's [`SniStatus`] in [`TrayRegistry`].
    pub async fn update_status(&self, id: &str, status: SniStatus) -> bool {
        let mut reg = self.registry.write().await;
        reg.update_status(id, status)
    }

    /// Unregisters an item by canonical `id` from [`TrayRegistry`].
    pub async fn unregister_item(&self, id: &str) -> Option<SniItem> {
        let mut reg = self.registry.write().await;
        reg.unregister_item(id)
    }

    /// Sends `Activate(x, y)` to a registered SNI item over the active D-Bus connection.
    pub async fn activate_item(&self, id: &str, x: i32, y: i32) -> Result<(), TrayError> {
        let conn = self.connection.as_ref().ok_or_else(|| {
            TrayError::InvalidService("LiveTrayService has no active D-Bus connection".to_string())
        })?;
        let client = SniClient::new(conn.clone(), Arc::clone(&self.registry));
        client.activate_item(id, x, y).await
    }

    /// Sends `ContextMenu(x, y)` to a registered SNI item over the active D-Bus connection.
    pub async fn context_menu_item(&self, id: &str, x: i32, y: i32) -> Result<(), TrayError> {
        let conn = self.connection.as_ref().ok_or_else(|| {
            TrayError::InvalidService("LiveTrayService has no active D-Bus connection".to_string())
        })?;
        let client = SniClient::new(conn.clone(), Arc::clone(&self.registry));
        client.context_menu_item(id, x, y).await
    }

    /// Returns a cloned snapshot of all visible (`Active` / `NeedsAttention`) tray items.
    pub async fn visible_items_snapshot(&self) -> Vec<SniItem> {
        let reg = self.registry.read().await;
        reg.visible_items().into_iter().cloned().collect()
    }
}

// ---------------------------------------------------------------------------
// LiveTaskbarBridge (Compositor Unix IPC + wlr-foreign-toplevel -> TaskbarModel)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct WindowListResult {
    windows: Vec<WindowInfo>,
}

#[derive(Debug, Deserialize)]
struct WindowFocusResult {
    focused: bool,
    #[allow(dead_code)]
    window_id: u64,
}

#[derive(Debug, Deserialize)]
struct WindowCloseResult {
    closed: bool,
    #[allow(dead_code)]
    window_id: u64,
}

#[derive(Debug, Deserialize)]
struct WorkspaceSwitchResult {
    #[allow(dead_code)]
    previous: u32,
    current: u32,
}

/// Bridges `compositor` Unix JSON-RPC 2.0 IPC and `wlr-foreign-toplevel-management`
/// events into [`TaskbarModel`] and [`WorkspacePager`].
#[derive(Debug)]
pub struct LiveTaskbarBridge {
    socket_path: PathBuf,
    model: TaskbarModel,
    pager: WorkspacePager,
    tracked_ids: HashSet<ToplevelId>,
    next_request_id: AtomicI64,
}

impl LiveTaskbarBridge {
    /// Resolves the default `compositor` IPC socket path (`$XDG_RUNTIME_DIR/kde35/compositor.sock`).
    #[must_use]
    pub fn default_compositor_socket_path() -> PathBuf {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(runtime_dir)
                .join("kde35")
                .join("compositor.sock")
        } else {
            PathBuf::from("/tmp/kde35-compositor.sock")
        }
    }

    /// Creates a new [`LiveTaskbarBridge`] targeting `socket_path` with `workspace_count` workspaces.
    #[must_use]
    pub fn new(socket_path: PathBuf, workspace_count: u32) -> Self {
        Self {
            socket_path,
            model: TaskbarModel::new(),
            pager: WorkspacePager::new(workspace_count),
            tracked_ids: HashSet::new(),
            next_request_id: AtomicI64::new(1),
        }
    }

    /// Returns the configured compositor IPC socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns a reference to the underlying [`TaskbarModel`].
    #[must_use]
    pub fn model(&self) -> &TaskbarModel {
        &self.model
    }

    /// Returns a mutable reference to the underlying [`TaskbarModel`].
    pub fn model_mut(&mut self) -> &mut TaskbarModel {
        &mut self.model
    }

    /// Returns a reference to the underlying [`WorkspacePager`].
    #[must_use]
    pub fn pager(&self) -> &WorkspacePager {
        &self.pager
    }

    /// Returns a mutable reference to the underlying [`WorkspacePager`].
    pub fn pager_mut(&mut self) -> &mut WorkspacePager {
        &mut self.pager
    }

    /// Applies a single `wlr-foreign-toplevel-management` event into [`TaskbarModel`].
    pub fn apply_foreign_toplevel_event(&mut self, event: ForeignToplevelEvent) {
        match &event {
            ForeignToplevelEvent::Created { id } => {
                self.tracked_ids.insert(*id);
            }
            ForeignToplevelEvent::Closed { id } => {
                self.tracked_ids.remove(id);
            }
            _ => {}
        }
        let default_ws = self.pager.active_workspace();
        self.model
            .apply_event_with_default_workspace(event, default_ws);
    }

    /// Applies a batch of `wlr-foreign-toplevel-management` events into [`TaskbarModel`].
    pub fn apply_foreign_toplevel_events<I>(&mut self, events: I)
    where
        I: IntoIterator<Item = ForeignToplevelEvent>,
    {
        for event in events {
            self.apply_foreign_toplevel_event(event);
        }
    }

    /// Queries `compositor.window.list` over Unix IPC and reconciles [`TaskbarModel`].
    pub async fn sync_windows_from_ipc(&mut self, workspace: Option<u32>) -> Result<Vec<WindowInfo>> {
        let params = match workspace {
            Some(ws) => json!({ "workspace": ws }),
            None => Value::Null,
        };
        let result = self.call_ipc("compositor.window.list", params).await?;
        let parsed: WindowListResult =
            serde_json::from_value(result).context("decode compositor.window.list result")?;

        let incoming_ids: HashSet<ToplevelId> =
            parsed.windows.iter().map(|w| ToplevelId(w.id)).collect();

        // Remove windows that are no longer reported by the compositor.
        let stale_ids: Vec<ToplevelId> = self
            .tracked_ids
            .difference(&incoming_ids)
            .copied()
            .collect();
        for id in stale_ids {
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::Closed { id });
        }

        // Upsert all reported windows via ForeignToplevelEvent lifecycle.
        for win in &parsed.windows {
            let id = ToplevelId(win.id);
            if self.model.get(id).is_none() {
                self.apply_foreign_toplevel_event(ForeignToplevelEvent::Created { id });
            }
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::TitleUpdated {
                id,
                title: win.title.clone(),
            });
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::AppIdUpdated {
                id,
                app_id: win.app_id.clone(),
            });
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::WorkspaceUpdated {
                id,
                workspace: win.workspace,
            });
            let mut state = self
                .model
                .get(id)
                .map(|entry| entry.state)
                .unwrap_or_default();
            state.activated = win.focused;
            if win.focused {
                state.minimized = false;
            }
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::StateChanged { id, state });
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::Done { id });
        }

        debug!(
            window_count = parsed.windows.len(),
            "synced taskbar model from compositor IPC"
        );
        Ok(parsed.windows)
    }

    /// Sends `compositor.window.focus` over Unix IPC and updates local focus state.
    pub async fn focus_window(&mut self, window_id: u64) -> Result<bool> {
        let result = self
            .call_ipc("compositor.window.focus", json!({ "window_id": window_id }))
            .await?;
        let parsed: WindowFocusResult =
            serde_json::from_value(result).context("decode compositor.window.focus result")?;

        if parsed.focused {
            let target_id = ToplevelId(window_id);
            let all_ids: Vec<ToplevelId> = self.tracked_ids.iter().copied().collect();
            for id in all_ids {
                if let Some(entry) = self.model.get(id) {
                    let mut state = entry.state;
                    if id == target_id {
                        state.activated = true;
                        state.minimized = false;
                    } else if state.activated {
                        state.activated = false;
                    } else {
                        continue;
                    }
                    self.apply_foreign_toplevel_event(ForeignToplevelEvent::StateChanged {
                        id,
                        state,
                    });
                    self.apply_foreign_toplevel_event(ForeignToplevelEvent::Done { id });
                }
            }
        }

        Ok(parsed.focused)
    }

    /// Sends `compositor.window.close` over Unix IPC and removes the closed window locally.
    pub async fn close_window(&mut self, window_id: u64) -> Result<bool> {
        let result = self
            .call_ipc("compositor.window.close", json!({ "window_id": window_id }))
            .await?;
        let parsed: WindowCloseResult =
            serde_json::from_value(result).context("decode compositor.window.close result")?;

        if parsed.closed {
            self.apply_foreign_toplevel_event(ForeignToplevelEvent::Closed {
                id: ToplevelId(window_id),
            });
        }

        Ok(parsed.closed)
    }

    /// Sends `compositor.workspace.switch` over Unix IPC and updates [`WorkspacePager`].
    pub async fn switch_workspace(&mut self, workspace: u32) -> Result<u32> {
        let result = self
            .call_ipc(
                "compositor.workspace.switch",
                json!({ "workspace": workspace }),
            )
            .await?;
        let parsed: WorkspaceSwitchResult =
            serde_json::from_value(result).context("decode compositor.workspace.switch result")?;

        if self.pager.switch_workspace(parsed.current).is_none() {
            warn!(
                workspace = parsed.current,
                max = self.pager.workspace_count(),
                "compositor switched to workspace outside pager bounds"
            );
        }

        Ok(parsed.current)
    }

    /// Dispatches a [`TaskbarAction`] through compositor IPC or local minimize state.
    pub async fn handle_taskbar_action(&mut self, action: TaskbarAction) -> Result<()> {
        match action {
            TaskbarAction::Activate(id) | TaskbarAction::UnminimizeAndActivate(id) => {
                let _ = self.focus_window(id.0).await?;
            }
            TaskbarAction::Minimize(id) => {
                if let Some(entry) = self.model.get(id) {
                    let mut state = entry.state;
                    state.minimized = true;
                    state.activated = false;
                    self.apply_foreign_toplevel_event(ForeignToplevelEvent::StateChanged {
                        id,
                        state,
                    });
                    self.apply_foreign_toplevel_event(ForeignToplevelEvent::Done { id });
                }
            }
        }
        Ok(())
    }

    /// Dispatches a [`WorkspaceAction`] through `compositor.workspace.switch` IPC.
    pub async fn handle_workspace_action(&mut self, action: WorkspaceAction) -> Result<u32> {
        match action {
            WorkspaceAction::SwitchTo(workspace) => self.switch_workspace(workspace).await,
        }
    }

    async fn call_ipc(&self, method: &str, params: Value) -> Result<Value> {
        let stream = UnixStream::connect(&self.socket_path)
            .await
            .with_context(|| {
                format!(
                    "connect to compositor IPC socket {}",
                    self.socket_path.display()
                )
            })?;
        let (read_half, mut write_half) = stream.into_split();

        let id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let req = IpcRequest::new(id, method, params);
        let mut encoded = serde_json::to_string(&req).context("serialize IPC request")?;
        encoded.push('\n');

        write_half
            .write_all(encoded.as_bytes())
            .await
            .context("write IPC request")?;
        write_half.flush().await.context("flush IPC request")?;

        let mut reader = BufReader::new(read_half);
        let mut line = String::new();
        let bytes = reader
            .read_line(&mut line)
            .await
            .context("read IPC response")?;
        if bytes == 0 {
            bail!("compositor IPC closed connection before responding to {method}");
        }

        let response: IpcResponse =
            serde_json::from_str(line.trim()).context("parse IPC response")?;
        response.validate().context("validate IPC response")?;

        if let Some(err) = response.error {
            bail!("compositor IPC error ({}): {}", err.code, err.message);
        }

        response
            .result
            .ok_or_else(|| anyhow::anyhow!("IPC response missing result"))
    }
}

// ---------------------------------------------------------------------------
// Unit Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use kde35_protocol::ipc::{IpcError, error_codes};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::net::UnixListener;
    use tokio::sync::Mutex;
    use zbus::interface;

    fn temp_socket_path(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}.sock", std::process::id()))
    }

    struct MockCompositorState {
        active_workspace: u32,
        windows: Vec<WindowInfo>,
    }

    async fn spawn_mock_compositor_ipc(
        socket_path: PathBuf,
        state: Arc<Mutex<MockCompositorState>>,
    ) -> tokio::task::JoinHandle<()> {
        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }
        let listener = UnixListener::bind(&socket_path).expect("bind mock compositor socket");
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let state = Arc::clone(&state);
                tokio::spawn(async move {
                    let (read_half, mut write_half) = stream.into_split();
                    let mut reader = BufReader::new(read_half);
                    let mut line = String::new();
                    while let Ok(n) = reader.read_line(&mut line).await {
                        if n == 0 {
                            break;
                        }
                        let trimmed = line.trim();
                        if !trimmed.is_empty() {
                            let req: IpcRequest =
                                serde_json::from_str(trimmed).expect("valid mock request");
                            let resp = handle_mock_request(&state, req).await;
                            let mut out = serde_json::to_string(&resp).expect("serialize resp");
                            out.push('\n');
                            let _ = write_half.write_all(out.as_bytes()).await;
                            let _ = write_half.flush().await;
                        }
                        line.clear();
                    }
                });
            }
        })
    }

    async fn handle_mock_request(
        state: &Arc<Mutex<MockCompositorState>>,
        req: IpcRequest,
    ) -> IpcResponse {
        let mut guard = state.lock().await;
        match req.method.as_str() {
            "compositor.window.list" => {
                let ws_filter = req
                    .params
                    .get("workspace")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                let windows: Vec<WindowInfo> = guard
                    .windows
                    .iter()
                    .filter(|w| ws_filter.is_none_or(|ws| w.workspace == ws))
                    .cloned()
                    .collect();
                IpcResponse::ok(req.id, json!({ "windows": windows }))
            }
            "compositor.window.focus" => {
                let window_id = req
                    .params
                    .get("window_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let mut found = false;
                for win in &mut guard.windows {
                    if win.id == window_id {
                        win.focused = true;
                        found = true;
                    } else {
                        win.focused = false;
                    }
                }
                IpcResponse::ok(
                    req.id,
                    json!({ "focused": found, "window_id": window_id }),
                )
            }
            "compositor.window.close" => {
                let window_id = req
                    .params
                    .get("window_id")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let before = guard.windows.len();
                guard.windows.retain(|w| w.id != window_id);
                let closed = guard.windows.len() < before;
                IpcResponse::ok(req.id, json!({ "closed": closed, "window_id": window_id }))
            }
            "compositor.workspace.switch" => {
                let target = req
                    .params
                    .get("workspace")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(1) as u32;
                let previous = guard.active_workspace;
                guard.active_workspace = target;
                IpcResponse::ok(
                    req.id,
                    json!({ "previous": previous, "current": target }),
                )
            }
            _ => IpcResponse::err(
                Some(req.id),
                IpcError::new(error_codes::METHOD_NOT_FOUND, "unknown method"),
            ),
        }
    }

    #[tokio::test]
    async fn live_taskbar_bridge_syncs_ipc_and_foreign_toplevel_events() {
        let socket_path = temp_socket_path("kde35-live-taskbar");
        let mock_state = Arc::new(Mutex::new(MockCompositorState {
            active_workspace: 1,
            windows: vec![
                WindowInfo {
                    id: 101,
                    app_id: "org.kde35.Files".to_string(),
                    title: "Home".to_string(),
                    workspace: 1,
                    focused: true,
                    floating: false,
                    x: 0,
                    y: 0,
                    width: 800,
                    height: 600,
                    scale_factor: 1.0,
                },
                WindowInfo {
                    id: 102,
                    app_id: "org.kde35.Amarok".to_string(),
                    title: "Amarok".to_string(),
                    workspace: 2,
                    focused: false,
                    floating: false,
                    x: 20,
                    y: 20,
                    width: 900,
                    height: 650,
                    scale_factor: 1.0,
                },
            ],
        }));

        let server_task =
            spawn_mock_compositor_ipc(socket_path.clone(), Arc::clone(&mock_state)).await;

        let mut bridge = LiveTaskbarBridge::new(socket_path.clone(), 4);

        // 1. Sync initial window list from compositor IPC.
        let windows = bridge
            .sync_windows_from_ipc(None)
            .await
            .expect("sync_windows_from_ipc");
        assert_eq!(windows.len(), 2);
        assert_eq!(bridge.model().len(), 2);
        assert_eq!(
            bridge.model().active_toplevel().map(|e| e.id),
            Some(ToplevelId(101))
        );

        // 2. Switch workspace via IPC and verify WorkspacePager updates.
        let current_ws = bridge
            .handle_workspace_action(WorkspaceAction::SwitchTo(2))
            .await
            .expect("switch_workspace");
        assert_eq!(current_ws, 2);
        assert_eq!(bridge.pager().active_workspace(), 2);
        assert_eq!(bridge.pager().visible_windows(bridge.model()).len(), 1);
        assert_eq!(
            bridge.pager().visible_windows(bridge.model())[0].id,
            ToplevelId(102)
        );

        // 3. Focus window 102 via TaskbarAction -> compositor.window.focus.
        bridge
            .handle_taskbar_action(TaskbarAction::Activate(ToplevelId(102)))
            .await
            .expect("focus window 102");
        assert_eq!(
            bridge.model().active_toplevel().map(|e| e.id),
            Some(ToplevelId(102))
        );
        assert!(
            !bridge
                .model()
                .get(ToplevelId(101))
                .expect("win 101")
                .state
                .activated
        );

        // 4. Apply a direct wlr-foreign-toplevel-management title update event.
        bridge.apply_foreign_toplevel_event(ForeignToplevelEvent::TitleUpdated {
            id: ToplevelId(102),
            title: "Amarok — Now Playing".to_string(),
        });
        assert_eq!(
            bridge
                .model()
                .get(ToplevelId(102))
                .expect("win 102")
                .title,
            "Amarok — Now Playing"
        );

        // 5. Close window 101 via compositor.window.close IPC.
        let closed = bridge.close_window(101).await.expect("close window 101");
        assert!(closed);
        assert!(bridge.model().get(ToplevelId(101)).is_none());
        assert_eq!(bridge.model().len(), 1);

        server_task.abort();
        let _ = std::fs::remove_file(&socket_path);
    }

    struct MockSniItem {
        activated_at: Arc<Mutex<Option<(i32, i32)>>>,
    }

    #[interface(name = "org.kde.StatusNotifierItem")]
    impl MockSniItem {
        fn activate(&self, x: i32, y: i32) {
            if let Ok(mut guard) = self.activated_at.try_lock() {
                *guard = Some((x, y));
            }
        }

        fn context_menu(&self, _x: i32, _y: i32) {}

        fn secondary_activate(&self, _x: i32, _y: i32) {}

        fn scroll(&self, _delta: i32, _orientation: &str) {}

        #[zbus(property)]
        fn id(&self) -> String {
            "amarok-tray".to_string()
        }

        #[zbus(property)]
        fn title(&self) -> String {
            "Amarok Player".to_string()
        }

        #[zbus(property)]
        fn status(&self) -> String {
            "NeedsAttention".to_string()
        }

        #[zbus(property)]
        fn category(&self) -> String {
            "ApplicationStatus".to_string()
        }

        #[zbus(property)]
        fn icon_name(&self) -> String {
            "amarok".to_string()
        }

        #[zbus(property)]
        fn attention_icon_name(&self) -> String {
            "amarok-attention".to_string()
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
            vec![(1, 1, vec![0xff, 0x00, 0xaa, 0xbb])]
        }

        #[zbus(property)]
        fn attention_icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
            Vec::new()
        }

        #[zbus(property)]
        fn item_is_menu(&self) -> bool {
            false
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn live_tray_service_registers_watcher_and_syncs_sni_item_to_registry() {
        let (server_stream, client_stream) =
            std::os::unix::net::UnixStream::pair().expect("create unix stream pair");
        server_stream
            .set_nonblocking(true)
            .expect("nonblocking server stream");
        client_stream
            .set_nonblocking(true)
            .expect("nonblocking client stream");

        let server_guid =
            zbus::Guid::from_static_str("0123456789abcdef0123456789abcdef").expect("valid guid");
        let activated_at = Arc::new(Mutex::new(None));

        // Client peer hosts StatusNotifierItem; server peer hosts StatusNotifierWatcher.
        let watcher_conn_fut = zbus::connection::Builder::async_io_unix_stream(server_stream)
            .server(server_guid)
            .expect("watcher server builder")
            .p2p()
            .build();

        let item_conn_fut = zbus::connection::Builder::async_io_unix_stream(client_stream)
            .p2p()
            .serve_at(
                "/StatusNotifierItem",
                MockSniItem {
                    activated_at: Arc::clone(&activated_at),
                },
            )
            .expect("serve mock sni item")
            .build();

        let (watcher_conn, item_conn) = tokio::join!(watcher_conn_fut, item_conn_fut);
        let watcher_conn = watcher_conn.expect("watcher connection");
        let item_conn = item_conn.expect("item connection");

        let mut service = LiveTrayService::with_new_registry();
        service
            .start_on_connection(watcher_conn)
            .await
            .expect("start_on_connection");

        // Call RegisterStatusNotifierItem over the P2P D-Bus connection.
        item_conn
            .call_method(
                Some(WATCHER_BUS_NAME),
                WATCHER_OBJECT_PATH,
                Some(WATCHER_BUS_NAME),
                "RegisterStatusNotifierItem",
                &("org.kde35.AmarokTray",),
            )
            .await
            .expect("call RegisterStatusNotifierItem");

        // Verify the item was registered in TrayRegistry by StatusNotifierWatcher.
        {
            let reg = service.registry().read().await;
            assert!(reg.get("org.kde35.AmarokTray/StatusNotifierItem").is_some());
        }

        // Sync live SNI properties over D-Bus into TrayRegistry.
        let synced = service
            .sync_to_registry("org.kde35.AmarokTray", "/StatusNotifierItem")
            .await
            .expect("sync_to_registry");

        assert_eq!(synced.item_id, "amarok-tray");
        assert_eq!(synced.title, "Amarok Player");
        assert_eq!(synced.status, SniStatus::NeedsAttention);
        assert_eq!(synced.effective_icon_name(), "amarok-attention");
        assert_eq!(synced.icon_pixmap.len(), 1);

        // Verify Activate(x, y) forwards over D-Bus to the SNI item.
        service
            .activate_item(&synced.id, 1240, 1060)
            .await
            .expect("activate_item");
        assert_eq!(*activated_at.lock().await, Some((1240, 1060)));

        // Verify status update + visible snapshot.
        assert!(service.update_status(&synced.id, SniStatus::Passive).await);
        assert!(service.visible_items_snapshot().await.is_empty());
    }
}
