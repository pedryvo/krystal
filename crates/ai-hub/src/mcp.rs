//! MCP (Model Context Protocol) JSON-RPC 2.0 server over stdio NDJSON and Unix sockets.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use krystal_protocol::{
    IpcError, IpcNotification, IpcRequest, IpcResponse, ServiceId, ToolAnnotations, ToolCall,
    ToolDefinition, ToolResult, ToolsListResponse, WindowInfo, error_codes,
};
use plugin_host::PluginManifest;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    sync::watch,
};
use tracing::{debug, info, warn};

use crate::{
    providers::{BoxFuture, LlmRequest, ProviderKind, ProviderRouter},
    theme_gen::ThemeTomlAssistant,
};

/// Backend dispatcher used by [`McpServer`] to forward tool calls to `krystal` services.
pub trait ServiceDispatcher: Send + Sync {
    /// Dispatches a JSON-RPC method call to the target desktop service.
    fn dispatch<'a>(
        &'a self,
        service: ServiceId,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, IpcError>>;
}

/// Live dispatcher that forwards JSON-RPC 2.0 requests over `$XDG_RUNTIME_DIR/krystal/<service>.sock`.
#[derive(Debug, Clone)]
pub struct UnixSocketDispatcher {
    socket_overrides: HashMap<ServiceId, PathBuf>,
}

impl Default for UnixSocketDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl UnixSocketDispatcher {
    /// Creates a dispatcher using standard `$XDG_RUNTIME_DIR/krystal/<service>.sock` paths.
    #[must_use]
    pub fn new() -> Self {
        Self {
            socket_overrides: HashMap::new(),
        }
    }

    /// Overrides the Unix socket path for a specific [`ServiceId`].
    #[must_use]
    pub fn with_socket(mut self, service: ServiceId, path: PathBuf) -> Self {
        self.socket_overrides.insert(service, path);
        self
    }

    /// Resolves the Unix domain socket path for `service`.
    #[must_use]
    pub fn socket_path(&self, service: ServiceId) -> PathBuf {
        if let Some(custom) = self.socket_overrides.get(&service) {
            return custom.clone();
        }
        let name = match service {
            ServiceId::Compositor => "compositor.sock",
            ServiceId::ThemeEngine => "theme-engine.sock",
            ServiceId::ShellKicker => "shell-kicker.sock",
            ServiceId::AppFiles => "app-files.sock",
            ServiceId::AppAmarok => "app-amarok.sock",
            ServiceId::PluginHost => "plugin-host.sock",
            ServiceId::AiHub => "ai-hub.sock",
        };
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(runtime_dir).join("krystal").join(name)
        } else {
            PathBuf::from(format!("/tmp/krystal-{name}"))
        }
    }
}

impl ServiceDispatcher for UnixSocketDispatcher {
    fn dispatch<'a>(
        &'a self,
        service: ServiceId,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, IpcError>> {
        Box::pin(async move {
            let path = self.socket_path(service);
            let stream = UnixStream::connect(&path).await.map_err(|err| {
                IpcError::new(
                    error_codes::INTERNAL_ERROR,
                    format!(
                        "failed to connect to {} at {}: {err}",
                        service.dbus_bus_name(),
                        path.display()
                    ),
                )
            })?;

            let (read_half, mut write_half) = stream.into_split();
            let req = IpcRequest::new(1_i64, method, params);
            let mut encoded = serde_json::to_string(&req).map_err(|err| {
                IpcError::new(error_codes::INTERNAL_ERROR, format!("serialize IPC: {err}"))
            })?;
            encoded.push('\n');

            write_half
                .write_all(encoded.as_bytes())
                .await
                .map_err(|err| {
                    IpcError::new(error_codes::INTERNAL_ERROR, format!("write IPC: {err}"))
                })?;
            write_half.flush().await.map_err(|err| {
                IpcError::new(error_codes::INTERNAL_ERROR, format!("flush IPC: {err}"))
            })?;

            let mut reader = BufReader::new(read_half);
            let mut line = String::new();
            let bytes = reader.read_line(&mut line).await.map_err(|err| {
                IpcError::new(error_codes::INTERNAL_ERROR, format!("read IPC: {err}"))
            })?;
            if bytes == 0 {
                return Err(IpcError::new(
                    error_codes::INTERNAL_ERROR,
                    format!(
                        "service {} closed connection without response",
                        service.dbus_bus_name()
                    ),
                ));
            }

            let resp: IpcResponse = serde_json::from_str(line.trim()).map_err(|err| {
                IpcError::new(
                    error_codes::PARSE_ERROR,
                    format!("invalid service response: {err}"),
                )
            })?;
            resp.validate().map_err(|err| {
                IpcError::new(
                    error_codes::INTERNAL_ERROR,
                    format!("malformed response: {err}"),
                )
            })?;

            if let Some(err) = resp.error {
                return Err(err);
            }
            Ok(resp.result.unwrap_or(Value::Null))
        })
    }
}

