//! Live `KRunnerAi` controller unifying query routing, `ProcessPluginHost` execution,
//! `McpServer` tool dispatch, `SelectionActionMenu`, and themed offscreen rendering.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use krystal_protocol::{IpcError, ToolCall, ToolResult};
use plugin_host::{PluginError, PluginRegistry, PluginSlot, PluginStatus, ProcessPluginHost};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, SemanticWidget, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use thiserror::Error;
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::krunner::{KRunnerAi, KRunnerError, QueryRoute, RoutedQuery};
use crate::mcp::{McpServer, ServiceDispatcher, UnixSocketDispatcher};
use crate::providers::ProviderRouter;
use crate::selection::{
    SelectionAction, SelectionActionMenu, SelectionError, default_quick_notes_path,
};

/// Errors produced by [`LiveKRunnerController`].
#[derive(Debug, Error)]
pub enum LiveKRunnerError {
    #[error("krunner routing error: {0}")]
    Route(#[from] KRunnerError),

    #[error("plugin host error: {0}")]
    Plugin(#[from] PluginError),

    #[error("MCP dispatch error ({}): {}", .0.code, .0.message)]
    Mcp(IpcError),

    #[error("selection action error: {0}")]
    Selection(#[from] SelectionError),

    #[error("theme render error: {0}")]
    Theme(#[from] ThemeError),

    #[error("no selectable result available for execution")]
    NoSelection,

    #[error("destructive batch action requires explicit confirmation before execution")]
    ConfirmationRequired { tool_calls: Vec<ToolCall> },

    #[error("failed to launch application '{command}': {reason}")]
    AppLaunchFailed { command: String, reason: String },

    #[error("tokio runtime error: {0}")]
    Runtime(#[from] std::io::Error),
}

impl From<IpcError> for LiveKRunnerError {
    fn from(err: IpcError) -> Self {
        Self::Mcp(err)
    }
}

/// Configuration for [`LiveKRunnerController`].
#[derive(Debug, Clone)]
pub struct LiveKRunnerConfig {
    /// Directory scanned for `*/plugin.toml` manifests (`calc-convert`, `quick-notes`, `system-toggle`).
    pub plugins_dir: PathBuf,
    /// Optional override for `quick-notes` Markdown file path.
    pub notes_file: Option<PathBuf>,
    /// When `true`, `DirectCommand` routes record the launch without spawning a child OS process.
    pub dry_run_apps: bool,
    /// Passed as `dry_run` to `system-toggle` `krunner.run` calls.
    pub dry_run_toggles: bool,
}

impl Default for LiveKRunnerConfig {
    fn default() -> Self {
        Self {
            plugins_dir: PathBuf::from("plugins"),
            notes_file: None,
            dry_run_apps: false,
            dry_run_toggles: true,
        }
    }
}

/// Category of a rendered result row in the live KRunner dropdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KRunnerResultKind {
    AppLaunch,
    PluginMatch,
    McpToolCall,
    SelectionAction,
}

/// Single interactive result row displayed by `LiveKRunnerController`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KRunnerResultItem {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    pub kind: KRunnerResultKind,
    pub payload: Value,
}

/// Outcome of pressing `Enter` (`execute_selected`) on the active KRunner route.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveKRunnerExecution {
    DirectCommand {
        command: String,
        args: Vec<String>,
        pid: Option<u32>,
        dry_run: bool,
    },
    PluginExecuted {
        plugin_id: String,
        method: String,
        result: Value,
        used_fallback: bool,
    },
    McpPlanExecuted {
        prompt: String,
        results: Vec<ToolResult>,
    },
    SelectionExecuted {
        action: SelectionAction,
        output: String,
    },
}

/// Stateful controller unifying `KRunnerAi`, `McpServer`, `ProcessPluginHost`, and `SelectionActionMenu`.
pub struct LiveKRunnerController {
    krunner: KRunnerAi,
    mcp_server: Arc<McpServer>,
    plugin_host: ProcessPluginHost,
    plugin_registry: PluginRegistry,
    selection_menu: SelectionActionMenu,
    config: LiveKRunnerConfig,
    query: String,
    last_route: Option<RoutedQuery>,
    results: Vec<KRunnerResultItem>,
    selected_index: usize,
    confirmed_destructive_plan: bool,
}

impl LiveKRunnerController {
    /// Creates a [`LiveKRunnerController`] backed by `mcp_server` and scanning `config.plugins_dir`
    /// if present.
    pub fn new(
        manifest: ThemeManifest,
        mcp_server: Arc<McpServer>,
        config: LiveKRunnerConfig,
    ) -> Self {
        let mut plugin_registry = PluginRegistry::new();
        if config.plugins_dir.is_dir() {
            let _ = plugin_registry.scan_dir(&config.plugins_dir);
        }
        let notes_path = config
            .notes_file
            .clone()
            .unwrap_or_else(default_quick_notes_path);

        Self {
            krunner: KRunnerAi::with_defaults(manifest),
            mcp_server,
            plugin_host: ProcessPluginHost::new(),
            plugin_registry,
            selection_menu: SelectionActionMenu::new(notes_path),
            config,
            query: String::new(),
            last_route: None,
            results: Vec::new(),
            selected_index: 0,
            confirmed_destructive_plan: false,
        }
    }

    /// Creates a [`LiveKRunnerController`] wired to live `$XDG_RUNTIME_DIR/krystal/*.sock` services
    /// via [`UnixSocketDispatcher`].
    pub fn with_live_unix_sockets(manifest: ThemeManifest, config: LiveKRunnerConfig) -> Self {
        let dispatcher: Arc<dyn ServiceDispatcher> = Arc::new(UnixSocketDispatcher::new());
        let router = Arc::new(ProviderRouter::with_defaults());
        let mcp_server = Arc::new(McpServer::new(dispatcher, router));
        Self::new(manifest, mcp_server, config)
    }

    /// Returns the underlying [`KRunnerAi`] instance.
    #[must_use]
    pub fn krunner(&self) -> &KRunnerAi {
        &self.krunner
    }

    /// Returns the current query string.
    #[must_use]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Returns the most recent [`RoutedQuery`], if any.
    #[must_use]
    pub fn last_route(&self) -> Option<&RoutedQuery> {
        self.last_route.as_ref()
    }

    /// Returns the current list of result rows.
    #[must_use]
    pub fn results(&self) -> &[KRunnerResultItem] {
        &self.results
    }

    /// Returns the currently highlighted result index.
    #[must_use]
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns the embedded [`SelectionActionMenu`].
    #[must_use]
    pub fn selection_menu(&self) -> &SelectionActionMenu {
        &self.selection_menu
    }

    /// Returns a mutable reference to the embedded [`SelectionActionMenu`].
    pub fn selection_menu_mut(&mut self) -> &mut SelectionActionMenu {
        &mut self.selection_menu
    }

    /// Updates the active [`ThemeManifest`] on live theme reload.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.krunner.set_theme(manifest);
    }

    /// Marks the currently routed destructive MCP plan as explicitly confirmed by the user.
    pub fn confirm_destructive_plan(&mut self) {
        self.confirmed_destructive_plan = true;
    }

    /// Moves keyboard highlight to the next result row (wrapping around).
    pub fn select_next(&mut self) {
        if !self.results.is_empty() {
            self.selected_index = (self.selected_index + 1) % self.results.len();
        }
    }

    /// Moves keyboard highlight to the previous result row (wrapping around).
    pub fn select_prev(&mut self) {
        if !self.results.is_empty() {
            self.selected_index = if self.selected_index == 0 {
                self.results.len() - 1
            } else {
                self.selected_index - 1
            };
        }
    }

    /// Sets the highlighted result row index if within bounds.
    pub fn select_index(&mut self, index: usize) -> bool {
        if index < self.results.len() {
            self.selected_index = index;
            true
        } else {
            false
        }
    }

    /// Fast synchronous routing wrapper around [`KRunnerAi::route`] (`< 50ms`).
    pub fn route_query(&self, raw_query: &str) -> Result<RoutedQuery, KRunnerError> {
        self.krunner.route(raw_query)
    }

    /// Updates the interactive input buffer, routes via `KRunnerAi::route` (`< 50ms`), and
    /// populates live result rows (including live `calc-convert` / `system-toggle` evaluation).
    pub async fn update_query(
        &mut self,
        raw_query: impl Into<String>,
    ) -> Result<&[KRunnerResultItem], LiveKRunnerError> {
        self.query = raw_query.into();
        self.selected_index = 0;
        self.confirmed_destructive_plan = false;

        if self.query.trim().is_empty() {
            self.last_route = None;
            self.results.clear();
            return Ok(&self.results);
        }

        let routed = self.krunner.route(&self.query)?;
        let items = self.build_results_for_route(&routed.route).await;
        self.last_route = Some(routed);
        self.results = items;
        Ok(&self.results)
    }

    /// Executes the currently selected route/item (simulating pressing `Enter`).
    pub async fn execute_selected(&mut self) -> Result<LiveKRunnerExecution, LiveKRunnerError> {
        let routed = self
            .last_route
            .clone()
            .ok_or(LiveKRunnerError::NoSelection)?;
        let selected_item = self.results.get(self.selected_index).cloned();

        match routed.route {
            QueryRoute::DirectCommand { command, args, .. } => {
                if self.config.dry_run_apps {
                    return Ok(LiveKRunnerExecution::DirectCommand {
                        command,
                        args,
                        pid: None,
                        dry_run: true,
                    });
                }
                let child = Command::new(&command).args(&args).spawn().map_err(|err| {
                    LiveKRunnerError::AppLaunchFailed {
                        command: command.clone(),
                        reason: err.to_string(),
                    }
                })?;
                Ok(LiveKRunnerExecution::DirectCommand {
                    command,
                    args,
                    pid: Some(child.id()),
                    dry_run: false,
                })
            }
            QueryRoute::PluginQuery {
                plugin_id,
                action,
                query,
                payload,
                ..
            } => {
                self.execute_plugin_route(
                    &plugin_id,
                    &action,
                    &query,
                    &payload,
                    selected_item.as_ref(),
                )
                .await
            }
            QueryRoute::NaturalLanguagePlan {
                original_prompt,
                tool_calls,
                requires_confirmation,
            } => {
                if requires_confirmation && !self.confirmed_destructive_plan {
                    return Err(LiveKRunnerError::ConfirmationRequired { tool_calls });
                }
                let mut results = Vec::with_capacity(tool_calls.len());
                for call in &tool_calls {
                    let res = self.mcp_server.dispatch_tool_call(call).await?;
                    results.push(res);
                }
                Ok(LiveKRunnerExecution::McpPlanExecuted {
                    prompt: original_prompt,
                    results,
                })
            }
        }
    }

    /// Renders the current `LiveKRunnerController` state offscreen at `ctx.scale_factor` using
    /// [`VectorThemeRenderer`] and [`TextEngine`] (`cosmic-text`).
    pub fn render_offscreen(&self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        render_krunner_offscreen(
            &self.krunner,
            ctx,
            &self.query,
            &self.results,
            self.selected_index,
        )
    }

    /// Returns the measured routing latency of the last query, if any.
    #[must_use]
    pub fn last_routing_time(&self) -> Option<Duration> {
        self.last_route.as_ref().map(|r| r.routing_time)
    }

    async fn build_results_for_route(&mut self, route: &QueryRoute) -> Vec<KRunnerResultItem> {
        match route {
            QueryRoute::DirectCommand {
                command,
                args,
                app,
                confidence,
            } => {
                let title = app
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| command.clone());
                let icon = app
                    .as_ref()
                    .map(|a| a.icon.clone())
                    .unwrap_or_else(|| "system-run".to_string());
                let cmd_line = if args.is_empty() {
                    command.clone()
                } else {
                    format!("{command} {}", args.join(" "))
                };
                vec![KRunnerResultItem {
                    id: format!("app:{command}"),
                    title,
                    subtitle: format!("Launch {cmd_line} ({:.0}%)", confidence * 100.0),
                    icon,
                    kind: KRunnerResultKind::AppLaunch,
                    payload: json!({ "command": command, "args": args }),
                }]
            }
            QueryRoute::PluginQuery {
                plugin_id,
                action,
                query,
                payload,
                ..
            } => {
                if let Some(matches) = self.query_plugin_live(plugin_id, query).await
                    && !matches.is_empty()
                {
                    return matches;
                }
                self.fallback_plugin_results(plugin_id, action, query, payload)
            }
            QueryRoute::NaturalLanguagePlan {
                tool_calls,
                requires_confirmation,
                ..
            } => tool_calls
                .iter()
                .enumerate()
                .map(|(idx, call)| {
                    let badge = if *requires_confirmation {
                        " [requires confirmation]"
                    } else {
                        ""
                    };
                    KRunnerResultItem {
                        id: format!("mcp:{}:{idx}", call.name),
                        title: format!("{}{badge}", call.name),
                        subtitle: call.arguments.to_string(),
                        icon: "system-run".to_string(),
                        kind: KRunnerResultKind::McpToolCall,
                        payload: serde_json::to_value(call).unwrap_or(Value::Null),
                    }
                })
                .collect(),
        }
    }

