//! `ai-hub` binary entrypoint: runs the `krystal` AI & MCP daemon, live KRunner UI,
//! and Global Selection Actions floating menu.

use std::path::PathBuf;

use ai_hub::{
    AiHubDaemon, ClipboardWatcherConfig, ClipboardWatcherDaemon, DaemonConfig, LiveKRunnerConfig,
    LiveKRunnerController, LiveKRunnerWindow, ProviderKind, WaylandWatchAdapter,
    default_plugins_dir, default_socket_path, render_selection_menu_offscreen,
    selection::{
        SelectionAction, SelectionActionMenu, SelectionMenuLayout, WaylandClipboardSource,
    },
};
use anyhow::Result;
use theme_engine::{
    RenderContext, ThemeError, ThemeManifest, WindowApp, WindowHost, WindowKeyEvent,
    WindowKeyState, WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;
use tokio::sync::watch;
use tracing::{info, warn};

const KEYSYM_RETURN: u32 = 0xff0d;
const KEYSYM_KP_ENTER: u32 = 0xff8d;
const KEYSYM_ESCAPE: u32 = 0xff1b;
const KEYSYM_UP: u32 = 0xff52;
const KEYSYM_DOWN: u32 = 0xff54;

/// Interactive Wayland/headless [`WindowApp`] wrapping [`SelectionActionMenu`] and
/// [`WaylandClipboardSource`].
pub struct SelectionMenuWindow {
    menu: SelectionActionMenu,
    clipboard: WaylandClipboardSource,
    manifest: ThemeManifest,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    last_layout: Option<SelectionMenuLayout>,
    last_output: Option<String>,
    dismissed: bool,
    exit_on_dismiss: bool,
}

impl SelectionMenuWindow {
    /// Creates a new [`SelectionMenuWindow`] and attempts an initial selection capture from Wayland.
    pub fn new(manifest: ThemeManifest) -> Self {
        let mut menu = SelectionActionMenu::default();
        let clipboard = WaylandClipboardSource::new();
        let _ = menu.capture_from(&clipboard);
        Self {
            menu,
            clipboard,
            manifest,
            logical_width: 260,
            logical_height: 220,
            scale_factor: 1.0,
            last_layout: None,
            last_output: None,
            dismissed: false,
            exit_on_dismiss: false,
        }
    }

    /// Configures whether pressing `Escape` exits the process (for live Wayland popup mode).
    #[must_use]
    pub fn with_exit_on_dismiss(mut self, exit_on_dismiss: bool) -> Self {
        self.exit_on_dismiss = exit_on_dismiss;
        self
    }

    /// Returns a shared reference to the underlying [`SelectionActionMenu`].
    #[must_use]
    pub fn menu(&self) -> &SelectionActionMenu {
        &self.menu
    }

    /// Returns a mutable reference to the underlying [`SelectionActionMenu`].
    pub fn menu_mut(&mut self) -> &mut SelectionActionMenu {
        &mut self.menu
    }

    /// Returns the most recent action execution summary, if any.
    #[must_use]
    pub fn last_output(&self) -> Option<&str> {
        self.last_output.as_deref()
    }

    /// Returns `true` if the user pressed `Escape` to dismiss the menu.
    #[must_use]
    pub fn is_dismissed(&self) -> bool {
        self.dismissed
    }

    fn execute_selected_action(&mut self) {
        if self.menu.payload().is_none() {
            let _ = self.menu.capture_from(&self.clipboard);
        }
        let action = self.menu.selected_action();
        match action {
            SelectionAction::SaveNote => match self.menu.execute_save_note() {
                Ok(saved) => {
                    let msg = format!(
                        "Saved quick-note ({} bytes) to {}",
                        saved.bytes_written,
                        saved.path.display()
                    );
                    info!("{msg}");
                    self.last_output = Some(msg);
                }
                Err(err) => {
                    warn!(error = %err, "save-note selection action failed");
                    self.last_output = Some(err.to_string());
                }
            },
            SelectionAction::Explain
            | SelectionAction::Summarize
            | SelectionAction::Translate
            | SelectionAction::Refactor => match self.menu.prepare_prompt(action) {
                Ok(prompt) => {
                    let msg = format!("{}: {}", action.label(), prompt.user_prompt);
                    info!(action = %action.id(), "prepared selection action prompt");
                    self.last_output = Some(msg);
                }
                Err(err) => {
                    warn!(action = %action.id(), error = %err, "selection action failed");
                    self.last_output = Some(err.to_string());
                }
            },
        }
    }

    fn compute_centered_anchor(&self, ctx: &RenderContext) -> (i32, i32) {
        match self.menu.compute_layout(&self.manifest, ctx, 0, 0) {
            Ok(layout) => {
                let x = ((ctx.physical_width.saturating_sub(layout.bounds.width)) / 2) as i32;
                let y = ((ctx.physical_height.saturating_sub(layout.bounds.height)) / 2) as i32;
                (x, y)
            }
            Err(_) => (0, 0),
        }
    }

    fn item_index_at_logical_pos(&mut self, logical_x: f64, logical_y: f64) -> Option<usize> {
        if self.last_layout.is_none() {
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
            let ctx = RenderContext::new(scale, phys_w, phys_h);
            let (ax, ay) = self.compute_centered_anchor(&ctx);
            self.last_layout = self.menu.compute_layout(&self.manifest, &ctx, ax, ay).ok();
        }
        let layout = self.last_layout.as_ref()?;
        let px = (logical_x * f64::from(layout.scale_factor)).round() as i32;
        let py = (logical_y * f64::from(layout.scale_factor)).round() as i32;

        layout.items.iter().position(|item| {
            px >= item.bounds.x
                && px < item.bounds.x + item.bounds.width as i32
                && py >= item.bounds.y
                && py < item.bounds.y + item.bounds.height as i32
        })
    }
}

impl WindowApp for SelectionMenuWindow {
    fn title(&self) -> &str {
        "Selection Actions"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let (ax, ay) = self.compute_centered_anchor(ctx);
        let layout = self
            .menu
            .compute_layout(&self.manifest, ctx, ax, ay)
            .map_err(|err| ThemeError::Render(err.to_string()))?;
        self.last_layout = Some(layout);
        render_selection_menu_offscreen(&self.menu, &self.manifest, ctx, ax, ay)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                if let Some(idx) = self.item_index_at_logical_pos(event.x, event.y)
                    && idx != self.menu.selected_index()
                {
                    return self.menu.select_by_index(idx).is_some();
                }
                false
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                if let Some(idx) = self.item_index_at_logical_pos(event.x, event.y) {
                    self.menu.select_by_index(idx);
                    self.execute_selected_action();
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
                self.menu.select_prev();
                true
            }
            KEYSYM_DOWN => {
                self.menu.select_next();
                true
            }
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                self.execute_selected_action();
                true
            }
            KEYSYM_ESCAPE => {
                self.dismissed = true;
                if self.exit_on_dismiss {
                    std::process::exit(0);
                }
                true
            }
            _ => false,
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

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .init();

    let mut config = DaemonConfig {
        socket_path: default_socket_path(),
        ..DaemonConfig::default()
    };
    let mut krunner_query: Option<String> = None;
    let mut selection_menu = false;
    let mut headless = false;

    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stdio" => config.stdio = true,
            "--headless" => headless = true,
            "--selection-menu" => selection_menu = true,
            "--socket" => {
                if let Some(val) = args.next() {
                    config.socket_path = PathBuf::from(val);
                }
            }
            "--provider" => {
                if let Some(val) = args.next() {
                    config.default_provider = val.parse::<ProviderKind>()?;
                }
            }
            "--krunner" => {
                let query = match args.peek() {
                    Some(next) if !next.starts_with("--") => args.next().unwrap_or_default(),
                    _ => String::new(),
                };
                krunner_query = Some(query);
            }
            _ => {}
        }
    }

    if let Some(query) = krunner_query {
        let controller = LiveKRunnerController::with_live_unix_sockets(
            ThemeManifest::plastik_2026(),
            LiveKRunnerConfig {
                plugins_dir: default_plugins_dir(),
                ..LiveKRunnerConfig::default()
            },
        );
        if headless {
            let mut window = LiveKRunnerWindow::new(controller)?.with_initial_query(&query);
            let pixmap = WindowHost::render_once_headless(&mut window, 680, 420, 1.0)?;
            if !query.trim().is_empty() {
                println!(
                    "{}",
                    serde_json::to_string_pretty(window.controller().results())?
                );
            } else {
                println!(
                    "{{\"mode\":\"krunner\",\"headless\":true,\"width\":{},\"height\":{}}}",
                    pixmap.width(),
                    pixmap.height()
                );
            }
            return Ok(());
        }

        let window = LiveKRunnerWindow::new(controller)?
            .with_exit_on_dismiss(true)
            .with_initial_query(query);
        WindowHost::run(window)?;
        return Ok(());
    }

    if selection_menu {
        if headless {
            let mut window = SelectionMenuWindow::new(ThemeManifest::plastik_2026());
            let pixmap = WindowHost::render_once_headless(&mut window, 260, 220, 1.0)?;
            let action_ids: Vec<&str> = window.menu().actions().iter().map(|a| a.id()).collect();
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "mode": "selection-menu",
                    "headless": true,
                    "width": pixmap.width(),
                    "height": pixmap.height(),
                    "actions": action_ids,
                }))?
            );
            return Ok(());
        }

        let window =
            SelectionMenuWindow::new(ThemeManifest::plastik_2026()).with_exit_on_dismiss(true);
        WindowHost::run(window)?;
        return Ok(());
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        if !config.stdio {
            let ctrl_c_tx = shutdown_tx.clone();
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    let _ = ctrl_c_tx.send(true);
                }
            });
        }

        let watcher_rx = shutdown_rx.clone();
        let watcher_handle = tokio::spawn(async move {
            match ClipboardWatcherDaemon::new(ClipboardWatcherConfig::default()) {
                Ok(mut watcher) => {
                    let adapter = WaylandWatchAdapter::new();
                    if let Err(err) = watcher.run_wl_paste_watch(&adapter, watcher_rx).await {
                        warn!(error = %err, "clipboard watcher stopped");
                    }
                }
                Err(err) => {
                    warn!(error = %err, "failed to initialize clipboard watcher daemon");
                }
            }
        });

        let daemon_res = AiHubDaemon::new(config).run_until(shutdown_rx).await;
        let _ = shutdown_tx.send(true);
        let _ = watcher_handle.await;
        daemon_res
    })
}

