use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

use anyhow::{Context, Result};
use plugin_host::{
    PluginError, PluginRegistry, PluginSlot, PluginStatus, ProcessPluginHost, RegisteredPlugin,
};
use serde_json::Value;
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    ExternalSyncGenerator, RasterizedText, RenderContext, RenderRect, SemanticSurface,
    SemanticWidget, SyncReport, TextEngine, ThemeLoader, ThemeManifest, ThemeReloadEvent,
    ThemeRenderer, ThemeWatcher, VectorThemeRenderer,
};
use tiny_skia::{Pixmap, PixmapPaint, PremultipliedColorU8, Transform};
use tracing::{debug, info, warn};

use crate::menu::{CascadeMenu, IconResolver, MenuCategory, PowerMenuAction, PowerUserMenu};
use crate::panel::{AppletSlotItem, KickerPanelState, SlotKind, TaskbarItem};
use crate::tasks::{
    ForeignToplevelEvent, TaskbarAction, TaskbarLayoutConfig, TaskbarModel, WorkspacePager,
};
use crate::tray::{
    ClockDateTime, ClockFormatter, TrayLayoutConfig, TrayRegistry, compute_tray_slots,
    hit_test as hit_test_tray,
};

/// Standard XKB keysym constants used by [`ShellKeyEvent`].
pub const KEY_SPACE: u32 = 0x0020;
pub const KEY_BACKSPACE: u32 = 0xff08;
pub const KEY_RETURN: u32 = 0xff0d;
pub const KEY_ESCAPE: u32 = 0xff1b;
pub const KEY_UP: u32 = 0xff52;
pub const KEY_DOWN: u32 = 0xff54;

/// Modifier state for [`ShellKeyEvent`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub super_key: bool,
    pub alt: bool,
    pub ctrl: bool,
    pub shift: bool,
}

/// Toolkit-agnostic keyboard press event handled by [`KickerShellController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellKeyEvent {
    pub keysym: u32,
    pub utf8: Option<String>,
    pub modifiers: KeyModifiers,
}

impl ShellKeyEvent {
    /// Constructs a `Super+Alt+Space` key event.
    pub fn super_alt_space() -> Self {
        Self {
            keysym: KEY_SPACE,
            utf8: Some(" ".to_string()),
            modifiers: KeyModifiers {
                super_key: true,
                alt: true,
                ctrl: false,
                shift: false,
            },
        }
    }

    /// Constructs a plain keysym event without modifiers.
    pub fn key(keysym: u32) -> Self {
        Self {
            keysym,
            utf8: None,
            modifiers: KeyModifiers::default(),
        }
    }
}

/// Configuration paths and runtime options for [`KickerShellController`].
#[derive(Debug, Clone)]
pub struct KickerShellConfig {
    pub themes_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub sync_base_dir: PathBuf,
    pub icon_manifest_path: Option<PathBuf>,
    pub workspace_count: u32,
    pub rpc_timeout: Duration,
}

impl Default for KickerShellConfig {
    fn default() -> Self {
        let sync_base_dir = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_else(|| PathBuf::from("/tmp/krystal-config"));

        let icon_manifest_path = PathBuf::from("assets/manifest.json");
        Self {
            themes_dir: PathBuf::from("themes"),
            plugins_dir: PathBuf::from("plugins"),
            sync_base_dir,
            icon_manifest_path: icon_manifest_path.exists().then_some(icon_manifest_path),
            workspace_count: 4,
            rpc_timeout: Duration::from_millis(500),
        }
    }
}

/// Semantic event emitted by [`KickerShellController`] after handling pointer/keyboard input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellActionEvent {
    KMenuToggled(bool),
    PowerMenuToggled(bool),
    PowerMenuNavigated,
    PowerMenuAction(PowerMenuAction),
    ThemeSwitched {
        theme_id: String,
        synced_files: usize,
    },
    AppletActionDispatched {
        plugin_id: String,
        action: String,
    },
    TaskbarAction(TaskbarAction),
    TrayItemClicked {
        id: String,
    },
}

/// Outcome of an asynchronous `on_action` RPC forwarded to a `kicker_applet` plugin.
#[derive(Debug, Clone)]
pub struct AppletRpcOutcome {
    pub plugin_id: String,
    pub action: String,
    pub result: Result<Value, String>,
}

enum WorkerCommand {
    OnAction {
        plugin_id: String,
        action: String,
        params: Value,
    },
    Shutdown,
}

/// Non-blocking background host for the 4 `kicker_applet` plugins (`ProcessPluginHost`).
struct AppletPluginManager {
    registry: PluginRegistry,
    applet_ids: Vec<String>,
    cmd_tx: Option<tokio::sync::mpsc::UnboundedSender<WorkerCommand>>,
    outcome_rx: Receiver<AppletRpcOutcome>,
    worker_thread: Option<std::thread::JoinHandle<()>>,
}