    async fn query_plugin_live(
        &mut self,
        plugin_id: &str,
        query: &str,
    ) -> Option<Vec<KRunnerResultItem>> {
        let resolved_id = self.resolve_plugin_id(plugin_id)?;
        self.ensure_plugin_spawned(&resolved_id).ok()?;

        let rpc_query =
            if plugin_id == "quick-notes" && !query.to_ascii_lowercase().starts_with("nota:") {
                format!("nota: {query}")
            } else {
                query.to_string()
            };

        let resp = self
            .plugin_host
            .call(&resolved_id, "krunner.query", json!({ "query": rpc_query }))
            .await
            .ok()?;

        let matches = resp
            .result?
            .get("matches")?
            .as_array()?
            .iter()
            .filter_map(|m| {
                let id = m.get("id")?.as_str()?.to_string();
                let title = m.get("title")?.as_str()?.to_string();
                let subtitle = m
                    .get("subtitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let icon = m
                    .get("icon")
                    .and_then(Value::as_str)
                    .unwrap_or("application-x-executable")
                    .to_string();
                Some(KRunnerResultItem {
                    id,
                    title,
                    subtitle,
                    icon,
                    kind: KRunnerResultKind::PluginMatch,
                    payload: m.clone(),
                })
            })
            .collect();

        Some(matches)
    }

    fn fallback_plugin_results(
        &self,
        plugin_id: &str,
        action: &str,
        query: &str,
        payload: &Value,
    ) -> Vec<KRunnerResultItem> {
        if plugin_id == "calc-convert"
            && let Some(evaluated) = evaluate_calc_convert_fallback(query)
        {
            return vec![KRunnerResultItem {
                id: format!("calc-convert:fallback:{query}"),
                title: evaluated.title,
                subtitle: evaluated.subtitle,
                icon: "accessories-calculator".to_string(),
                kind: KRunnerResultKind::PluginMatch,
                payload: json!({ "copy_text": evaluated.copy_text, "fallback": true }),
            }];
        }

        if plugin_id == "quick-notes" {
            return vec![KRunnerResultItem {
                id: "quick-notes:append".to_string(),
                title: format!("Save note: {query}"),
                subtitle: format!(
                    "Append timestamped Markdown entry to {}",
                    self.selection_menu.quick_notes_path().display()
                ),
                icon: "knotes".to_string(),
                kind: KRunnerResultKind::PluginMatch,
                payload: payload.clone(),
            }];
        }

        vec![KRunnerResultItem {
            id: format!("{plugin_id}:{action}"),
            title: format!("{plugin_id}: {query}"),
            subtitle: format!("Execute plugin action '{action}'"),
            icon: "preferences-system".to_string(),
            kind: KRunnerResultKind::PluginMatch,
            payload: payload.clone(),
        }]
    }

    async fn execute_plugin_route(
        &mut self,
        plugin_id: &str,
        _action: &str,
        query: &str,
        payload: &Value,
        selected_item: Option<&KRunnerResultItem>,
    ) -> Result<LiveKRunnerExecution, LiveKRunnerError> {
        let mut rpc_params = match plugin_id {
            "calc-convert" => json!({ "query": query }),
            "quick-notes" => {
                let text = payload.get("text").and_then(Value::as_str).unwrap_or(query);
                json!({ "text": text, "query": format!("nota: {text}") })
            }
            "system-toggle" => {
                let action_id = selected_item
                    .map(|item| item.id.clone())
                    .unwrap_or_else(|| {
                        let target = payload
                            .get("target")
                            .and_then(Value::as_str)
                            .unwrap_or(query);
                        format!("{target}:toggle")
                    });
                json!({
                    "action_id": action_id,
                    "dry_run": self.config.dry_run_toggles,
                })
            }
            _ => payload.clone(),
        };

        if let Some(resolved_id) = self.resolve_plugin_id(plugin_id)
            && self.ensure_plugin_spawned(&resolved_id).is_ok()
            && let Ok(resp) = self
                .plugin_host
                .call(&resolved_id, "krunner.run", rpc_params.take())
                .await
            && let Some(result) = resp.result
        {
            return Ok(LiveKRunnerExecution::PluginExecuted {
                plugin_id: resolved_id,
                method: "krunner.run".to_string(),
                result,
                used_fallback: false,
            });
        }

        // Deterministic fallback when plugin binary is not present or failed to spawn.
        match plugin_id {
            "calc-convert" => {
                let eval = evaluate_calc_convert_fallback(query).ok_or_else(|| {
                    LiveKRunnerError::Route(KRunnerError::UnrecognizedQuery(query.to_string()))
                })?;
                Ok(LiveKRunnerExecution::PluginExecuted {
                    plugin_id: "org.krystal.calc-convert".to_string(),
                    method: "krunner.run".to_string(),
                    result: json!({ "executed": true, "copied_text": eval.copy_text }),
                    used_fallback: true,
                })
            }
            "quick-notes" => {
                let text = payload.get("text").and_then(Value::as_str).unwrap_or(query);
                let saved = crate::selection::save_quick_note(
                    self.selection_menu.quick_notes_path(),
                    text,
                    crate::selection::SelectionOrigin::Clipboard,
                )?;
                Ok(LiveKRunnerExecution::PluginExecuted {
                    plugin_id: "org.krystal.quick-notes".to_string(),
                    method: "krunner.run".to_string(),
                    result: json!({
                        "saved": true,
                        "path": saved.path,
                        "entry": saved.entry,
                    }),
                    used_fallback: true,
                })
            }
            other => Err(LiveKRunnerError::Plugin(PluginError::NotFound(
                other.to_string(),
            ))),
        }
    }

    fn resolve_plugin_id(&self, short_or_full: &str) -> Option<String> {
        if self.plugin_registry.get(short_or_full).is_some() {
            return Some(short_or_full.to_string());
        }
        let prefixed = format!("org.krystal.{short_or_full}");
        if self.plugin_registry.get(&prefixed).is_some() {
            return Some(prefixed);
        }
        self.plugin_registry
            .list_by_slot(PluginSlot::KRunnerProvider)
            .into_iter()
            .find(|p| p.manifest.plugin.id.ends_with(short_or_full))
            .map(|p| p.manifest.plugin.id.clone())
    }

    fn ensure_plugin_spawned(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        if self.plugin_host.status(plugin_id) == Some(PluginStatus::Running) {
            return Ok(());
        }
        let plugin = self
            .plugin_registry
            .get(plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_string()))?
            .clone();

        let mut extra_args = Vec::new();
        if plugin_id.ends_with("quick-notes")
            && let Some(notes_file) = &self.config.notes_file
        {
            extra_args.push("--notes-file".to_string());
            extra_args.push(notes_file.to_string_lossy().to_string());
        }
        self.plugin_host.spawn_with_args(&plugin, &extra_args)
    }
}