/// In-memory desktop dispatcher for offline integration tests and standalone previews.
#[derive(Debug, Clone)]
pub struct InMemoryDesktopDispatcher {
    state: Arc<Mutex<InMemoryState>>,
}

#[derive(Debug)]
struct InMemoryState {
    windows: Vec<WindowInfo>,
    theme_id: String,
    theme_revision: u64,
    available_themes: Vec<String>,
    installed_plugins: Vec<String>,
}

impl Default for InMemoryDesktopDispatcher {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryDesktopDispatcher {
    /// Creates an in-memory desktop state pre-seeded with a sample window and `plastik-2026` theme.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(InMemoryState {
                windows: vec![WindowInfo {
                    id: 1,
                    app_id: "org.krystal.Files".to_owned(),
                    title: "Home — Konqueror".to_owned(),
                    workspace: 1,
                    focused: true,
                    floating: false,
                    x: 0,
                    y: 0,
                    width: 1280,
                    height: 800,
                    scale_factor: 1.0,
                }],
                theme_id: "plastik-2026".to_owned(),
                theme_revision: 1,
                available_themes: vec![
                    "plastik-2026".to_owned(),
                    "liquid-glass".to_owned(),
                    "aqua-fruit-2000".to_owned(),
                    "frutiger-aero".to_owned(),
                ],
                installed_plugins: Vec::new(),
            })),
        }
    }

    /// Returns the currently active theme ID.
    #[must_use]
    pub fn current_theme(&self) -> (String, u64) {
        let guard = self.state.lock().expect("in-memory state poisoned");
        (guard.theme_id.clone(), guard.theme_revision)
    }
}