#[cfg(test)]
mod tests {
    use ai_hub::selection::MockClipboardSource;
    use theme_engine::WindowModifiers;

    use super::*;

    #[test]
    fn selection_menu_window_renders_headless_at_1x_and_15x_and_handles_input() {
        let mut window = SelectionMenuWindow::new(ThemeManifest::plastik_2026());
        let source = MockClipboardSource::new()
            .with_primary("fn main() { println!(\"krystal\"); }", "text/plain");
        window
            .menu_mut()
            .capture_from(&source)
            .expect("capture mock selection");

        let pixmap_1x = WindowHost::render_once_headless(&mut window, 260, 220, 1.0)
            .expect("1.0x headless render");
        assert_eq!(pixmap_1x.width(), 260);
        assert_eq!(pixmap_1x.height(), 220);
        assert!(pixmap_1x.data().iter().any(|&b| b != 0));

        let pixmap_15x = WindowHost::render_once_headless(&mut window, 260, 220, 1.5)
            .expect("1.5x headless render");
        assert_eq!(pixmap_15x.width(), 390);
        assert_eq!(pixmap_15x.height(), 330);
        assert!(pixmap_15x.data().iter().any(|&b| b != 0));

        // Keyboard Down/Up/Enter
        assert_eq!(window.menu().selected_index(), 0);
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_DOWN,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert_eq!(window.menu().selected_index(), 1);
        assert!(window.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: KEYSYM_UP,
            utf8: None,
            modifiers: WindowModifiers::default(),
        }));
        assert_eq!(window.menu().selected_index(), 0);

        // Pointer click on second item
        let layout = window.last_layout.as_ref().expect("layout cached").clone();
        let second = &layout.items[1];
        let click_x = f64::from(second.bounds.x + 10) / f64::from(layout.scale_factor);
        let click_y = f64::from(second.bounds.y + 5) / f64::from(layout.scale_factor);
        assert!(window.on_pointer_event(WindowPointerEvent {
            x: click_x,
            y: click_y,
            kind: WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            },
        }));
        assert_eq!(window.menu().selected_index(), 1);
        assert!(window.last_output().is_some());

        // Escape marks dismissed without exiting process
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