const KEYSYM_BACKSPACE: u32 = 0xff08;
const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_KP_ENTER: u32 = 0xff8d;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_DOWN: u32 = 0xff54;

/// Interactive Wayland/headless [`WindowApp`] wrapper around [`LiveKRunnerController`].
pub struct LiveKRunnerWindow {
    controller: LiveKRunnerController,
    runtime: tokio::runtime::Runtime,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    last_execution: Option<LiveKRunnerExecution>,
    last_error: Option<String>,
    dismissed: bool,
    exit_on_dismiss: bool,
}

impl LiveKRunnerWindow {
    /// Creates a new [`LiveKRunnerWindow`] wrapping `controller`.
    pub fn new(controller: LiveKRunnerController) -> Result<Self, LiveKRunnerError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        Ok(Self {
            controller,
            runtime,
            logical_width: 680,
            logical_height: 420,
            scale_factor: 1.0,
            last_execution: None,
            last_error: None,
            dismissed: false,
            exit_on_dismiss: false,
        })
    }

    /// Configures whether pressing `Escape` exits the process (for live Wayland launcher mode).
    #[must_use]
    pub fn with_exit_on_dismiss(mut self, exit_on_dismiss: bool) -> Self {
        self.exit_on_dismiss = exit_on_dismiss;
        self
    }

    /// Populates an initial query on the controller before the first frame.
    #[must_use]
    pub fn with_initial_query(mut self, query: impl Into<String>) -> Self {
        let q = query.into();
        if !q.is_empty() {
            self.set_query(q);
        }
        self
    }

    /// Returns a shared reference to the underlying [`LiveKRunnerController`].
    #[must_use]
    pub fn controller(&self) -> &LiveKRunnerController {
        &self.controller
    }

    /// Returns a mutable reference to the underlying [`LiveKRunnerController`].
    pub fn controller_mut(&mut self) -> &mut LiveKRunnerController {
        &mut self.controller
    }

    /// Returns the most recent execution outcome, if any.
    #[must_use]
    pub fn last_execution(&self) -> Option<&LiveKRunnerExecution> {
        self.last_execution.as_ref()
    }

    /// Returns the most recent execution/query error message, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns `true` if the user pressed `Escape` to dismiss the window.
    #[must_use]
    pub fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    /// Updates the query on the underlying controller synchronously.
    pub fn set_query(&mut self, query: impl Into<String>) {
        let q = query.into();
        match self.runtime.block_on(self.controller.update_query(q)) {
            Ok(_) => {
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
    }

    /// Executes the currently selected KRunner result synchronously.
    pub fn execute_selected(&mut self) {
        match self.runtime.block_on(self.controller.execute_selected()) {
            Ok(exec) => {
                self.last_execution = Some(exec);
                self.last_error = None;
            }
            Err(err) => {
                self.last_error = Some(err.to_string());
            }
        }
    }

    fn current_render_context(&self) -> RenderContext {
        let scale = if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        };
        let phys_w = ((self.logical_width.max(1) as f32) * scale)
            .round()
            .max(1.0) as u32;
        let phys_h = ((self.logical_height.max(1) as f32) * scale)
            .round()
            .max(1.0) as u32;
        RenderContext::new(scale, phys_w, phys_h)
    }

    fn row_index_at_logical_pos(&self, logical_x: f64, logical_y: f64) -> Option<usize> {
        let ctx = self.current_render_context();
        let layout = self
            .controller
            .krunner()
            .compute_layout(&ctx, self.controller.results().len());
        let results_rect = layout.results_rect?;
        let offset_x = layout.window_rect.x;
        let offset_y = layout.window_rect.y;
        let frame_x = ((ctx.physical_width as i32 - layout.window_rect.width as i32) / 2).max(0);
        let frame_y = ((ctx.physical_height as i32 - layout.window_rect.height as i32) / 5).max(0);

        let px = (logical_x * f64::from(ctx.scale_factor)).round() as i32;
        let py = (logical_y * f64::from(ctx.scale_factor)).round() as i32;

        let local_x = frame_x + (results_rect.x - offset_x);
        let local_y = frame_y + (results_rect.y - offset_y);
        let row_w = results_rect.width as i32;
        let row_h = layout.row_height_px.max(1) as i32;

        if px < local_x || px >= local_x + row_w {
            return None;
        }
        let visible_rows = self.controller.results().len().min(8);
        for idx in 0..visible_rows {
            let y0 = local_y + (idx as i32) * row_h;
            if py >= y0 && py < y0 + row_h {
                return Some(idx);
            }
        }
        None
    }
}