impl ServiceDispatcher for InMemoryDesktopDispatcher {
    fn dispatch<'a>(
        &'a self,
        service: ServiceId,
        method: &'a str,
        params: Value,
    ) -> BoxFuture<'a, Result<Value, IpcError>> {
        Box::pin(async move {
            let mut guard = self.state.lock().expect("in-memory state poisoned");
            match (service, method) {
                (ServiceId::Compositor, "compositor.window.list") => {
                    let workspace = params.get("workspace").and_then(Value::as_u64);
                    let windows: Vec<&WindowInfo> = guard
                        .windows
                        .iter()
                        .filter(|w| workspace.is_none_or(|ws| u64::from(w.workspace) == ws))
                        .collect();
                    Ok(json!({ "windows": windows }))
                }
                (ServiceId::Compositor, "compositor.window.focus") => {
                    let wid = params
                        .get("window_id")
                        .and_then(Value::as_u64)
                        .ok_or_else(|| {
                            IpcError::new(error_codes::INVALID_PARAMS, "missing window_id")
                        })?;
                    let mut found = false;
                    for w in &mut guard.windows {
                        w.focused = w.id == wid;
                        if w.focused {
                            found = true;
                        }
                    }
                    if !found {
                        return Err(IpcError::new(error_codes::NOT_FOUND, "window not found"));
                    }
                    Ok(json!({ "focused": true, "window_id": wid }))
                }
                (ServiceId::ThemeEngine, "theme.get") => Ok(json!({
                    "theme_id": guard.theme_id,
                    "revision": guard.theme_revision,
                    "available": guard.available_themes,
                })),
                (ServiceId::ThemeEngine, "theme.set") => {
                    let theme_id =
                        params
                            .get("theme_id")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                IpcError::new(error_codes::INVALID_PARAMS, "missing theme_id")
                            })?;
                    if !guard.available_themes.iter().any(|t| t == theme_id) {
                        return Err(IpcError::new(
                            error_codes::THEME_ERROR,
                            format!("unknown theme '{theme_id}'"),
                        ));
                    }
                    guard.theme_id = theme_id.to_owned();
                    guard.theme_revision += 1;
                    let sync_external = params
                        .get("sync_external")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let synced_targets = if sync_external {
                        vec!["alacritty", "ghostty", "foot", "gtk3", "gtk4", "qt"]
                    } else {
                        Vec::new()
                    };
                    Ok(json!({
                        "theme_id": guard.theme_id,
                        "revision": guard.theme_revision,
                        "synced_targets": synced_targets,
                    }))
                }
                (ServiceId::AppFiles, "files.batch.propose") => {
                    let summary = params
                        .get("summary")
                        .and_then(Value::as_str)
                        .unwrap_or("Batch file operation");
                    let ops = params
                        .get("operations")
                        .cloned()
                        .unwrap_or_else(|| json!([]));
                    Ok(json!({
                        "proposal_id": "prop-inmem-1",
                        "summary": summary,
                        "operations": ops,
                        "requires_confirmation": true,
                        "confirmation_token": Value::Null,
                    }))
                }
                (ServiceId::PluginHost, "plugin.list") => Ok(json!({
                    "plugins": guard.installed_plugins,
                })),
                (ServiceId::PluginHost, "plugin.install") => {
                    let source = params
                        .get("source")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            IpcError::new(error_codes::INVALID_PARAMS, "missing source")
                        })?;
                    if Path::new(source).is_file() {
                        let raw = std::fs::read_to_string(source).map_err(|e| {
                            IpcError::new(
                                error_codes::INTERNAL_ERROR,
                                format!("read manifest: {e}"),
                            )
                        })?;
                        let manifest = PluginManifest::from_toml_str(&raw).map_err(|e| {
                            IpcError::new(
                                error_codes::INVALID_PARAMS,
                                format!("invalid plugin.toml: {e}"),
                            )
                        })?;
                        guard.installed_plugins.push(manifest.plugin.id.clone());
                        Ok(json!({ "plugin_id": manifest.plugin.id, "name": manifest.plugin.name }))
                    } else {
                        guard.installed_plugins.push(source.to_owned());
                        Ok(json!({ "plugin_id": source }))
                    }
                }
                _ => Ok(json!({
                    "dispatched_service": service.dbus_bus_name(),
                    "method": method,
                    "params": params,
                })),
            }
        })
    }
}

/// MCP JSON-RPC 2.0 server aggregating all `krystal` desktop tools.
#[derive(Clone)]
pub struct McpServer {
    dispatcher: Arc<dyn ServiceDispatcher>,
    providers: Arc<ProviderRouter>,
    theme_assistant: ThemeTomlAssistant,
    tools: Vec<ToolDefinition>,
}

impl McpServer {
    /// Creates a new [`McpServer`] wired to the given [`ServiceDispatcher`] and [`ProviderRouter`].
    #[must_use]
    pub fn new(dispatcher: Arc<dyn ServiceDispatcher>, providers: Arc<ProviderRouter>) -> Self {
        Self {
            dispatcher,
            providers,
            theme_assistant: ThemeTomlAssistant::new(),
            tools: build_tool_catalog(),
        }
    }

    /// Returns all registered MCP [`ToolDefinition`] schemas.
    #[must_use]
    pub fn tools(&self) -> &[ToolDefinition] {
        &self.tools
    }