impl AppletPluginManager {
    fn load(plugins_dir: &Path, rpc_timeout: Duration) -> Self {
        let mut registry = PluginRegistry::new();
        if plugins_dir.exists() {
            if let Err(err) = registry.scan_dir(plugins_dir) {
                warn!(path = %plugins_dir.display(), error = %err, "failed to scan plugins dir");
            }
        } else {
            debug!(path = %plugins_dir.display(), "plugins directory does not exist; running without applets");
        }

        let applets: Vec<RegisteredPlugin> = registry
            .list_by_slot(PluginSlot::KickerApplet)
            .into_iter()
            .cloned()
            .collect();
        let applet_ids: Vec<String> = applets
            .iter()
            .map(|p| p.manifest.plugin.id.clone())
            .collect();

        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<WorkerCommand>();
        let (outcome_tx, outcome_rx) = mpsc::channel::<AppletRpcOutcome>();

        let worker_thread = std::thread::Builder::new()
            .name("kicker-applet-host".to_string())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        warn!(error = %err, "failed to build tokio runtime for applet host");
                        return;
                    }
                };

                rt.block_on(async move {
                    let mut host = ProcessPluginHost::with_timeout(rpc_timeout);
                    for plugin in &applets {
                        if let Err(err) = host.spawn(plugin) {
                            warn!(
                                plugin_id = %plugin.manifest.plugin.id,
                                error = %err,
                                "failed to spawn kicker_applet plugin"
                            );
                        }
                    }

                    while let Some(cmd) = cmd_rx.recv().await {
                        match cmd {
                            WorkerCommand::OnAction {
                                plugin_id,
                                action,
                                params,
                            } => {
                                let outcome = dispatch_with_respawn(
                                    &mut host, &applets, &plugin_id, &action, params,
                                )
                                .await;
                                let _ = outcome_tx.send(outcome);
                            }
                            WorkerCommand::Shutdown => {
                                host.stop_all().await;
                                break;
                            }
                        }
                    }
                });
            })
            .ok();

        Self {
            registry,
            applet_ids,
            cmd_tx: Some(cmd_tx),
            outcome_rx,
            worker_thread,
        }
    }

    fn applet_slot_items(&self) -> Vec<AppletSlotItem> {
        self.registry
            .list_by_slot(PluginSlot::KickerApplet)
            .into_iter()
            .map(|reg| AppletSlotItem::from(&reg.manifest))
            .collect()
    }

    fn applet_ids(&self) -> &[String] {
        &self.applet_ids
    }

    fn dispatch_on_action(&self, plugin_id: &str, action: &str, params: Value) -> bool {
        let Some(tx) = &self.cmd_tx else {
            return false;
        };
        tx.send(WorkerCommand::OnAction {
            plugin_id: plugin_id.to_string(),
            action: action.to_string(),
            params,
        })
        .is_ok()
    }

    fn poll_outcomes(&self) -> Vec<AppletRpcOutcome> {
        let mut out = Vec::new();
        while let Ok(item) = self.outcome_rx.try_recv() {
            out.push(item);
        }
        out
    }
}

impl Drop for AppletPluginManager {
    fn drop(&mut self) {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(WorkerCommand::Shutdown);
        }
        if let Some(handle) = self.worker_thread.take() {
            let _ = handle.join();
        }
    }
}

async fn dispatch_with_respawn(
    host: &mut ProcessPluginHost,
    applets: &[RegisteredPlugin],
    plugin_id: &str,
    action: &str,
    params: Value,
) -> AppletRpcOutcome {
    if host.status(plugin_id) != Some(PluginStatus::Running)
        && let Some(plugin) = applets.iter().find(|p| p.manifest.plugin.id == plugin_id)
        && let Err(err) = host.spawn(plugin)
    {
        return AppletRpcOutcome {
            plugin_id: plugin_id.to_string(),
            action: action.to_string(),
            result: Err(err.to_string()),
        };
    }

    let mut payload = serde_json::Map::new();
    payload.insert("action".to_string(), Value::String(action.to_string()));
    if let Value::Object(extra) = params {
        for (k, v) in extra {
            payload.insert(k, v);
        }
    }

    match host
        .call(plugin_id, "on_action", Value::Object(payload))
        .await
    {
        Ok(resp) => AppletRpcOutcome {
            plugin_id: plugin_id.to_string(),
            action: action.to_string(),
            result: Ok(resp.result.unwrap_or(Value::Null)),
        },
        Err(PluginError::ProcessCrashed { reason, .. }) => {
            warn!(plugin_id = %plugin_id, %reason, "applet crashed during on_action; isolating failure");
            AppletRpcOutcome {
                plugin_id: plugin_id.to_string(),
                action: action.to_string(),
                result: Err(reason),
            }
        }
        Err(err) => {
            warn!(plugin_id = %plugin_id, error = %err, "applet on_action failed");
            AppletRpcOutcome {
                plugin_id: plugin_id.to_string(),
                action: action.to_string(),
                result: Err(err.to_string()),
            }
        }
    }
}

/// Unified live controller for the Krystal Kicker panel, K-Menu, Power User Menu,
/// Taskbar, Workspace Pager, System Tray, `kicker_applet` plugins, and theme hot-reload.
pub struct KickerShellController {
    panel: KickerPanelState,
    cascade_menu: CascadeMenu,
    power_menu: PowerUserMenu,
    taskbar: TaskbarModel,
    workspace_pager: WorkspacePager,
    tray: TrayRegistry,
    clock_formatter: ClockFormatter,
    plugin_manager: AppletPluginManager,
    theme_watcher: Option<ThemeWatcher>,
    themes_dir: PathBuf,
    sync_base_dir: PathBuf,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    last_sync_report: Option<SyncReport>,
}

impl KickerShellController {
    /// Creates a new `KickerShellController` wired to `themes_dir`, `plugins_dir`, and `sync_base_dir`.
    pub fn new(
        manifest: ThemeManifest,
        scale_factor: f32,
        logical_width: u32,
        config: KickerShellConfig,
    ) -> Result<Self> {
        let mut panel = KickerPanelState::new(manifest.clone(), scale_factor, logical_width);

        let icon_resolver = config
            .icon_manifest_path
            .as_deref()
            .and_then(|p| IconResolver::from_manifest_file(p).ok())
            .unwrap_or_default();
        let cascade_menu = CascadeMenu::load_default(&["en".to_string()], &icon_resolver);
        let power_menu = PowerUserMenu::new(&manifest.id);

        let plugin_manager = AppletPluginManager::load(&config.plugins_dir, config.rpc_timeout);
        let applet_items = plugin_manager.applet_slot_items();
        panel.set_applets(applet_items);

        let theme_watcher = if config.themes_dir.exists() {
            match ThemeWatcher::watch(&config.themes_dir) {
                Ok(w) => Some(w),
                Err(err) => {
                    warn!(path = %config.themes_dir.display(), error = %err, "failed to start ThemeWatcher");
                    None
                }
            }
        } else {
            None
        };

        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);

        let mut controller = Self {
            panel,
            cascade_menu,
            power_menu,
            taskbar: TaskbarModel::new(),
            workspace_pager: WorkspacePager::new(config.workspace_count.max(1)),
            tray: TrayRegistry::new(),
            clock_formatter: ClockFormatter::default(),
            plugin_manager,
            theme_watcher,
            themes_dir: config.themes_dir,
            sync_base_dir: config.sync_base_dir,
            renderer,
            text_engine,
            last_sync_report: None,
        };