impl WindowApp for LiveKRunnerWindow {
    fn title(&self) -> &str {
        "KRunner AI"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let krunner_pixmap = self.controller.render_offscreen(ctx)?;
        if krunner_pixmap.width() == ctx.physical_width
            && krunner_pixmap.height() == ctx.physical_height
        {
            return Ok(krunner_pixmap);
        }

        let mut frame = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| {
                ThemeError::Render("failed to allocate krunner frame pixmap".to_string())
            })?;
        let x = ((ctx.physical_width as i32 - krunner_pixmap.width() as i32) / 2).max(0);
        let y = ((ctx.physical_height as i32 - krunner_pixmap.height() as i32) / 5).max(0);
        frame.draw_pixmap(
            x,
            y,
            krunner_pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        Ok(frame)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                if let Some(idx) = self.row_index_at_logical_pos(event.x, event.y)
                    && idx != self.controller.selected_index()
                {
                    return self.controller.select_index(idx);
                }
                false
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                if let Some(idx) = self.row_index_at_logical_pos(event.x, event.y) {
                    self.controller.select_index(idx);
                    self.execute_selected();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        match event.keysym {
            KEYSYM_UP => {
                self.controller.select_prev();
                true
            }
            KEYSYM_DOWN => {
                self.controller.select_next();
                true
            }
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                self.execute_selected();
                true
            }
            KEYSYM_ESCAPE => {
                self.dismissed = true;
                if self.exit_on_dismiss {
                    std::process::exit(0);
                }
                true
            }
            KEYSYM_BACKSPACE => {
                let mut next = self.controller.query().to_string();
                if next.pop().is_some() {
                    self.set_query(next);
                    true
                } else {
                    false
                }
            }
            _ => {
                if !event.modifiers.ctrl
                    && !event.modifiers.alt
                    && !event.modifiers.logo
                    && let Some(utf8) = event.utf8.as_deref()
                    && !utf8.is_empty()
                    && utf8.chars().all(|c| !c.is_control())
                {
                    let mut next = self.controller.query().to_string();
                    next.push_str(utf8);
                    self.set_query(next);
                    return true;
                }
                false
            }
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
    }
}

/// Renders `KRunnerAi` offscreen at `ctx.scale_factor` using [`VectorThemeRenderer`] and
/// [`TextEngine`] (`cosmic-text`), with zero hardcoded colors, radii, or fonts.
pub fn render_krunner_offscreen(
    krunner: &KRunnerAi,
    ctx: &RenderContext,
    query: &str,
    results: &[KRunnerResultItem],
    selected_index: usize,
) -> Result<Pixmap, ThemeError> {
    let manifest = krunner.manifest();
    let layout = krunner.compute_layout(ctx, results.len());
    let renderer = VectorThemeRenderer::new(manifest.clone());
    let mut text_engine = TextEngine::from_manifest(manifest);

    let win_w = layout.window_rect.width.max(1);
    let win_h = layout.window_rect.height.max(1);
    let mut canvas = renderer.render_surface_to_pixmap(
        ctx,
        SemanticSurface::WindowFrame { active: true },
        RenderRect {
            x: 0,
            y: 0,
            width: win_w,
            height: win_h,
        },
    )?;

    let offset_x = layout.window_rect.x;
    let offset_y = layout.window_rect.y;

    // 1. Render input box surface (`SemanticSurface::Panel`).
    let input_local = RenderRect {
        x: layout.input_rect.x - offset_x,
        y: layout.input_rect.y - offset_y,
        width: layout.input_rect.width.max(1),
        height: layout.input_rect.height.max(1),
    };
    let input_pixmap =
        renderer.render_surface_to_pixmap(ctx, SemanticSurface::Panel, input_local)?;
    canvas.draw_pixmap(
        input_local.x,
        input_local.y,
        input_pixmap.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );

    let text_rgba = hex_to_rgba_bytes(&layout.colors.text)?;
    let muted_rgba = blend_rgba_bytes(text_rgba, hex_to_rgba_bytes(&layout.colors.surface)?, 0.45);
    let highlight_rgba = hex_to_rgba_bytes(&layout.colors.highlight)?;

    let input_style = TextStyle::from_manifest(manifest).with_size_multiplier(1.15);
    let input_display = if query.is_empty() {
        "KRunner AI — type app, math, 'nota: ...', or command"
    } else {
        query
    };
    let input_color = if query.is_empty() {
        muted_rgba
    } else {
        text_rgba
    };
    let rasterized_input = text_engine.rasterize_text_with_style(
        input_display,
        &input_style,
        ctx.scale_factor,
        input_color,
    );
    let text_x = input_local.x + layout.padding_px as i32;
    let text_y =
        input_local.y + ((input_local.height as i32 - rasterized_input.height as i32) / 2).max(0);
    blit_rgba_clipped(
        &mut canvas,
        &rasterized_input.pixels,
        rasterized_input.width,
        rasterized_input.height,
        text_x,
        text_y,
    );

    // 2. Render result rows.
    if let Some(results_rect) = layout.results_rect {
        let title_style = TextStyle::from_manifest(manifest);
        let subtitle_style = TextStyle::from_manifest(manifest).with_size_multiplier(0.85);

        for (idx, item) in results.iter().take(8).enumerate() {
            let row_x = results_rect.x - offset_x;
            let row_y = (results_rect.y - offset_y) + (idx as u32 * layout.row_height_px) as i32;
            let row_w = results_rect.width.max(1);
            let row_h = layout.row_height_px.max(1);
            let row_rect = RenderRect {
                x: row_x,
                y: row_y,
                width: row_w,
                height: row_h,
            };

            let is_selected = idx == selected_index;
            let row_pixmap = if is_selected {
                renderer.render_widget_to_pixmap(
                    ctx,
                    SemanticWidget::Button {
                        label: item.title.clone(),
                        pressed: false,
                        hovered: true,
                        focused: true,
                    },
                    row_rect,
                )?
            } else {
                renderer.render_surface_to_pixmap(ctx, SemanticSurface::Card, row_rect)?
            };
            canvas.draw_pixmap(
                row_x,
                row_y,
                row_pixmap.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );

            let title_color = if is_selected {
                highlight_rgba
            } else {
                text_rgba
            };
            let title_raster = text_engine.rasterize_text_with_style(
                &item.title,
                &title_style,
                ctx.scale_factor,
                title_color,
            );
            let sub_raster = text_engine.rasterize_text_with_style(
                &item.subtitle,
                &subtitle_style,
                ctx.scale_factor,
                muted_rgba,
            );

            let content_x = row_x + layout.padding_px as i32;
            let title_y = row_y + (layout.padding_px / 2) as i32;
            let sub_y = title_y + title_raster.height as i32 + 2;

            blit_rgba_clipped(
                &mut canvas,
                &title_raster.pixels,
                title_raster.width,
                title_raster.height,
                content_x,
                title_y,
            );
            blit_rgba_clipped(
                &mut canvas,
                &sub_raster.pixels,
                sub_raster.width,
                sub_raster.height,
                content_x,
                sub_y,
            );
        }
    }

    Ok(canvas)
}

/// Renders [`SelectionActionMenu`] offscreen at `ctx.scale_factor` using [`VectorThemeRenderer`]
/// and [`TextEngine`] (`cosmic-text`), with zero hardcoded colors, radii, or fonts.
pub fn render_selection_menu_offscreen(
    menu: &SelectionActionMenu,
    manifest: &ThemeManifest,
    ctx: &RenderContext,
    anchor_x: i32,
    anchor_y: i32,
) -> Result<Pixmap, ThemeError> {
    let layout = menu
        .compute_layout(manifest, ctx, anchor_x, anchor_y)
        .map_err(|err| ThemeError::Render(err.to_string()))?;
    let renderer = VectorThemeRenderer::new(manifest.clone());
    let mut text_engine = TextEngine::from_manifest(manifest);

    let mut frame =
        Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1)).ok_or_else(|| {
            ThemeError::Render("failed to allocate selection menu pixmap".to_string())
        })?;

    let win_pixmap = renderer.render_surface_to_pixmap(
        ctx,
        SemanticSurface::WindowFrame { active: true },
        RenderRect {
            x: 0,
            y: 0,
            width: layout.bounds.width.max(1),
            height: layout.bounds.height.max(1),
        },
    )?;
    frame.draw_pixmap(
        layout.bounds.x,
        layout.bounds.y,
        win_pixmap.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );

    let header_pixmap = renderer.render_surface_to_pixmap(
        ctx,
        SemanticSurface::Titlebar { active: true },
        RenderRect {
            x: 0,
            y: 0,
            width: layout.header_bounds.width.max(1),
            height: layout.header_bounds.height.max(1),
        },
    )?;
    frame.draw_pixmap(
        layout.header_bounds.x,
        layout.header_bounds.y,
        header_pixmap.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );

    let text_rgba = hex_to_rgba_bytes(&layout.colors.text)?;
    let muted_rgba = blend_rgba_bytes(text_rgba, hex_to_rgba_bytes(&layout.colors.surface)?, 0.45);
    let highlight_rgba = hex_to_rgba_bytes(&layout.colors.highlight)?;

    let header_style = TextStyle::from_manifest(manifest).with_size_multiplier(0.95);
    let header_raster = text_engine.rasterize_text_with_style(
        &layout.preview_text,
        &header_style,
        ctx.scale_factor,
        text_rgba,
    );
    let pad_px = layout.padding.round().max(1.0) as i32;
    let header_text_x = layout.header_bounds.x + pad_px;
    let header_text_y = layout.header_bounds.y
        + ((layout.header_bounds.height as i32 - header_raster.height as i32) / 2).max(0);
    blit_rgba_clipped(
        &mut frame,
        &header_raster.pixels,
        header_raster.width,
        header_raster.height,
        header_text_x,
        header_text_y,
    );

    let label_style = TextStyle::from_manifest(manifest);
    let hint_style = TextStyle::from_manifest(manifest).with_size_multiplier(0.85);

    for item in &layout.items {
        let local_rect = RenderRect {
            x: 0,
            y: 0,
            width: item.bounds.width.max(1),
            height: item.bounds.height.max(1),
        };
        let row_pixmap = if item.selected {
            renderer.render_widget_to_pixmap(
                ctx,
                SemanticWidget::Button {
                    label: item.label.clone(),
                    pressed: false,
                    hovered: true,
                    focused: true,
                },
                local_rect,
            )?
        } else {
            renderer.render_surface_to_pixmap(ctx, SemanticSurface::Card, local_rect)?
        };
        frame.draw_pixmap(
            item.bounds.x,
            item.bounds.y,
            row_pixmap.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let label_color = if item.selected {
            highlight_rgba
        } else {
            text_rgba
        };
        let label_raster = text_engine.rasterize_text_with_style(
            &item.label,
            &label_style,
            ctx.scale_factor,
            label_color,
        );
        let label_y =
            item.bounds.y + ((item.bounds.height as i32 - label_raster.height as i32) / 2).max(0);
        blit_rgba_clipped(
            &mut frame,
            &label_raster.pixels,
            label_raster.width,
            label_raster.height,
            item.text_x,
            label_y,
        );

        let hint_raster = text_engine.rasterize_text_with_style(
            &item.shortcut_hint,
            &hint_style,
            ctx.scale_factor,
            muted_rgba,
        );
        let hint_x = (item.bounds.x + item.bounds.width as i32 - pad_px - hint_raster.width as i32)
            .max(item.text_x + label_raster.width as i32 + pad_px);
        let hint_y =
            item.bounds.y + ((item.bounds.height as i32 - hint_raster.height as i32) / 2).max(0);
        blit_rgba_clipped(
            &mut frame,
            &hint_raster.pixels,
            hint_raster.width,
            hint_raster.height,
            hint_x,
            hint_y,
        );
    }

    Ok(frame)
}