    /// Processes a single JSON-RPC 2.0 NDJSON line.
    ///
    /// Returns `None` for notifications (messages without an `id`).
    pub async fn handle_line(&self, line: &str) -> Option<IpcResponse> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }

        let raw: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(err) => {
                return Some(IpcResponse::err(
                    None,
                    IpcError::new(error_codes::PARSE_ERROR, format!("invalid JSON: {err}")),
                ));
            }
        };

        // Notifications have no `id` field.
        if raw.get("id").is_none() {
            if let Ok(notif) = serde_json::from_value::<IpcNotification>(raw) {
                debug!(method = %notif.method, "received MCP notification");
            }
            return None;
        }

        let req: IpcRequest = match serde_json::from_value(raw) {
            Ok(r) => r,
            Err(err) => {
                return Some(IpcResponse::err(
                    None,
                    IpcError::new(
                        error_codes::INVALID_REQUEST,
                        format!("malformed JSON-RPC 2.0 request: {err}"),
                    ),
                ));
            }
        };

        if let Err(err) = req.validate() {
            return Some(IpcResponse::err(
                Some(req.id),
                IpcError::new(error_codes::INVALID_REQUEST, err.to_string()),
            ));
        }

        Some(self.handle_request(req).await)
    }

    /// Handles a validated JSON-RPC 2.0 [`IpcRequest`].
    pub async fn handle_request(&self, req: IpcRequest) -> IpcResponse {
        match req.method.as_str() {
            "initialize" => IpcResponse::ok(
                req.id,
                json!({
                    "protocolVersion": "2024-11-05",
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "krystal-ai-hub",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ),
            "ping" => IpcResponse::ok(req.id, json!({})),
            "tools/list" => {
                let payload = ToolsListResponse {
                    tools: self.tools.clone(),
                };
                match serde_json::to_value(payload) {
                    Ok(v) => IpcResponse::ok(req.id, v),
                    Err(e) => IpcResponse::err(
                        Some(req.id),
                        IpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                    ),
                }
            }
            "tools/call" => self.handle_tools_call(req).await,
            other => IpcResponse::err(
                Some(req.id),
                IpcError::new(
                    error_codes::METHOD_NOT_FOUND,
                    format!("unknown MCP method '{other}'"),
                ),
            ),
        }
    }

    async fn handle_tools_call(&self, req: IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            name: String,
            #[serde(default)]
            arguments: Value,
            #[serde(default)]
            id: Option<String>,
        }

        let parsed: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("invalid tools/call params: {err}"),
                    ),
                );
            }
        };

        let call_id = parsed.id.unwrap_or_else(|| match &req.id {
            krystal_protocol::RequestId::Number(n) => n.to_string(),
            krystal_protocol::RequestId::String(s) => s.clone(),
        });
        let call = ToolCall::new(call_id, parsed.name, parsed.arguments);

        match self.dispatch_tool_call(&call).await {
            Ok(result) => match serde_json::to_value(result) {
                Ok(v) => IpcResponse::ok(req.id, v),
                Err(e) => IpcResponse::err(
                    Some(req.id),
                    IpcError::new(error_codes::INTERNAL_ERROR, e.to_string()),
                ),
            },
            Err(ipc_err) => IpcResponse::err(Some(req.id), ipc_err),
        }
    }

    /// Dispatches a typed [`ToolCall`] to the appropriate service or AI-hub handler.
    pub async fn dispatch_tool_call(&self, call: &ToolCall) -> Result<ToolResult, IpcError> {
        let args = if call.arguments.is_null() {
            json!({})
        } else {
            call.arguments.clone()
        };

        match call.name.as_str() {
            // AI-Hub native tools
            "ai_hub.theme.generate" => {
                let desc = args
                    .get("description")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        IpcError::new(error_codes::INVALID_PARAMS, "missing 'description'")
                    })?;
                let generated = self
                    .theme_assistant
                    .generate_from_description(desc)
                    .map_err(|e| IpcError::new(error_codes::THEME_ERROR, e.to_string()))?;
                Ok(ToolResult::json(
                    &call.id,
                    json!({
                        "theme_id": generated.manifest.id,
                        "name": generated.manifest.name,
                        "preset": generated.manifest.preset,
                        "toml": generated.toml,
                    }),
                ))
            }
            "ai_hub.provider.complete" => {
                let prompt = args.get("prompt").and_then(Value::as_str).ok_or_else(|| {
                    IpcError::new(error_codes::INVALID_PARAMS, "missing 'prompt'")
                })?;
                let preferred = args
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(|s| {
                        s.parse::<ProviderKind>()
                            .map_err(|e| IpcError::new(error_codes::INVALID_PARAMS, e.to_string()))
                    })
                    .transpose()?;
                let mut llm_req = LlmRequest::new(prompt);
                if let Some(sys) = args.get("system").and_then(Value::as_str) {
                    llm_req = llm_req.with_system(sys);
                }
                if let Some(model) = args.get("model").and_then(Value::as_str) {
                    llm_req = llm_req.with_model(model);
                }
                let resp = self
                    .providers
                    .route(preferred, &llm_req)
                    .await
                    .map_err(|e| IpcError::new(error_codes::INTERNAL_ERROR, e.to_string()))?;
                Ok(ToolResult::json(
                    &call.id,
                    json!({
                        "provider": resp.provider.as_str(),
                        "model": resp.model,
                        "content": resp.content,
                    }),
                ))
            }

            // Safety gate (AGENTS.md Rule #4): batch.apply requires non-empty confirmation_token.
            "app_files.batch.apply" => {
                let token = args
                    .get("confirmation_token")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if token.is_empty() {
                    return Err(IpcError::new(
                        error_codes::CONFIRMATION_REQUIRED,
                        "app_files.batch.apply requires a non-empty confirmation_token from the diff modal",
                    ));
                }
                let result = self
                    .dispatcher
                    .dispatch(ServiceId::AppFiles, "files.batch.apply", args)
                    .await?;
                Ok(ToolResult::json(&call.id, result))
            }

            // Amarok playback multiplexing
            "app_amarok.playback.control" => {
                let action = args.get("action").and_then(Value::as_str).ok_or_else(|| {
                    IpcError::new(error_codes::INVALID_PARAMS, "missing 'action'")
                })?;
                let method = match action {
                    "play" => "amarok.playback.play",
                    "pause" => "amarok.playback.pause",
                    "next" => "amarok.playback.next",
                    "seek" => "amarok.playback.seek",
                    other => {
                        return Err(IpcError::new(
                            error_codes::INVALID_PARAMS,
                            format!("unsupported playback action '{other}'"),
                        ));
                    }
                };
                let result = self
                    .dispatcher
                    .dispatch(ServiceId::AppAmarok, method, args)
                    .await?;
                Ok(ToolResult::json(&call.id, result))
            }

            // Plugin enable/disable multiplexing
            "plugin_host.plugin.set_enabled" => {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| {
                        IpcError::new(error_codes::INVALID_PARAMS, "missing 'enabled'")
                    })?;
                let method = if enabled {
                    "plugin.enable"
                } else {
                    "plugin.disable"
                };
                let result = self
                    .dispatcher
                    .dispatch(ServiceId::PluginHost, method, args)
                    .await?;
                Ok(ToolResult::json(&call.id, result))
            }

            // Direct 1:1 service routing
            _ => {
                let Some((service, method)) = resolve_service_route(&call.name) else {
                    return Err(IpcError::new(
                        error_codes::METHOD_NOT_FOUND,
                        format!("unknown MCP tool '{}'", call.name),
                    ));
                };
                let result = self.dispatcher.dispatch(service, method, args).await?;
                Ok(ToolResult::json(&call.id, result))
            }
        }
    }

    /// Runs the MCP server over an async NDJSON stream pair (e.g. stdio or socket).
    pub async fn serve_ndjson<R, W>(&self, reader: R, mut writer: W) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut lines = reader.lines();
        while let Some(line) = lines.next_line().await? {
            if let Some(resp) = self.handle_line(&line).await {
                let mut encoded = serde_json::to_string(&resp).unwrap_or_else(|e| {
                    format!(
                        r#"{{"jsonrpc":"2.0","id":null,"error":{{"code":-32603,"message":"{e}"}}}}"#
                    )
                });
                encoded.push('\n');
                writer.write_all(encoded.as_bytes()).await?;
                writer.flush().await?;
            }
        }
        Ok(())
    }

    /// Serves MCP JSON-RPC 2.0 NDJSON over a Unix domain socket until `shutdown` signals `true`.
    pub async fn serve_unix_socket(
        self: Arc<Self>,
        socket_path: &Path,
        mut shutdown: watch::Receiver<bool>,
    ) -> anyhow::Result<()> {
        if let Some(parent) = socket_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if socket_path.exists() {
            std::fs::remove_file(socket_path)?;
        }

        let listener = UnixListener::bind(socket_path)?;
        info!(path = %socket_path.display(), "ai-hub MCP Unix socket listening");

        loop {
            tokio::select! {
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, _addr)) => {
                            let server = Arc::clone(&self);
                            tokio::spawn(async move {
                                let (read_half, write_half) = stream.into_split();
                                if let Err(err) = server
                                    .serve_ndjson(BufReader::new(read_half), write_half)
                                    .await
                                {
                                    warn!(?err, "MCP socket client ended with error");
                                }
                            });
                        }
                        Err(err) => {
                            warn!(?err, "MCP socket accept error");
                        }
                    }
                }
            }
        }

        if socket_path.exists() {
            let _ = std::fs::remove_file(socket_path);
        }
        Ok(())
    }
}