        controller.refresh_clock_now();
        Ok(controller)
    }

    /// Returns a reference to the underlying `KickerPanelState`.
    pub fn panel(&self) -> &KickerPanelState {
        &self.panel
    }

    /// Returns a mutable reference to the underlying `KickerPanelState`.
    pub fn panel_mut(&mut self) -> &mut KickerPanelState {
        &mut self.panel
    }

    /// Returns a reference to the `CascadeMenu` (K-Menu).
    pub fn cascade_menu(&self) -> &CascadeMenu {
        &self.cascade_menu
    }

    /// Returns a mutable reference to the `CascadeMenu` (K-Menu).
    pub fn cascade_menu_mut(&mut self) -> &mut CascadeMenu {
        &mut self.cascade_menu
    }

    /// Returns a reference to the `PowerUserMenu`.
    pub fn power_menu(&self) -> &PowerUserMenu {
        &self.power_menu
    }

    /// Returns a mutable reference to the `PowerUserMenu`.
    pub fn power_menu_mut(&mut self) -> &mut PowerUserMenu {
        &mut self.power_menu
    }

    /// Returns a reference to the `TaskbarModel`.
    pub fn taskbar(&self) -> &TaskbarModel {
        &self.taskbar
    }

    /// Returns a reference to the `WorkspacePager`.
    pub fn workspace_pager(&self) -> &WorkspacePager {
        &self.workspace_pager
    }

    /// Returns a reference to the `TrayRegistry`.
    pub fn tray(&self) -> &TrayRegistry {
        &self.tray
    }

    /// Returns a mutable reference to the `TrayRegistry`.
    pub fn tray_mut(&mut self) -> &mut TrayRegistry {
        &mut self.tray
    }

    /// Returns the IDs of all loaded `kicker_applet` plugins.
    pub fn loaded_applet_ids(&self) -> &[String] {
        self.plugin_manager.applet_ids()
    }

    /// Returns the most recent `ExternalSyncGenerator` report, if any.
    pub fn last_sync_report(&self) -> Option<&SyncReport> {
        self.last_sync_report.as_ref()
    }

    /// Updates the panel clock text from the current local system time (falling back to UTC).
    pub fn refresh_clock_now(&mut self) {
        let now = local_clock_now().unwrap_or_else(ClockDateTime::now_utc);
        let formatted = self.clock_formatter.format(&now);
        self.panel.set_clock_text(formatted.time_text);
    }

    /// Applies a compositor foreign-toplevel event and syncs visible taskbar items to the panel.
    pub fn apply_toplevel_event(&mut self, event: ForeignToplevelEvent) {
        self.taskbar
            .apply_event_with_default_workspace(event, self.workspace_pager.active_workspace());
        self.sync_taskbar_to_panel();
    }

    /// Syncs the current workspace's visible windows from `TaskbarModel` into `KickerPanelState`.
    pub fn sync_taskbar_to_panel(&mut self) {
        let items = self
            .workspace_pager
            .visible_windows(&self.taskbar)
            .into_iter()
            .map(|entry| TaskbarItem {
                window_id: entry.id.0,
                app_id: entry.app_id.clone(),
                title: entry.title.clone(),
                focused: entry.state.activated,
            })
            .collect();
        self.panel.set_tasks(items);
    }

    /// Updates pointer hover state on the panel. Returns `true` if redraw is needed.
    pub fn handle_pointer_motion(&mut self, logical_x: f64, logical_y: f64) -> bool {
        self.panel.handle_pointer_motion(logical_x, logical_y)
    }

    /// Hit-tests the Applet Dock at logical coordinates, returning the matching index and item.
    pub fn hit_test_applet(
        &self,
        logical_x: f64,
        logical_y: f64,
    ) -> Option<(usize, AppletSlotItem)> {
        let ctx = self.panel.render_context();
        let layout = self.panel.compute_layout(&ctx);
        let px = (logical_x * self.panel.scale_factor() as f64).round() as i32;
        let py = (logical_y * self.panel.scale_factor() as f64).round() as i32;

        let rects = self.panel.applet_slot_rects(&ctx, &layout);
        let applets = self.panel.applets();
        for (idx, rect) in rects.iter().enumerate() {
            if rect_contains(*rect, px, py) {
                return applets.get(idx).cloned().map(|item| (idx, item));
            }
        }
        None
    }

    /// Handles a left pointer click at logical panel coordinates.
    pub fn handle_pointer_click(
        &mut self,
        logical_x: f64,
        logical_y: f64,
    ) -> Option<ShellActionEvent> {
        let clicked = self.panel.handle_pointer_click(logical_x, logical_y)?;

        match clicked {
            SlotKind::KButton => {
                let open = self.panel.is_k_menu_open();
                self.cascade_menu.set_open(open);
                if open {
                    self.power_menu.close();
                }
                Some(ShellActionEvent::KMenuToggled(open))
            }
            SlotKind::AppletDock => {
                let (_, applet) = self.hit_test_applet(logical_x, logical_y)?;
                self.dispatch_applet_action(&applet.plugin_id, "toggle");
                Some(ShellActionEvent::AppletActionDispatched {
                    plugin_id: applet.plugin_id,
                    action: "toggle".to_string(),
                })
            }
            SlotKind::Taskbar => {
                let ctx = self.panel.render_context();
                let layout = self.panel.compute_layout(&ctx);
                let px = (logical_x * self.panel.scale_factor() as f64).round() as i32;
                let py = (logical_y * self.panel.scale_factor() as f64).round() as i32;
                let cfg = TaskbarLayoutConfig::default();
                let buttons = self.taskbar.compute_layout(
                    self.workspace_pager.active_workspace(),
                    layout.taskbar,
                    &ctx,
                    self.panel.manifest(),
                    &cfg,
                );
                let action = self.taskbar.click_at(px, py, &buttons)?;
                Some(ShellActionEvent::TaskbarAction(action))
            }
            SlotKind::SystemTray => {
                let ctx = self.panel.render_context();
                let layout = self.panel.compute_layout(&ctx);
                let metrics = self.renderer.scaled_metrics(&ctx);
                let px = (logical_x * self.panel.scale_factor() as f64) as f32;
                let py = (logical_y * self.panel.scale_factor() as f64) as f32;
                let tray_cfg = TrayLayoutConfig {
                    icon_size: metrics.icon_small,
                    spacing: metrics.padding * 0.5,
                    padding_x: metrics.padding,
                    clock_width: layout.clock.width as f32,
                };
                let visible = self.tray.visible_items();
                let slots = compute_tray_slots(
                    &visible,
                    layout.system_tray.x as f32,
                    layout.system_tray.y as f32,
                    layout.system_tray.height as f32,
                    &tray_cfg,
                );
                let hit = hit_test_tray(&slots, px, py)?;
                match hit {
                    crate::tray::TraySlotHit::Item { id, .. } => {
                        Some(ShellActionEvent::TrayItemClicked { id: id.clone() })
                    }
                    crate::tray::TraySlotHit::Clock { .. } => None,
                }
            }
            SlotKind::Clock => None,
        }
    }

    /// Forwards an `on_action` RPC to a `kicker_applet` plugin without blocking the shell.
    pub fn dispatch_applet_action(&self, plugin_id: &str, action: &str) -> bool {
        self.plugin_manager
            .dispatch_on_action(plugin_id, action, Value::Object(Default::default()))
    }

    /// Drains any completed `on_action` outcomes from the background `ProcessPluginHost`.
    pub fn poll_applet_outcomes(&self) -> Vec<AppletRpcOutcome> {
        self.plugin_manager.poll_outcomes()
    }

    /// Handles keyboard input for `Super+Alt+Space`, `PowerUserMenu`, and `CascadeMenu`.
    pub fn handle_key_press(&mut self, event: &ShellKeyEvent) -> Option<ShellActionEvent> {
        if event.modifiers.super_key && event.modifiers.alt && event.keysym == KEY_SPACE {
            self.power_menu.toggle_shortcut();
            let open = self.power_menu.is_open();
            if open {
                self.cascade_menu.set_open(false);
                self.panel.set_k_menu_open(false);
            }
            return Some(ShellActionEvent::PowerMenuToggled(open));
        }

        if self.power_menu.is_open() {
            return self.handle_power_menu_key(event);
        }

        if self.cascade_menu.is_open() && event.keysym == KEY_ESCAPE {
            self.cascade_menu.set_open(false);
            self.panel.set_k_menu_open(false);
            return Some(ShellActionEvent::KMenuToggled(false));
        }

        None
    }

    fn handle_power_menu_key(&mut self, event: &ShellKeyEvent) -> Option<ShellActionEvent> {
        match event.keysym {
            KEY_DOWN => {
                self.power_menu.select_next();
                Some(ShellActionEvent::PowerMenuNavigated)
            }
            KEY_UP => {
                self.power_menu.select_prev();
                Some(ShellActionEvent::PowerMenuNavigated)
            }
            KEY_ESCAPE | KEY_BACKSPACE => {
                self.power_menu.back();
                if !self.power_menu.is_open() {
                    Some(ShellActionEvent::PowerMenuToggled(false))
                } else {
                    Some(ShellActionEvent::PowerMenuNavigated)
                }
            }
            KEY_RETURN => self.activate_power_menu_selected(),
            _ => None,
        }
    }

    fn activate_power_menu_selected(&mut self) -> Option<ShellActionEvent> {
        match self.power_menu.activate_selected() {
            None => Some(ShellActionEvent::PowerMenuNavigated),
            Some(PowerMenuAction::SwitchTheme { theme_id }) => match self.switch_theme(&theme_id) {
                Ok(report) => Some(ShellActionEvent::ThemeSwitched {
                    theme_id: report.theme_id,
                    synced_files: report.files.len(),
                }),
                Err(err) => {
                    warn!(%theme_id, error = %err, "failed to switch theme from PowerUserMenu");
                    Some(ShellActionEvent::PowerMenuAction(
                        PowerMenuAction::SwitchTheme { theme_id },
                    ))
                }
            },
            Some(other) => Some(ShellActionEvent::PowerMenuAction(other)),
        }
    }

    /// Handles a left pointer click at logical coordinates inside the currently open popup overlay
    /// (`PowerUserMenu` or `CascadeMenu`).
    pub fn handle_popup_pointer_click(
        &mut self,
        logical_x: f64,
        logical_y: f64,
    ) -> Option<ShellActionEvent> {
        if logical_x < 0.0 || logical_y < 0.0 {
            return None;
        }
        let scale = self.panel.scale_factor();
        let px = (logical_x * scale as f64).round() as i32;
        let py = (logical_y * scale as f64).round() as i32;

        if self.power_menu.is_open() {
            let ctx = RenderContext::new(
                scale,
                (480.0 * scale).round().max(1.0) as u32,
                (360.0 * scale).round().max(1.0) as u32,
            );
            let metrics = self.renderer.scaled_metrics(&ctx);
            let pad = metrics.padding.round().max(4.0) as u32;
            let header_h = (metrics.base_font_px + metrics.padding * 2.0)
                .round()
                .max(24.0) as u32;
            let sep_y = pad as i32 + header_h as i32 + (pad / 2) as i32;
            let sep_h = metrics.border_width.round().max(2.0) as u32;
            let list_y = sep_y + sep_h as i32 + pad as i32;
            let row_h = (metrics.base_font_px + metrics.padding * 2.0)
                .round()
                .max(24.0) as u32;
            let row_gap = (metrics.padding * 0.5).round().max(2.0) as u32;
            let stride = (row_h + row_gap) as i32;

            if px >= pad as i32 && px < ctx.physical_width as i32 - pad as i32 && py >= list_y {
                let rel_y = py - list_y;
                let idx = (rel_y / stride) as usize;
                let in_row = (rel_y % stride) < row_h as i32;
                let count = self.power_menu.visible_items().len();
                if in_row && idx < count {
                    self.power_menu.select_index(idx);
                    return self.activate_power_menu_selected();
                }
            }
            return None;
        }

        if self.cascade_menu.is_open() {
            let ctx = RenderContext::new(
                scale,
                (420.0 * scale).round().max(1.0) as u32,
                (460.0 * scale).round().max(1.0) as u32,
            );
            let metrics = self.renderer.scaled_metrics(&ctx);
            let pad = metrics.padding.round().max(4.0) as u32;
            let header_h = (metrics.base_font_px + metrics.padding * 2.0)
                .round()
                .max(24.0) as u32;
            let body_y = pad as i32 + header_h as i32 + pad as i32;
            let col_w = (ctx.physical_width.saturating_sub(pad * 3) / 2).max(1) as i32;
            let row_h = (metrics.base_font_px + metrics.padding * 1.5)
                .round()
                .max(20.0) as u32;
            let row_gap = (metrics.padding * 0.5).round().max(2.0) as u32;
            let stride = (row_h + row_gap) as i32;

            if py < body_y {
                return None;
            }
            let rel_y = py - body_y;
            let idx = (rel_y / stride) as usize;
            let in_row = (rel_y % stride) < row_h as i32;
            if !in_row {
                return None;
            }

            let left_x = pad as i32;
            let right_x = (pad * 2) as i32 + col_w;
            if px >= left_x && px < left_x + col_w {
                if let Some(cat) = MenuCategory::PRIMARY.get(idx).copied() {
                    self.cascade_menu.set_active_category(Some(cat));
                    return Some(ShellActionEvent::KMenuToggled(true));
                }
            } else if px >= right_x && px < right_x + col_w {
                let exec_cmd = self
                    .cascade_menu
                    .filtered_entries()
                    .get(idx)
                    .map(|entry| entry.exec.clone());
                if let Some(exec) = exec_cmd {
                    spawn_desktop_exec(&exec);
                    self.cascade_menu.set_open(false);
                    self.panel.set_k_menu_open(false);
                    return Some(ShellActionEvent::KMenuToggled(false));
                }
            }
        }

        None
    }

    /// Loads `theme_id` from `themes_dir`, runs `ExternalSyncGenerator`, and updates `KickerPanelState`.
    pub fn switch_theme(&mut self, theme_id: &str) -> Result<SyncReport> {
        let candidate = self.themes_dir.join(format!("{theme_id}.toml"));
        let manifest = if candidate.is_file() {
            ThemeLoader::load_from_file(&candidate)
                .with_context(|| format!("failed to load theme {}", candidate.display()))?
        } else if theme_id == "plastik" {
            ThemeManifest::plastik_2026()
        } else {
            anyhow::bail!(
                "theme preset '{}' not found at {}",
                theme_id,
                candidate.display()
            );
        };

        self.apply_manifest(manifest)
    }

    fn apply_manifest(&mut self, manifest: ThemeManifest) -> Result<SyncReport> {
        let report = ExternalSyncGenerator::new(&manifest, &self.sync_base_dir)
            .sync_all()
            .with_context(|| format!("failed to sync external configs for '{}'", manifest.id))?;

        info!(
            theme_id = %manifest.id,
            synced_files = report.files.len(),
            "applied theme and synced external configs"
        );

        self.power_menu.set_active_theme_id(&manifest.id);
        self.panel.set_theme(manifest.clone());
        self.renderer = VectorThemeRenderer::new(manifest.clone());
        self.text_engine = TextEngine::from_manifest(&manifest);
        self.last_sync_report = Some(report.clone());
        Ok(report)
    }

    /// Polls `ThemeWatcher` for `.toml` changes and hot-reloads `KickerPanelState` + external sync.
    pub fn poll_theme_reload(&mut self) -> Option<ThemeReloadEvent> {
        let event = self.theme_watcher.as_ref()?.try_recv().ok()?;
        if let ThemeReloadEvent::Reloaded { ref manifest, .. } = event
            && let Err(err) = self.apply_manifest((**manifest).clone())
        {
            warn!(error = %err, "failed to apply hot-reloaded theme");
        }
        Some(event)
    }

    /// Renders the Windows 11-style Quick Settings popover offscreen.
    pub fn render_quick_settings_offscreen(
        &mut self,
        state: &crate::quick_settings::QuickSettingsState,
    ) -> Result<Pixmap> {
        let scale = self.panel.scale_factor();
        let manifest = self.panel.manifest().clone();
        crate::quick_settings::render_quick_settings_pixmap(
            state,
            &manifest,
            &mut self.text_engine,
            scale,
        )
    }

    /// Renders the currently configured [`theme_engine::MenuShellStyle`] offscreen.
    /// Returns `Ok(None)` when the menu is closed.
    pub fn render_menu_style_offscreen(
        &mut self,
        style: theme_engine::MenuShellStyle,
    ) -> Result<Option<Pixmap>> {
        if !self.cascade_menu.is_open() {
            return Ok(None);
        }
        let scale = self.panel.scale_factor();
        let manifest = self.panel.manifest().clone();
        let pixmap = crate::menu_styles::render_menu_style_pixmap(
            style,
            &manifest,
            &mut self.text_engine,
            scale,
        )?;
        Ok(Some(pixmap))
    }

    /// Renders the `CascadeMenu` (K-Menu) offscreen via `VectorThemeRenderer` & `TextEngine` (`cosmic-text`).
    /// Returns `Ok(None)` when the menu is closed.
    pub fn render_cascade_menu_offscreen(&mut self) -> Result<Option<Pixmap>> {
        if !self.cascade_menu.is_open() {
            return Ok(None);
        }

        let scale = self.panel.scale_factor();
        let manifest = self.panel.manifest().clone();
        let text_rgba = parse_text_rgba(&manifest)?;
        let logical_w = 420u32;
        let logical_h = 460u32;
        let ctx = RenderContext::new(
            scale,
            ((logical_w as f32) * scale).round().max(1.0) as u32,
            ((logical_h as f32) * scale).round().max(1.0) as u32,
        );
        let metrics = self.renderer.scaled_metrics(&ctx);
        let pad = metrics.padding.round().max(4.0) as u32;

        let bounds = RenderRect {
            x: 0,
            y: 0,
            width: ctx.physical_width,
            height: ctx.physical_height,
        };
        let mut pixmap = self
            .renderer
            .render_surface_to_pixmap(&ctx, SemanticSurface::Menu, bounds)
            .context("failed to render CascadeMenu surface")?;

        let header_h = (metrics.base_font_px + metrics.padding * 2.0)
            .round()
            .max(24.0) as u32;
        let header_rect = RenderRect {
            x: pad as i32,
            y: pad as i32,
            width: ctx.physical_width.saturating_sub(pad * 2).max(1),
            height: header_h,
        };
        let header_widget = self
            .renderer
            .render_widget_to_pixmap(
                &ctx,
                SemanticWidget::Button {
                    label: "Krystal Applications".to_string(),
                    pressed: false,
                    hovered: false,
                    focused: true,
                },
                header_rect,
            )
            .context("failed to render CascadeMenu header")?;
        composite_pixmap(&mut pixmap, &header_widget, header_rect.x, header_rect.y);
        let header_text = self.text_engine.rasterize_text(
            "Applications",
            scale,
            manifest.text.hinting_mode,
            text_rgba,
        );
        composite_left_centered_text(&mut pixmap, &header_text, header_rect, pad);

        let body_y = header_rect.y + header_rect.height as i32 + pad as i32;
        let body_h = ctx
            .physical_height
            .saturating_sub(body_y as u32 + pad)
            .max(1);
        let col_w = (ctx.physical_width.saturating_sub(pad * 3) / 2).max(1);
        let row_h = (metrics.base_font_px + metrics.padding * 1.5)
            .round()
            .max(20.0) as u32;
        let row_gap = (metrics.padding * 0.5).round().max(2.0) as u32;

        let active_cat = self.cascade_menu.active_category();
        let categories = MenuCategory::PRIMARY;
        for (idx, cat) in categories.iter().enumerate() {
            let y = body_y + (idx as u32 * (row_h + row_gap)) as i32;
            if y + row_h as i32 > body_y + body_h as i32 {
                break;
            }
            let rect = RenderRect {
                x: pad as i32,
                y,
                width: col_w,
                height: row_h,
            };
            let selected = active_cat == Some(*cat);
            let row_pixmap = self
                .renderer
                .render_widget_to_pixmap(
                    &ctx,
                    SemanticWidget::Button {
                        label: cat.label().to_string(),
                        pressed: selected,
                        hovered: selected,
                        focused: selected,
                    },
                    rect,
                )
                .context("failed to render CascadeMenu category row")?;
            composite_pixmap(&mut pixmap, &row_pixmap, rect.x, rect.y);

            let raster = self.text_engine.rasterize_text(
                cat.label(),
                scale,
                manifest.text.hinting_mode,
                text_rgba,
            );
            composite_left_centered_text(&mut pixmap, &raster, rect, pad);
        }

        let right_x = (pad * 2 + col_w) as i32;
        let entries = self.cascade_menu.filtered_entries();
        for (idx, entry) in entries.iter().enumerate() {
            let y = body_y + (idx as u32 * (row_h + row_gap)) as i32;
            if y + row_h as i32 > body_y + body_h as i32 {
                break;
            }
            let rect = RenderRect {
                x: right_x,
                y,
                width: col_w,
                height: row_h,
            };
            let row_pixmap = self
                .renderer
                .render_widget_to_pixmap(
                    &ctx,
                    SemanticWidget::Label {
                        text: entry.name.clone(),
                        muted: false,
                    },
                    rect,
                )
                .context("failed to render CascadeMenu entry row")?;
            composite_pixmap(&mut pixmap, &row_pixmap, rect.x, rect.y);

            let raster = self.text_engine.rasterize_text(
                &entry.name,
                scale,
                manifest.text.hinting_mode,
                text_rgba,
            );
            composite_left_centered_text(&mut pixmap, &raster, rect, pad);
        }

        Ok(Some(pixmap))
    }

    /// Renders the `PowerUserMenu` (`Super+Alt+Space`) offscreen via `VectorThemeRenderer` & `TextEngine`.
    /// Returns `Ok(None)` when the menu is closed.
    pub fn render_power_menu_offscreen(&mut self) -> Result<Option<Pixmap>> {
        if !self.power_menu.is_open() {
            return Ok(None);
        }

        let scale = self.panel.scale_factor();
        let manifest = self.panel.manifest().clone();
        let text_rgba = parse_text_rgba(&manifest)?;
        let logical_w = 480u32;
        let logical_h = 360u32;
        let ctx = RenderContext::new(
            scale,
            ((logical_w as f32) * scale).round().max(1.0) as u32,
            ((logical_h as f32) * scale).round().max(1.0) as u32,
        );
        let metrics = self.renderer.scaled_metrics(&ctx);
        let pad = metrics.padding.round().max(4.0) as u32;

        let bounds = RenderRect {
            x: 0,
            y: 0,
            width: ctx.physical_width,
            height: ctx.physical_height,
        };
        let mut pixmap = self
            .renderer
            .render_surface_to_pixmap(&ctx, SemanticSurface::Menu, bounds)
            .context("failed to render PowerUserMenu surface")?;

        let breadcrumbs = self.power_menu.breadcrumbs();
        let title = if breadcrumbs.is_empty() {
            "Power User Menu".to_string()
        } else {
            format!("Power User Menu > {}", breadcrumbs.join(" > "))
        };
        let header_h = (metrics.base_font_px + metrics.padding * 2.0)
            .round()
            .max(24.0) as u32;
        let header_rect = RenderRect {
            x: pad as i32,
            y: pad as i32,
            width: ctx.physical_width.saturating_sub(pad * 2).max(1),
            height: header_h,
        };
        let header_widget = self
            .renderer
            .render_widget_to_pixmap(
                &ctx,
                SemanticWidget::Label {
                    text: title.clone(),
                    muted: false,
                },
                header_rect,
            )
            .context("failed to render PowerUserMenu header")?;
        composite_pixmap(&mut pixmap, &header_widget, header_rect.x, header_rect.y);

        let title_raster =
            self.text_engine
                .rasterize_text(&title, scale, manifest.text.hinting_mode, text_rgba);
        composite_left_centered_text(&mut pixmap, &title_raster, header_rect, pad);

        let sep_y = header_rect.y + header_rect.height as i32 + (pad / 2) as i32;
        let sep_rect = RenderRect {
            x: pad as i32,
            y: sep_y,
            width: ctx.physical_width.saturating_sub(pad * 2).max(1),
            height: metrics.border_width.round().max(2.0) as u32,
        };
        let sep_pixmap = self
            .renderer
            .render_widget_to_pixmap(&ctx, SemanticWidget::Separator, sep_rect)
            .context("failed to render PowerUserMenu separator")?;
        composite_pixmap(&mut pixmap, &sep_pixmap, sep_rect.x, sep_rect.y);

        let list_y = sep_rect.y + sep_rect.height as i32 + pad as i32;
        let row_h = (metrics.base_font_px + metrics.padding * 2.0)
            .round()
            .max(24.0) as u32;
        let row_gap = (metrics.padding * 0.5).round().max(2.0) as u32;
        let selected_idx = self.power_menu.selected_index();

        let items: Vec<(String, String)> = self
            .power_menu
            .visible_items()
            .into_iter()
            .map(|item| (item.label.clone(), item.subtitle.clone()))
            .collect();

        for (idx, (label, subtitle)) in items.iter().enumerate() {
            let y = list_y + (idx as u32 * (row_h + row_gap)) as i32;
            if y + row_h as i32 > ctx.physical_height as i32 - pad as i32 {
                break;
            }
            let rect = RenderRect {
                x: pad as i32,
                y,
                width: ctx.physical_width.saturating_sub(pad * 2).max(1),
                height: row_h,
            };
            let is_selected = idx == selected_idx;
            let widget = if is_selected {
                SemanticWidget::Button {
                    label: label.clone(),
                    pressed: true,
                    hovered: true,
                    focused: true,
                }
            } else {
                SemanticWidget::Label {
                    text: label.clone(),
                    muted: false,
                }
            };
            let row_pixmap = self
                .renderer
                .render_widget_to_pixmap(&ctx, widget, rect)
                .context("failed to render PowerUserMenu row")?;
            composite_pixmap(&mut pixmap, &row_pixmap, rect.x, rect.y);

            let line = if subtitle.is_empty() {
                label.clone()
            } else {
                format!("{label} — {subtitle}")
            };
            let raster = self.text_engine.rasterize_text(
                &line,
                scale,
                manifest.text.hinting_mode,
                text_rgba,
            );
            composite_left_centered_text(&mut pixmap, &raster, rect, pad);
        }

        Ok(Some(pixmap))
    }
}