fn hex_to_rgba_bytes(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ])
}

fn blend_rgba_bytes(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let inv = 1.0 - t;
    [
        (a[0] as f32 * inv + b[0] as f32 * t).round() as u8,
        (a[1] as f32 * inv + b[1] as f32 * t).round() as u8,
        (a[2] as f32 * inv + b[2] as f32 * t).round() as u8,
        a[3],
    ]
}

/// Alpha-composites straight-alpha RGBA8 pixels onto `dst` (`tiny_skia::Pixmap` premultiplied RGBA8).
fn blit_rgba_clipped(dst: &mut Pixmap, src: &[u8], src_w: u32, src_h: u32, dst_x: i32, dst_y: i32) {
    if src_w == 0 || src_h == 0 || src.is_empty() {
        return;
    }
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let data = dst.data_mut();

    for sy in 0..src_h as i32 {
        let dy = dst_y + sy;
        if dy < 0 || dy >= dst_h {
            continue;
        }
        for sx in 0..src_w as i32 {
            let dx = dst_x + sx;
            if dx < 0 || dx >= dst_w {
                continue;
            }
            let s_idx = ((sy * src_w as i32 + sx) * 4) as usize;
            let sa = src[s_idx + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let d_idx = ((dy * dst_w + dx) * 4) as usize;
            let inv = 1.0 - sa;
            data[d_idx] = (src[s_idx] as f32 * sa + data[d_idx] as f32 * inv).round() as u8;
            data[d_idx + 1] =
                (src[s_idx + 1] as f32 * sa + data[d_idx + 1] as f32 * inv).round() as u8;
            data[d_idx + 2] =
                (src[s_idx + 2] as f32 * sa + data[d_idx + 2] as f32 * inv).round() as u8;
            data[d_idx + 3] = ((sa * 255.0) + data[d_idx + 3] as f32 * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

struct FallbackEval {
    title: String,
    subtitle: String,
    copy_text: String,
}

/// Deterministic offline fallback for `calc-convert` when the Python process plugin is not spawned.
fn evaluate_calc_convert_fallback(query: &str) -> Option<FallbackEval> {
    let trimmed = query.trim().trim_start_matches('=').trim();
    let lower = trimmed.to_ascii_lowercase();

    // Currency / unit conversion: "<amount> <src> (to|in|em|para) <dst>"
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    if tokens.len() == 4 && matches!(tokens[2], "to" | "in" | "em" | "para") {
        let amount: f64 = tokens[0].replace(',', ".").parse().ok()?;
        let src = tokens[1];
        let dst = tokens[3];

        let usd_rate = |code: &str| -> Option<f64> {
            match code {
                "usd" => Some(1.0),
                "brl" => Some(5.75),
                "eur" => Some(0.92),
                "gbp" => Some(0.79),
                "jpy" => Some(154.0),
                "cad" => Some(1.39),
                "aud" => Some(1.53),
                "chf" => Some(0.88),
                _ => None,
            }
        };

        if let (Some(sr), Some(dr)) = (usd_rate(src), usd_rate(dst)) {
            let res = (amount / sr) * dr;
            let formatted = format!("{res:.2}");
            return Some(FallbackEval {
                title: format!("{formatted} {}", dst.to_ascii_uppercase()),
                subtitle: format!(
                    "Offline reference rate: {amount} {} -> {formatted} {}",
                    src.to_ascii_uppercase(),
                    dst.to_ascii_uppercase()
                ),
                copy_text: formatted,
            });
        }
    }

    // Simple binary arithmetic fallback: "a op b"
    for op in ['+', '-', '*', '/'] {
        if let Some((lhs, rhs)) = trimmed.split_once(op)
            && let (Ok(a), Ok(b)) = (lhs.trim().parse::<f64>(), rhs.trim().parse::<f64>())
        {
            let val = match op {
                '+' => a + b,
                '-' => a - b,
                '*' => a * b,
                '/' if b != 0.0 => a / b,
                _ => return None,
            };
            let formatted = if (val - val.round()).abs() < 1e-9 {
                format!("{}", val.round() as i64)
            } else {
                format!("{val:.4}")
            };
            return Some(FallbackEval {
                title: formatted.clone(),
                subtitle: format!("= {trimmed}"),
                copy_text: formatted,
            });
        }
    }

    None
}

/// Discovers the workspace `plugins/` directory from CWD or `CARGO_MANIFEST_DIR`.
pub fn default_plugins_dir() -> PathBuf {
    let local = Path::new("plugins");
    if local.is_dir() {
        return local.to_path_buf();
    }
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("plugins")
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use theme_engine::ThemeLoader;

    use super::*;
    use crate::mcp::InMemoryDesktopDispatcher;
    use crate::providers::{MockProvider, ProviderKind};

    fn test_mcp_server() -> Arc<McpServer> {
        let dispatcher: Arc<dyn ServiceDispatcher> = Arc::new(InMemoryDesktopDispatcher::new());
        let mut router = ProviderRouter::with_defaults();
        router.register(Arc::new(MockProvider::with_response("ok")));
        let _ = router.set_default(ProviderKind::Mock);
        Arc::new(McpServer::new(dispatcher, Arc::new(router)))
    }

    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[tokio::test]
    async fn typing_250_usd_em_brl_routes_and_executes_calc_convert() {
        let temp_dir =
            std::env::temp_dir().join(format!("krystal-krunner-calc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let config = LiveKRunnerConfig {
            plugins_dir: workspace_root().join("plugins"),
            notes_file: Some(temp_dir.join("notes.md")),
            dry_run_apps: true,
            dry_run_toggles: true,
        };
        let mut controller =
            LiveKRunnerController::new(ThemeManifest::plastik_2026(), test_mcp_server(), config);

        let started = Instant::now();
        let results = controller
            .update_query("250 usd em brl")
            .await
            .expect("update_query should succeed");
        assert!(
            !results.is_empty(),
            "calc-convert must produce a result row"
        );
        assert!(
            results[0].title.contains("1437.50") && results[0].title.contains("BRL"),
            "unexpected calc-convert title: {}",
            results[0].title
        );
        assert!(
            controller
                .last_routing_time()
                .expect("routing_time")
                .as_millis()
                < 50,
            "routing must be < 50ms"
        );
        assert!(started.elapsed().as_secs() < 5);

        let exec = controller
            .execute_selected()
            .await
            .expect("execute calc-convert");
        match exec {
            LiveKRunnerExecution::PluginExecuted {
                plugin_id,
                method,
                result,
                ..
            } => {
                assert!(plugin_id.ends_with("calc-convert"));
                assert_eq!(method, "krunner.run");
                assert_eq!(result["copied_text"], "1437.50");
            }
            other => panic!("expected PluginExecuted, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn typing_nota_comprar_cafe_writes_via_quick_notes() {
        let temp_dir =
            std::env::temp_dir().join(format!("krystal-krunner-notes-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let notes_path = temp_dir.join("notes.md");

        let config = LiveKRunnerConfig {
            plugins_dir: workspace_root().join("plugins"),
            notes_file: Some(notes_path.clone()),
            dry_run_apps: true,
            dry_run_toggles: true,
        };
        let mut controller =
            LiveKRunnerController::new(ThemeManifest::plastik_2026(), test_mcp_server(), config);

        let results = controller
            .update_query("nota: comprar cafe")
            .await
            .expect("update_query should succeed");
        assert_eq!(results.len(), 1);
        assert!(results[0].title.contains("comprar cafe"));

        let exec = controller
            .execute_selected()
            .await
            .expect("execute quick-notes");
        match exec {
            LiveKRunnerExecution::PluginExecuted {
                plugin_id, result, ..
            } => {
                assert!(plugin_id.ends_with("quick-notes"));
                assert_eq!(result["saved"], true);
            }
            other => panic!("expected PluginExecuted, got {other:?}"),
        }

        let content = std::fs::read_to_string(&notes_path).expect("notes.md must exist");
        assert!(
            content.contains("comprar cafe"),
            "notes.md missing entry: {content}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn enter_dispatches_natural_language_mcp_tool_calls() {
        let config = LiveKRunnerConfig {
            plugins_dir: workspace_root().join("plugins"),
            notes_file: None,
            dry_run_apps: true,
            dry_run_toggles: true,
        };
        let mut controller =
            LiveKRunnerController::new(ThemeManifest::plastik_2026(), test_mcp_server(), config);

        let results = controller
            .update_query("switch theme to frutiger-aero")
            .await
            .expect("update_query");
        assert!(!results.is_empty());
        assert_eq!(results[0].kind, KRunnerResultKind::McpToolCall);

        let exec = controller.execute_selected().await.expect("execute MCP");
        match exec {
            LiveKRunnerExecution::McpPlanExecuted { results, .. } => {
                assert!(!results.is_empty());
                assert!(!results[0].is_error);
            }
            other => panic!("expected McpPlanExecuted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn offscreen_rendering_succeeds_across_all_four_theme_presets() {
        let presets = ThemeLoader::load_preset_dir(workspace_root().join("themes"))
            .expect("load 4 theme presets");
        assert_eq!(presets.len(), 4, "expected 4 theme presets in themes/");

        let ctx = RenderContext::new(1.5, 1920, 1080);
        for manifest in presets {
            let mut controller = LiveKRunnerController::new(
                manifest.clone(),
                test_mcp_server(),
                LiveKRunnerConfig {
                    plugins_dir: workspace_root().join("plugins"),
                    notes_file: None,
                    dry_run_apps: true,
                    dry_run_toggles: true,
                },
            );
            controller
                .update_query("250 usd em brl")
                .await
                .expect("query");

            let pixmap = controller
                .render_offscreen(&ctx)
                .unwrap_or_else(|e| panic!("render failed for preset '{}': {e}", manifest.id));
            assert!(pixmap.width() > 0 && pixmap.height() > 0);
            assert!(
                pixmap.data().iter().any(|&b| b != 0),
                "rendered pixmap for '{}' should contain non-zero pixels",
                manifest.id
            );
        }
    }

    #[test]
    fn live_krunner_window_renders_headless_at_1x_and_15x_and_handles_keys() {
        use theme_engine::{WindowHost, WindowModifiers};

        let config = LiveKRunnerConfig {
            plugins_dir: workspace_root().join("plugins"),
            notes_file: None,
            dry_run_apps: true,
            dry_run_toggles: true,
        };
        let controller =
            LiveKRunnerController::new(ThemeManifest::plastik_2026(), test_mcp_server(), config);
        let mut window = LiveKRunnerWindow::new(controller).expect("LiveKRunnerWindow::new");

        // Type "250 usd em brl" via key events
        for ch in "250 usd em brl".chars() {
            let redraw = window.on_key_event(WindowKeyEvent {
                state: WindowKeyState::Pressed,
                raw_code: 0,
                keysym: ch as u32,
                utf8: Some(ch.to_string()),
                modifiers: WindowModifiers::default(),
            });
            assert!(redraw);
        }
        assert_eq!(window.controller().query(), "250 usd em brl");
        assert!(!window.controller().results().is_empty());

        // Navigate Down/Up and press Enter
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_DOWN,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_UP,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_RETURN,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert!(window.last_execution().is_some());

        let pixmap_1x = WindowHost::render_once_headless(&mut window, 680, 420, 1.0)
            .expect("1.0x headless render");
        assert_eq!(pixmap_1x.width(), 680);
        assert_eq!(pixmap_1x.height(), 420);
        assert!(pixmap_1x.data().iter().any(|&b| b != 0));

        let pixmap_15x = WindowHost::render_once_headless(&mut window, 680, 420, 1.5)
            .expect("1.5x headless render");
        assert_eq!(pixmap_15x.width(), 1020);
        assert_eq!(pixmap_15x.height(), 630);
        assert!(pixmap_15x.data().iter().any(|&b| b != 0));

        // Escape marks window dismissed without exiting process in test mode
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_ESCAPE,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert!(window.is_dismissed());
    }
}