fn resolve_service_route(tool_name: &str) -> Option<(ServiceId, &'static str)> {
    match tool_name {
        "compositor.window.list" => Some((ServiceId::Compositor, "compositor.window.list")),
        "compositor.window.focus" => Some((ServiceId::Compositor, "compositor.window.focus")),
        "compositor.window.close" => Some((ServiceId::Compositor, "compositor.window.close")),
        "compositor.window.tile" => Some((ServiceId::Compositor, "compositor.window.tile")),
        "compositor.workspace.switch" => {
            Some((ServiceId::Compositor, "compositor.workspace.switch"))
        }
        "compositor.screenshot.capture" => {
            Some((ServiceId::Compositor, "compositor.screenshot.capture"))
        }
        "compositor.blur.set" => Some((ServiceId::Compositor, "compositor.blur.set")),

        "theme_engine.theme.get" | "theme.get" => Some((ServiceId::ThemeEngine, "theme.get")),
        "theme_engine.theme.set" | "theme.set" => Some((ServiceId::ThemeEngine, "theme.set")),
        "theme_engine.external_sync.generate" => {
            Some((ServiceId::ThemeEngine, "theme.external_sync.generate"))
        }

        "shell_kicker.kmenu.show" => Some((ServiceId::ShellKicker, "kicker.kmenu.show")),
        "shell_kicker.power_menu.show" => Some((ServiceId::ShellKicker, "kicker.power_menu.show")),
        "shell_kicker.tray.status" => Some((ServiceId::ShellKicker, "kicker.tray.status")),
        "shell_kicker.notification.send" => {
            Some((ServiceId::ShellKicker, "kicker.notification.send"))
        }

        "app_files.dir.list" => Some((ServiceId::AppFiles, "files.dir.list")),
        "app_files.path.open" => Some((ServiceId::AppFiles, "files.path.open")),
        "app_files.batch.propose" => Some((ServiceId::AppFiles, "files.batch.propose")),

        "app_amarok.library.search" => Some((ServiceId::AppAmarok, "amarok.library.search")),
        "app_amarok.playlist.queue_mood" => {
            Some((ServiceId::AppAmarok, "amarok.playlist.queue_mood"))
        }

        "plugin_host.plugin.list" => Some((ServiceId::PluginHost, "plugin.list")),
        "plugin_host.plugin.install" => Some((ServiceId::PluginHost, "plugin.install")),
        "plugin_host.slot.invoke" => Some((ServiceId::PluginHost, "plugin.slot.invoke")),
        _ => None,
    }
}