fn rect_contains(rect: RenderRect, px: i32, py: i32) -> bool {
    rect.width > 0
        && rect.height > 0
        && px >= rect.x
        && py >= rect.y
        && px < rect.x + rect.width as i32
        && py < rect.y + rect.height as i32
}

fn local_clock_now() -> Option<ClockDateTime> {
    let out = std::process::Command::new("date")
        .arg("+%Y %m %d %H %M %S %u")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let mut parts = s.split_whitespace().filter_map(|p| p.parse::<u32>().ok());
    let year = parts.next()? as i32;
    let month = parts.next()? as u8;
    let day = parts.next()? as u8;
    let hour = parts.next()? as u8;
    let minute = parts.next()? as u8;
    let second = parts.next()? as u8;
    let weekday = match parts.next().unwrap_or(1) {
        1 => crate::tray::Weekday::Monday,
        2 => crate::tray::Weekday::Tuesday,
        3 => crate::tray::Weekday::Wednesday,
        4 => crate::tray::Weekday::Thursday,
        5 => crate::tray::Weekday::Friday,
        6 => crate::tray::Weekday::Saturday,
        _ => crate::tray::Weekday::Sunday,
    };
    Some(ClockDateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
        weekday,
    })
}

fn spawn_desktop_exec(exec: &str) {
    let tokens: Vec<&str> = exec
        .split_whitespace()
        .filter(|tok| {
            !matches!(
                *tok,
                "%f" | "%F"
                    | "%u"
                    | "%U"
                    | "%d"
                    | "%D"
                    | "%n"
                    | "%N"
                    | "%i"
                    | "%c"
                    | "%k"
                    | "%v"
                    | "%m"
            )
        })
        .collect();
    let Some((prog, args)) = tokens.split_first() else {
        return;
    };
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Err(err) = cmd.spawn() {
        warn!(error = %err, exec = %exec, "failed to launch desktop entry");
    }
}