fn read_only_annotations() -> ToolAnnotations {
    ToolAnnotations {
        read_only_hint: true,
        idempotent_hint: true,
        ..Default::default()
    }
}

fn build_tool_catalog() -> Vec<ToolDefinition> {
    vec![
        // compositor
        ToolDefinition::new(
            "compositor.window.list",
            "List open Wayland/Xwayland windows with geometry, workspace, and scale_factor.",
            json!({
                "type": "object",
                "properties": {
                    "workspace": { "type": "integer", "minimum": 1 }
                }
            }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "compositor.window.focus",
            "Focus a window by its compositor window_id.",
            json!({
                "type": "object",
                "required": ["window_id"],
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1 }
                }
            }),
        ),
        ToolDefinition::new(
            "compositor.window.close",
            "Request graceful close of a window by window_id.",
            json!({
                "type": "object",
                "required": ["window_id"],
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1 }
                }
            }),
        )
        .with_annotations(ToolAnnotations {
            destructive_hint: true,
            ..Default::default()
        }),
        ToolDefinition::new(
            "compositor.window.tile",
            "Tile or snap a window using hybrid tiling directions.",
            json!({
                "type": "object",
                "required": ["window_id", "direction"],
                "properties": {
                    "window_id": { "type": "integer", "minimum": 1 },
                    "direction": {
                        "type": "string",
                        "enum": ["left", "right", "up", "down", "grid", "master_stack"]
                    }
                }
            }),
        ),
        ToolDefinition::new(
            "compositor.workspace.switch",
            "Switch the active virtual workspace.",
            json!({
                "type": "object",
                "required": ["workspace"],
                "properties": {
                    "workspace": { "type": "integer", "minimum": 1 },
                    "output": { "type": "string" }
                }
            }),
        ),
        ToolDefinition::new(
            "compositor.screenshot.capture",
            "Capture a screenshot (full, output, window, or area) and optionally copy to clipboard.",
            json!({
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": { "type": "string", "enum": ["full", "output", "window", "area"] },
                    "output_path": { "type": "string" },
                    "copy_to_clipboard": { "type": "boolean", "default": true }
                }
            }),
        ),
        ToolDefinition::new(
            "compositor.blur.set",
            "Configure Dual Kawase Blur parameters on translucent surfaces.",
            json!({
                "type": "object",
                "required": ["enabled"],
                "properties": {
                    "enabled": { "type": "boolean" },
                    "strength": { "type": "integer", "minimum": 1, "maximum": 16 },
                    "passes": { "type": "integer", "minimum": 1, "maximum": 8 }
                }
            }),
        ),

        // theme-engine
        ToolDefinition::new(
            "theme_engine.theme.get",
            "Get the currently active theme ID, revision, and available presets.",
            json!({ "type": "object", "properties": {} }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "theme_engine.theme.set",
            "Switch the active desktop theme and broadcast hot-reload to compositor, shell, and apps.",
            json!({
                "type": "object",
                "required": ["theme_id"],
                "properties": {
                    "theme_id": { "type": "string" },
                    "sync_external": { "type": "boolean", "default": true }
                }
            }),
        ),
        ToolDefinition::new(
            "theme_engine.external_sync.generate",
            "Generate external theme configs for terminals (Alacritty/Ghostty/Foot), GTK 3/4, Qt, and wallpaper.",
            json!({
                "type": "object",
                "required": ["targets"],
                "properties": {
                    "theme_id": { "type": "string" },
                    "targets": {
                        "type": "array",
                        "items": {
                            "type": "string",
                            "enum": ["alacritty", "ghostty", "foot", "gtk3", "gtk4", "qt", "wallpaper"]
                        }
                    }
                }
            }),
        ),

        // shell-kicker
        ToolDefinition::new(
            "shell_kicker.kmenu.show",
            "Open or toggle the classic K-Menu launcher, optionally pre-filtering entries.",
            json!({
                "type": "object",
                "properties": {
                    "filter": { "type": "string" },
                    "toggle": { "type": "boolean", "default": false }
                }
            }),
        ),
        ToolDefinition::new(
            "shell_kicker.power_menu.show",
            "Open or toggle the Power User menu (lock, logout, reboot, shutdown, snapshots).",
            json!({
                "type": "object",
                "properties": {
                    "toggle": { "type": "boolean", "default": false }
                }
            }),
        ),
        ToolDefinition::new(
            "shell_kicker.tray.status",
            "Inspect StatusNotifierItem (SNI) system tray items and their current status.",
            json!({ "type": "object", "properties": {} }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "shell_kicker.notification.send",
            "Display a themed desktop notification.",
            json!({
                "type": "object",
                "required": ["app_name", "summary"],
                "properties": {
                    "app_name": { "type": "string" },
                    "summary": { "type": "string" },
                    "body": { "type": "string", "default": "" },
                    "urgency": { "type": "string", "enum": ["low", "normal", "critical"], "default": "normal" },
                    "timeout_ms": { "type": "integer", "minimum": 0 }
                }
            }),
        ),

        // app-files
        ToolDefinition::new(
            "app_files.dir.list",
            "List files and directories at the given path.",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "include_hidden": { "type": "boolean", "default": false }
                }
            }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "app_files.path.open",
            "Open a directory or file in app-files (new tab optional).",
            json!({
                "type": "object",
                "required": ["path"],
                "properties": {
                    "path": { "type": "string" },
                    "new_tab": { "type": "boolean", "default": false }
                }
            }),
        ),
        ToolDefinition::new(
            "app_files.batch.propose",
            "Propose a batch rename, move, mkdir, or delete plan and open the mandatory visual diff confirmation modal.",
            json!({
                "type": "object",
                "required": ["root_path", "summary", "operations"],
                "properties": {
                    "root_path": { "type": "string" },
                    "summary": { "type": "string" },
                    "operations": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["op"],
                            "properties": {
                                "op": { "type": "string", "enum": ["rename", "move", "delete", "create_dir"] },
                                "from": { "type": "string" },
                                "to": { "type": "string" },
                                "path": { "type": "string" }
                            }
                        }
                    }
                }
            }),
        )
        .with_annotations(ToolAnnotations {
            destructive_hint: true,
            requires_confirmation: true,
            ..Default::default()
        }),
        ToolDefinition::new(
            "app_files.batch.apply",
            "Execute a previously proposed batch operation using a user-approved confirmation_token.",
            json!({
                "type": "object",
                "required": ["proposal_id", "confirmation_token"],
                "properties": {
                    "proposal_id": { "type": "string" },
                    "confirmation_token": { "type": "string" }
                }
            }),
        )
        .with_annotations(ToolAnnotations {
            destructive_hint: true,
            requires_confirmation: true,
            ..Default::default()
        }),

        // app-amarok
        ToolDefinition::new(
            "app_amarok.playback.control",
            "Control music playback: play, pause, next, or seek to position_ms.",
            json!({
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["play", "pause", "next", "seek"] },
                    "track_id": { "type": "string" },
                    "position_ms": { "type": "integer", "minimum": 0 }
                }
            }),
        ),
        ToolDefinition::new(
            "app_amarok.library.search",
            "Search the local Amarok SQLite music library by title, artist, album, or genre.",
            json!({
                "type": "object",
                "required": ["query"],
                "properties": {
                    "query": { "type": "string" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "default": 25 }
                }
            }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "app_amarok.playlist.queue_mood",
            "Generate and queue a mood-based playlist from the local collection.",
            json!({
                "type": "object",
                "required": ["mood"],
                "properties": {
                    "mood": { "type": "string" },
                    "max_tracks": { "type": "integer", "minimum": 1, "maximum": 100, "default": 20 },
                    "replace_queue": { "type": "boolean", "default": false }
                }
            }),
        ),

        // plugin-host
        ToolDefinition::new(
            "plugin_host.plugin.list",
            "List installed plugins and their runtime status, optionally filtered by slot.",
            json!({
                "type": "object",
                "properties": {
                    "slot": {
                        "type": "string",
                        "enum": ["kicker-applet", "krunner-provider", "files-action", "amarok-panel"]
                    }
                }
            }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "plugin_host.plugin.install",
            "Install and validate a declarative plugin.toml package from a local path or repository.",
            json!({
                "type": "object",
                "required": ["source"],
                "properties": {
                    "source": { "type": "string" },
                    "enable": { "type": "boolean", "default": true }
                }
            }),
        ),
        ToolDefinition::new(
            "plugin_host.plugin.set_enabled",
            "Enable or disable an installed plugin by plugin_id.",
            json!({
                "type": "object",
                "required": ["plugin_id", "enabled"],
                "properties": {
                    "plugin_id": { "type": "string" },
                    "enabled": { "type": "boolean" }
                }
            }),
        ),
        ToolDefinition::new(
            "plugin_host.slot.invoke",
            "Invoke an action on an isolated plugin bound to a specific extension slot.",
            json!({
                "type": "object",
                "required": ["plugin_id", "slot", "action"],
                "properties": {
                    "plugin_id": { "type": "string" },
                    "slot": {
                        "type": "string",
                        "enum": ["kicker-applet", "krunner-provider", "files-action", "amarok-panel"]
                    },
                    "action": { "type": "string" },
                    "payload": { "type": "object" }
                }
            }),
        ),

        // ai-hub native helpers
        ToolDefinition::new(
            "ai_hub.theme.generate",
            "Generate a validated theme-engine ThemeManifest .toml from a natural-language mood/color description.",
            json!({
                "type": "object",
                "required": ["description"],
                "properties": {
                    "description": { "type": "string" }
                }
            }),
        )
        .with_annotations(read_only_annotations()),
        ToolDefinition::new(
            "ai_hub.provider.complete",
            "Route a prompt to a configured LLM provider (claude_code, gemini, cursor, ollama).",
            json!({
                "type": "object",
                "required": ["prompt"],
                "properties": {
                    "prompt": { "type": "string" },
                    "provider": { "type": "string", "enum": ["claude_code", "gemini", "cursor", "ollama", "mock"] },
                    "system": { "type": "string" },
                    "model": { "type": "string" }
                }
            }),
        ),
    ]
}