fn parse_text_rgba(manifest: &ThemeManifest) -> Result<[u8; 4]> {
    let hex = if !manifest.colors.text_on_panel.trim().is_empty() {
        &manifest.colors.text_on_panel
    } else {
        &manifest.colors.text
    };
    let color = parse_hex_color(hex)
        .with_context(|| format!("invalid manifest panel text color '{hex}'"))?;
    let c8 = color.to_color_u8();
    Ok([c8.red(), c8.green(), c8.blue(), c8.alpha()])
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

fn composite_left_centered_text(
    dst: &mut Pixmap,
    raster: &RasterizedText,
    bounds: RenderRect,
    pad: u32,
) {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return;
    }

    let Some(mut text_pixmap) = Pixmap::new(raster.width, raster.height) else {
        return;
    };

    for (dst_px, src_px) in text_pixmap
        .pixels_mut()
        .iter_mut()
        .zip(raster.pixels.as_chunks::<4>().0)
    {
        let a = src_px[3];
        if a == 0 {
            continue;
        }
        let alpha = a as f32 / 255.0;
        let r = (src_px[0] as f32 * alpha).round() as u8;
        let g = (src_px[1] as f32 * alpha).round() as u8;
        let b = (src_px[2] as f32 * alpha).round() as u8;
        if let Some(premul) = PremultipliedColorU8::from_rgba(r, g, b, a) {
            *dst_px = premul;
        }
    }

    let offset_x = bounds.x + (pad / 2).max(2) as i32;
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn repo_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("workspace root")
            .to_path_buf()
    }

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("krystal-live-shell-{name}-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn test_config(sync_dir: PathBuf, themes_dir: PathBuf) -> KickerShellConfig {
        let root = repo_root();
        let manifest_path = root.join("icons/crystal/manifest.json");
        KickerShellConfig {
            themes_dir,
            plugins_dir: root.join("plugins"),
            sync_base_dir: sync_dir,
            icon_manifest_path: manifest_path.exists().then_some(manifest_path),
            workspace_count: 4,
            rpc_timeout: Duration::from_millis(250),
        }
    }

    #[test]
    fn k_button_click_toggles_cascade_menu_and_renders_popup() {
        let root = repo_root();
        let sync_dir = temp_dir("kbutton-sync");
        let manifest = ThemeManifest::plastik_2026();
        let mut ctrl = KickerShellController::new(
            manifest,
            1.5,
            1920,
            test_config(sync_dir.clone(), root.join("themes")),
        )
        .expect("controller init");

        assert!(!ctrl.cascade_menu().is_open());
        assert!(!ctrl.panel().is_k_menu_open());
        assert!(
            ctrl.render_cascade_menu_offscreen()
                .expect("render")
                .is_none()
        );

        let ctx = ctrl.panel().render_context();
        let layout = ctrl.panel().compute_layout(&ctx);
        let k_cx = (layout.k_button.x as f64 + layout.k_button.width as f64 / 2.0) / 1.5;
        let k_cy = (layout.k_button.y as f64 + layout.k_button.height as f64 / 2.0) / 1.5;

        let ev = ctrl.handle_pointer_click(k_cx, k_cy);
        assert_eq!(ev, Some(ShellActionEvent::KMenuToggled(true)));
        assert!(ctrl.cascade_menu().is_open());
        assert!(ctrl.panel().is_k_menu_open());

        let popup = ctrl
            .render_cascade_menu_offscreen()
            .expect("render open")
            .expect("pixmap present");
        assert!(popup.width() > 400);
        assert!(popup.height() > 400);

        let ev2 = ctrl.handle_pointer_click(k_cx, k_cy);
        assert_eq!(ev2, Some(ShellActionEvent::KMenuToggled(false)));
        assert!(!ctrl.cascade_menu().is_open());

        let _ = std::fs::remove_dir_all(&sync_dir);
    }

    #[test]
    fn power_user_menu_shortcut_theme_switch_and_hot_reload() {
        let root = repo_root();
        let sync_dir = temp_dir("theme-sync");
        let watch_themes_dir = temp_dir("watch-themes");
        for file in [
            "plastik.toml",
            "liquid-glass.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
        ] {
            std::fs::copy(root.join("themes").join(file), watch_themes_dir.join(file))
                .expect("copy theme preset");
        }

        let manifest = ThemeLoader::load_from_file(watch_themes_dir.join("plastik.toml"))
            .expect("load plastik");
        let mut ctrl = KickerShellController::new(
            manifest,
            1.0,
            1920,
            test_config(sync_dir.clone(), watch_themes_dir.clone()),
        )
        .expect("controller init");

        // Super+Alt+Space opens PowerUserMenu
        let toggle = ctrl.handle_key_press(&ShellKeyEvent::super_alt_space());
        assert_eq!(toggle, Some(ShellActionEvent::PowerMenuToggled(true)));
        assert!(ctrl.power_menu().is_open());

        let popup = ctrl
            .render_power_menu_offscreen()
            .expect("render power menu")
            .expect("power menu pixmap");
        assert_eq!(popup.width(), 480);
        assert_eq!(popup.height(), 360);

        // Navigate: Down to Style (index 1) -> Enter -> Down to Liquid Glass (index 1) -> Enter
        assert_eq!(
            ctrl.handle_key_press(&ShellKeyEvent::key(KEY_DOWN)),
            Some(ShellActionEvent::PowerMenuNavigated)
        );
        assert_eq!(
            ctrl.handle_key_press(&ShellKeyEvent::key(KEY_RETURN)),
            Some(ShellActionEvent::PowerMenuNavigated)
        );
        assert_eq!(
            ctrl.handle_key_press(&ShellKeyEvent::key(KEY_DOWN)),
            Some(ShellActionEvent::PowerMenuNavigated)
        );
        let switched = ctrl.handle_key_press(&ShellKeyEvent::key(KEY_RETURN));
        match switched {
            Some(ShellActionEvent::ThemeSwitched {
                theme_id,
                synced_files,
            }) => {
                assert_eq!(theme_id, "liquid-glass");
                assert!(synced_files >= 6);
            }
            other => panic!("expected ThemeSwitched, got {other:?}"),
        }
        assert_eq!(ctrl.panel().manifest().id, "liquid-glass");
        assert!(sync_dir.join("alacritty/krystal-theme.toml").is_file());

        // Hot-reload test: modify liquid-glass.toml on disk and poll ThemeWatcher
        let lg_path = watch_themes_dir.join("liquid-glass.toml");
        let original = std::fs::read_to_string(&lg_path).expect("read lg");
        let updated = original.replace(
            "name = \"Liquid Glass\"",
            "name = \"Liquid Glass Reloaded\"",
        );
        std::fs::write(&lg_path, updated).expect("write updated lg");

        let mut reloaded = false;
        for _ in 0..40 {
            if let Some(ThemeReloadEvent::Reloaded { manifest, .. }) = ctrl.poll_theme_reload() {
                assert_eq!(manifest.name, "Liquid Glass Reloaded");
                assert_eq!(ctrl.panel().manifest().name, "Liquid Glass Reloaded");
                reloaded = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(
            reloaded,
            "expected ThemeWatcher to hot-reload modified theme"
        );

        let _ = std::fs::remove_dir_all(&sync_dir);
        let _ = std::fs::remove_dir_all(&watch_themes_dir);
    }

    #[test]
    fn applet_dock_loads_four_applets_renders_and_handles_hit_testing() {
        let root = repo_root();
        let sync_dir = temp_dir("applet-sync");
        let manifest = ThemeManifest::plastik_2026();
        let mut ctrl = KickerShellController::new(
            manifest,
            1.25,
            1920,
            test_config(sync_dir.clone(), root.join("themes")),
        )
        .expect("controller init");

        // All 6 kicker_applet plugins from plugins/ are loaded
        let ids = ctrl.loaded_applet_ids();
        assert_eq!(ids.len(), 6);
        assert!(ids.contains(&"org.krystal.weather-glass".to_string()));
        assert!(ids.contains(&"org.krystal.sysmon-mini".to_string()));
        assert!(ids.contains(&"org.krystal.media-mini-control".to_string()));
        assert!(ids.contains(&"org.krystal.clipboard-history".to_string()));
        assert!(ids.contains(&"org.krystal.dictation-superwhisper".to_string()));
        assert!(ids.contains(&"org.krystal.volume-mixer".to_string()));

        // Offscreen panel rendering includes the applet dock without error
        let panel_pixmap = ctrl.panel_mut().render_offscreen().expect("render panel");
        assert!(panel_pixmap.width() > 1920);

        // Hit-test each of the 6 applet dock slots and click the first one
        let ctx = ctrl.panel().render_context();
        let layout = ctrl.panel().compute_layout(&ctx);
        let rects = ctrl.panel().applet_slot_rects(&ctx, &layout);
        assert_eq!(rects.len(), 6);

        let first = rects[0];
        let lx = (first.x as f64 + first.width as f64 / 2.0) / 1.25;
        let ly = (first.y as f64 + first.height as f64 / 2.0) / 1.25;
        let hit = ctrl.hit_test_applet(lx, ly);
        assert!(hit.is_some());

        let click_ev = ctrl.handle_pointer_click(lx, ly);
        assert!(matches!(
            click_ev,
            Some(ShellActionEvent::AppletActionDispatched { .. })
        ));

        let _ = std::fs::remove_dir_all(&sync_dir);
    }
}
