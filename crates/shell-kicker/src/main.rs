use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use shell_kicker::live_integrations::LiveTrayService;
use shell_kicker::notifications::{
    NotificationCenter, NotificationToastRenderer, serve_notifications_daemon,
};
use shell_kicker::tray::TrayRegistry;
use shell_kicker::{
    DEFAULT_LOGICAL_WIDTH, KeyModifiers, KickerShellConfig, KickerShellController,
    ShellActionEvent, ShellKeyEvent, load_theme_manifest,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_output, delegate_pointer,
    delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::{
        calloop::{
            EventLoop, channel,
            timer::{TimeoutAction, Timer},
        },
        calloop_wayland_source::WaylandSource,
        client::{
            Connection, QueueHandle,
            globals::registry_queue_init,
            protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
        },
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use theme_engine::ThemeManifest;
use tiny_skia::Pixmap;
use tokio::sync::{RwLock, watch};
use tracing::{debug, info, warn};

const BTN_LEFT: u32 = 0x110;

#[derive(Debug, Clone)]
struct CliArgs {
    headless: bool,
    theme_path: Option<PathBuf>,
    scale: f32,
    width: u32,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            headless: false,
            theme_path: None,
            scale: 1.0,
            width: DEFAULT_LOGICAL_WIDTH,
        }
    }
}

fn parse_args() -> Result<CliArgs> {
    let mut args = CliArgs::default();
    let mut iter = std::env::args().skip(1);

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--headless" => args.headless = true,
            "--theme" => {
                let val = iter.next().context("--theme requires a path argument")?;
                args.theme_path = Some(PathBuf::from(val));
            }
            "--scale" => {
                let val = iter
                    .next()
                    .context("--scale requires a floating-point argument")?;
                let parsed: f32 = val
                    .parse()
                    .with_context(|| format!("invalid --scale value '{val}'"))?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    bail!("--scale must be a positive finite number, got {parsed}");
                }
                args.scale = parsed;
            }
            "--width" => {
                let val = iter
                    .next()
                    .context("--width requires an integer argument")?;
                let parsed: u32 = val
                    .parse()
                    .with_context(|| format!("invalid --width value '{val}'"))?;
                args.width = parsed.max(1);
            }
            "-h" | "--help" => {
                println!(
                    "krystal shell-kicker\n\n\
                     USAGE:\n  shell-kicker [OPTIONS]\n\n\
                     OPTIONS:\n  \
                     --headless        Run offscreen render smoke-test and exit\n  \
                     --theme <path>    Path to a theme .toml preset\n  \
                     --scale <f32>     Fractional HiDPI scale factor (default: 1.0)\n  \
                     --width <u32>     Logical panel width for offscreen mode (default: 1920)\n  \
                     -h, --help        Show this help message"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument: {other}"),
        }
    }

    Ok(args)
}

fn resolve_manifest(theme_path: Option<&PathBuf>) -> Result<ThemeManifest> {
    if let Some(path) = theme_path {
        return load_theme_manifest(path);
    }

    let candidates = [
        PathBuf::from("themes/frutiger-aero.toml"),
        PathBuf::from("/usr/share/krystal/themes/frutiger-aero.toml"),
        PathBuf::from("themes/plastik.toml"),
        PathBuf::from("/usr/share/krystal/themes/plastik.toml"),
    ];
    for candidate in candidates {
        if candidate.exists() {
            return load_theme_manifest(&candidate);
        }
    }

    Ok(ThemeManifest::plastik_2026())
}

struct BackgroundDaemonsHandle {
    shutdown_tx: watch::Sender<bool>,
    join_handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for BackgroundDaemonsHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

fn start_background_daemons(
    notification_center: Arc<RwLock<NotificationCenter>>,
    tray_registry: Arc<RwLock<TrayRegistry>>,
) -> Result<BackgroundDaemonsHandle> {
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let center_bg = Arc::clone(&notification_center);
    let tray_bg = Arc::clone(&tray_registry);

    let join_handle = std::thread::Builder::new()
        .name("kicker-daemons".to_string())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    warn!(error = %err, "failed to create tokio runtime for kicker background daemons");
                    return;
                }
            };

            rt.block_on(async move {
                let mut tray_service = LiveTrayService::new(Arc::clone(&tray_bg));
                let mut _dbus_conn = None;

                match zbus::Connection::session().await {
                    Ok(conn) => {
                        if let Err(err) = tray_service.start_on_connection(conn.clone()).await {
                            warn!(error = %err, "failed to start LiveTrayService on D-Bus session bus");
                        } else {
                            info!("LiveTrayService registered org.kde.StatusNotifierWatcher on session bus");
                        }

                        if let Err(err) = serve_notifications_daemon(&conn, Arc::clone(&center_bg)).await {
                            warn!(error = %err, "failed to start NotificationsDaemon on D-Bus session bus");
                        } else {
                            info!("NotificationsDaemon registered org.freedesktop.Notifications on session bus");
                        }

                        _dbus_conn = Some(conn);
                    }
                    Err(err) => {
                        warn!(
                            error = %err,
                            "D-Bus session bus unavailable; tray and notification daemons running in offline mode"
                        );
                    }
                }

                let mut expiry_tick = tokio::time::interval(Duration::from_millis(500));
                loop {
                    tokio::select! {
                        changed = shutdown_rx.changed() => {
                            if changed.is_err() || *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = expiry_tick.tick() => {
                            let mut center = center_bg.write().await;
                            let _ = center.expire_due(Instant::now());
                        }
                    }
                }
            });
        })
        .context("failed to spawn kicker background daemons thread")?;

    Ok(BackgroundDaemonsHandle {
        shutdown_tx,
        join_handle: Some(join_handle),
    })
}

fn main() -> Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .try_init();

    let args = parse_args()?;
    let manifest = resolve_manifest(args.theme_path.as_ref())?;
    let mut controller = KickerShellController::new(
        manifest,
        args.scale,
        args.width,
        KickerShellConfig::default(),
    )?;

    if args.headless {
        return run_headless(&mut controller);
    }

    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return run_wayland_panel(controller);
    }

    bail!("WAYLAND_DISPLAY is not set; pass --headless for offscreen smoke-testing");
}

fn run_headless(controller: &mut KickerShellController) -> Result<()> {
    let cfg = controller.panel().layer_config();
    let ctx = controller.panel().render_context();
    let layout = controller.panel().compute_layout(&ctx);
    let pixmap = controller.panel_mut().render_offscreen()?;

    info!(
        theme = %controller.panel().manifest().id,
        scale = cfg.scale_factor,
        exclusive_zone = cfg.exclusive_zone,
        pixmap_width = pixmap.width(),
        pixmap_height = pixmap.height(),
        loaded_applets = controller.loaded_applet_ids().len(),
        "headless kicker render succeeded"
    );
    println!(
        "shell-kicker headless ok: theme={} scale={} exclusive_zone={} size={}x{} slots=[k_button:{}x{}, taskbar:{}x{}, applet_dock:{}x{}, system_tray:{}x{}, clock:{}x{}]",
        controller.panel().manifest().id,
        cfg.scale_factor,
        cfg.exclusive_zone,
        pixmap.width(),
        pixmap.height(),
        layout.k_button.width,
        layout.k_button.height,
        layout.taskbar.width,
        layout.taskbar.height,
        layout.applet_dock.width,
        layout.applet_dock.height,
        layout.system_tray.width,
        layout.system_tray.height,
        layout.clock.width,
        layout.clock.height,
    );

    Ok(())
}

fn run_wayland_panel(controller: KickerShellController) -> Result<()> {
    let notification_center = Arc::new(RwLock::new(NotificationCenter::new()));
    let tray_registry = Arc::new(RwLock::new(TrayRegistry::new()));
    let daemons =
        start_background_daemons(Arc::clone(&notification_center), Arc::clone(&tray_registry))?;

    let conn = Connection::connect_to_env().context("failed to connect to Wayland display")?;
    let (globals, event_queue) =
        registry_queue_init(&conn).context("failed to initialize Wayland registry")?;
    let qh = event_queue.handle();

    let compositor =
        CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;

    let cfg = controller.panel().layer_config();
    let surface = compositor.create_surface(&qh);
    let layer =
        layer_shell.create_layer_surface(&qh, surface, cfg.layer, Some("krystal-kicker"), None);

    layer.set_anchor(cfg.anchor);
    layer.set_exclusive_zone(cfg.exclusive_zone);
    layer.set_keyboard_interactivity(cfg.keyboard_interactivity);
    layer.set_size(0, cfg.logical_height);
    layer.commit();

    let initial_bytes =
        (controller.panel().logical_width() * cfg.physical_height * 4).max(4096) as usize;
    let pool = SlotPool::new(initial_bytes, &shm).context("failed to create wl_shm SlotPool")?;
    let toast_renderer = NotificationToastRenderer::new(
        controller.panel().manifest().clone(),
        controller.panel().scale_factor(),
    );

    let (qs_tx, qs_rx) = channel::channel::<shell_kicker::quick_settings::QuickSettingsState>();

    let mut app = WaylandKickerApp {
        registry_state: RegistryState::new(&globals),
        compositor,
        layer_shell,
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        pointer: None,
        keyboard: None,
        modifiers: KeyModifiers::default(),
        controller,
        notification_center,
        tray_registry,
        toast_renderer,
        popup_overlay: None,
        toast_overlay: None,
        quick_settings_open: false,
        quick_settings_state: shell_kicker::quick_settings::QuickSettingsState::default(),
        qs_probe_tx: qs_tx,
        _daemons: daemons,
        first_configure: true,
        exit: false,
        last_clock_refresh: Instant::now(),
        last_hover_tick: Instant::now(),
        hover_animating: false,
        frame_callback_pending: false,
    };

    // Initial non-blocking background probe so Quick Settings already has real values on first click.
    app.spawn_async_quick_settings_probe();

    info!(
        theme = %app.controller.panel().manifest().id,
        exclusive_zone = cfg.exclusive_zone,
        "starting shell-kicker calloop Wayland layer-shell loop"
    );

    let mut event_loop: EventLoop<WaylandKickerApp> =
        EventLoop::try_new().context("failed to create calloop EventLoop")?;
    let loop_handle = event_loop.handle();

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|err| anyhow::anyhow!("failed to insert WaylandSource into calloop: {err:?}"))?;

    let qh_timer = qh.clone();
    loop_handle
        .insert_source(
            Timer::from_duration(Duration::from_millis(500)),
            move |_, _, app| {
                let mut needs_redraw = false;

                if let Some(event) = app.controller.poll_theme_reload() {
                    if let theme_engine::ThemeReloadEvent::Reloaded { ref manifest, .. } = event {
                        app.toast_renderer.set_theme((**manifest).clone());
                    }
                    if !app.first_configure {
                        needs_redraw = true;
                        app.sync_popup_overlay(&qh_timer);
                    }
                }
                if !app.controller.poll_applet_outcomes().is_empty() && !app.first_configure {
                    needs_redraw = true;
                }
                if app.last_clock_refresh.elapsed() >= Duration::from_secs(15) {
                    app.last_clock_refresh = Instant::now();
                    app.controller.refresh_clock_now();
                    if !app.first_configure {
                        needs_redraw = true;
                    }
                }
                if app.sync_tray_items() && !app.first_configure {
                    needs_redraw = true;
                }
                if !app.first_configure {
                    app.sync_toast_overlay(&qh_timer);
                    if needs_redraw {
                        app.draw(&qh_timer);
                    }
                }

                TimeoutAction::ToDuration(Duration::from_millis(500))
            },
        )
        .map_err(|err| anyhow::anyhow!("failed to insert housekeeping timer: {err:?}"))?;

    let qh_qs = qh.clone();
    loop_handle
        .insert_source(qs_rx, move |event, _, app| {
            if let channel::Event::Msg(fresh_state) = event {
                app.quick_settings_state = fresh_state;
                if app.quick_settings_open {
                    app.sync_popup_overlay(&qh_qs);
                }
            }
        })
        .map_err(|err| anyhow::anyhow!("failed to insert quick settings probe channel: {err:?}"))?;

    while !app.exit {
        event_loop
            .dispatch(None, &mut app)
            .context("calloop dispatch failed")?;
        let _ = conn.flush();
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePopupKind {
    CascadeMenu,
    PowerUserMenu,
    QuickSettings,
}

struct OverlaySurface {
    layer: LayerSurface,
    configured: bool,
    logical_width: u32,
    logical_height: u32,
}

struct WaylandKickerApp {
    registry_state: RegistryState,
    compositor: CompositorState,
    layer_shell: LayerShell,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    modifiers: KeyModifiers,
    controller: KickerShellController,
    notification_center: Arc<RwLock<NotificationCenter>>,
    tray_registry: Arc<RwLock<TrayRegistry>>,
    toast_renderer: NotificationToastRenderer,
    popup_overlay: Option<(ActivePopupKind, OverlaySurface)>,
    toast_overlay: Option<OverlaySurface>,
    quick_settings_open: bool,
    quick_settings_state: shell_kicker::quick_settings::QuickSettingsState,
    qs_probe_tx: channel::Sender<shell_kicker::quick_settings::QuickSettingsState>,
    _daemons: BackgroundDaemonsHandle,
    first_configure: bool,
    exit: bool,
    last_clock_refresh: Instant,
    last_hover_tick: Instant,
    hover_animating: bool,
    frame_callback_pending: bool,
}

fn spawn_krystal_app(cmd: &str) {
    let candidates: &[&str] = match cmd {
        "krate" => &["krate"],
        "kadenza" => &["kadenza"],
        "krystal-control" => &["krystal-control"],
        "terminal" => &["ghostty", "kitty", "alacritty", "foot", "xterm"],
        other => {
            let _ = std::process::Command::new(other)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn();
            return;
        }
    };
    for bin in candidates {
        match std::process::Command::new(bin)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(child) => {
                info!(app = %bin, pid = child.id(), "launched app from shell-kicker");
                return;
            }
            Err(err) => {
                debug!(app = %bin, error = %err, "candidate app failed to spawn");
            }
        }
    }
    warn!(cmd = %cmd, "no executable found to launch");
}

fn dispatch_shell_action(action: &ShellActionEvent) {
    match action {
        ShellActionEvent::PowerMenuAction(shell_kicker::menu::PowerMenuAction::OpenSetup {
            target: _,
        }) => {
            spawn_krystal_app("krystal-control");
        }
        ShellActionEvent::TaskbarAction(task_action) => {
            debug!(?task_action, "taskbar action dispatched");
        }
        ShellActionEvent::TrayItemClicked { id } => {
            debug!(item_id = %id, "tray item clicked");
        }
        _ => {}
    }
}

fn desired_popup(
    controller: &KickerShellController,
    quick_settings_open: bool,
) -> Option<ActivePopupKind> {
    if controller.power_menu().is_open() {
        Some(ActivePopupKind::PowerUserMenu)
    } else if controller.cascade_menu().is_open() {
        Some(ActivePopupKind::CascadeMenu)
    } else if quick_settings_open {
        Some(ActivePopupKind::QuickSettings)
    } else {
        None
    }
}

fn render_popup_pixmap(
    controller: &mut KickerShellController,
    kind: ActivePopupKind,
    quick_settings_state: &shell_kicker::quick_settings::QuickSettingsState,
) -> Result<Option<Pixmap>> {
    match kind {
        ActivePopupKind::CascadeMenu => {
            let menu_cfg = shell_kicker::menu_styles::load_shell_menu_config();
            controller.render_menu_style_offscreen(menu_cfg.menu_shell_style)
        }
        ActivePopupKind::PowerUserMenu => controller.render_power_menu_offscreen(),
        ActivePopupKind::QuickSettings => controller
            .render_quick_settings_offscreen(quick_settings_state)
            .map(Some),
    }
}

fn render_toast_overlay_pixmap(
    renderer: &mut NotificationToastRenderer,
    center: &Arc<RwLock<NotificationCenter>>,
) -> Result<Option<Pixmap>> {
    if let Ok(mut guard) = center.try_write() {
        let _ = guard.expire_due(Instant::now());
    }
    let Ok(guard) = center.try_read() else {
        return Ok(None);
    };
    let visible = guard.visible_toasts();
    renderer.render_toast_stack(&visible)
}

fn attach_pixmap_to_surface(
    pool: &mut SlotPool,
    wl_surface: &wl_surface::WlSurface,
    pixmap: &Pixmap,
    qh: &QueueHandle<WaylandKickerApp>,
    request_frame: bool,
) {
    let width = pixmap.width() as i32;
    let height = pixmap.height() as i32;
    let stride = width * 4;

    let (buffer, canvas) = match pool.create_buffer(width, height, stride, wl_shm::Format::Argb8888)
    {
        Ok(res) => res,
        Err(err) => {
            warn!(error = %err, "failed to allocate shm buffer");
            return;
        }
    };

    // tiny-skia stores premultiplied RGBA8; wl_shm::Format::Argb8888 on little-endian is BGRA8.
    for (dst, src) in canvas
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(pixmap.pixels().iter())
    {
        dst[0] = src.blue();
        dst[1] = src.green();
        dst[2] = src.red();
        dst[3] = src.alpha();
    }

    wl_surface.damage_buffer(0, 0, width, height);
    if request_frame {
        wl_surface.frame(qh, wl_surface.clone());
    }
    if let Err(err) = buffer.attach_to(wl_surface) {
        warn!(error = %err, "failed to attach shm buffer");
        return;
    }
    wl_surface.commit();
}

impl WaylandKickerApp {
    fn spawn_async_quick_settings_probe(&self) {
        let tx = self.qs_probe_tx.clone();
        std::thread::spawn(move || {
            let fresh = shell_kicker::quick_settings::QuickSettingsState::probe_system();
            let _ = tx.send(fresh);
        });
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let pixmap = match self.controller.panel_mut().render_offscreen() {
            Ok(p) => p,
            Err(err) => {
                warn!(error = %err, "failed to render kicker panel");
                return;
            }
        };

        let request_frame = self.hover_animating && !self.frame_callback_pending;
        if request_frame {
            self.frame_callback_pending = true;
        }
        attach_pixmap_to_surface(
            &mut self.pool,
            self.layer.wl_surface(),
            &pixmap,
            qh,
            request_frame,
        );
    }

    fn sync_tray_items(&mut self) -> bool {
        let Ok(guard) = self.tray_registry.try_read() else {
            return false;
        };
        let items: Vec<shell_kicker::panel::TrayItem> = guard
            .items()
            .iter()
            .map(|entry| shell_kicker::panel::TrayItem {
                id: entry.id.clone(),
                title: if !entry.title.trim().is_empty() {
                    entry.title.clone()
                } else {
                    entry.id.clone()
                },
                status: match entry.status {
                    shell_kicker::tray::SniStatus::Passive => {
                        krystal_protocol::dbus::TrayStatus::Passive
                    }
                    shell_kicker::tray::SniStatus::Active => {
                        krystal_protocol::dbus::TrayStatus::Active
                    }
                    shell_kicker::tray::SniStatus::NeedsAttention => {
                        krystal_protocol::dbus::TrayStatus::NeedsAttention
                    }
                },
            })
            .collect();
        let changed = items != self.controller.panel().tray_items();
        if changed {
            self.controller.panel_mut().set_tray_items(items);
        }
        changed
    }

    fn draw_popup_overlay(&mut self, qh: &QueueHandle<Self>) {
        let Some((kind, ref overlay)) = self.popup_overlay else {
            return;
        };
        if !overlay.configured {
            return;
        }
        let pixmap =
            match render_popup_pixmap(&mut self.controller, kind, &self.quick_settings_state) {
                Ok(Some(p)) => p,
                Ok(None) => return,
                Err(err) => {
                    warn!(error = %err, ?kind, "failed to render popup overlay");
                    return;
                }
            };
        attach_pixmap_to_surface(
            &mut self.pool,
            overlay.layer.wl_surface(),
            &pixmap,
            qh,
            false,
        );
    }

    fn sync_popup_overlay(&mut self, qh: &QueueHandle<Self>) {
        let Some(kind) = desired_popup(&self.controller, self.quick_settings_open) else {
            self.popup_overlay = None;
            return;
        };

        let needs_create = !matches!(self.popup_overlay, Some((active, _)) if active == kind);
        if needs_create {
            let scale = self.controller.panel().scale_factor().max(0.1);
            let pixmap =
                match render_popup_pixmap(&mut self.controller, kind, &self.quick_settings_state) {
                    Ok(Some(p)) => p,
                    Ok(None) => {
                        self.popup_overlay = None;
                        return;
                    }
                    Err(err) => {
                        warn!(error = %err, ?kind, "failed to render popup overlay");
                        return;
                    }
                };
            let logical_w = ((pixmap.width() as f32) / scale).round().max(1.0) as u32;
            let logical_h = ((pixmap.height() as f32) / scale).round().max(1.0) as u32;

            let surface = self.compositor.create_surface(qh);
            let buf_scale = scale.round().max(1.0) as i32;
            if buf_scale > 1 {
                surface.set_buffer_scale(buf_scale);
            }
            let menu_cfg = shell_kicker::menu_styles::load_shell_menu_config();
            let (namespace, anchor, interactivity, margin_bottom, margin_left, excl_zone) =
                match kind {
                    ActivePopupKind::CascadeMenu => match menu_cfg.menu_shell_style {
                        theme_engine::MenuShellStyle::Win8Start => (
                            "krystal-kicker-cascade-menu",
                            Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                            KeyboardInteractivity::Exclusive,
                            0,
                            0,
                            -1,
                        ),
                        theme_engine::MenuShellStyle::MacOsDock => (
                            "krystal-kicker-cascade-menu",
                            Anchor::BOTTOM,
                            KeyboardInteractivity::OnDemand,
                            8,
                            0,
                            0,
                        ),
                        _ => (
                            "krystal-kicker-cascade-menu",
                            Anchor::BOTTOM | Anchor::LEFT,
                            KeyboardInteractivity::OnDemand,
                            38,
                            2,
                            -1,
                        ),
                    },
                    ActivePopupKind::PowerUserMenu => (
                        "krystal-kicker-power-menu",
                        Anchor::empty(),
                        KeyboardInteractivity::Exclusive,
                        0,
                        0,
                        0,
                    ),
                    ActivePopupKind::QuickSettings => (
                        "krystal-kicker-quick-settings",
                        Anchor::BOTTOM | Anchor::RIGHT,
                        KeyboardInteractivity::OnDemand,
                        38,
                        0,
                        -1,
                    ),
                };
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Overlay,
                Some(namespace),
                None,
            );
            layer.set_anchor(anchor);
            layer.set_exclusive_zone(excl_zone);
            layer.set_keyboard_interactivity(interactivity);
            layer.set_margin(0, 0, margin_bottom, margin_left);
            if matches!(
                (kind, menu_cfg.menu_shell_style),
                (
                    ActivePopupKind::CascadeMenu,
                    theme_engine::MenuShellStyle::Win8Start
                )
            ) {
                layer.set_size(0, 0);
            } else {
                layer.set_size(logical_w, logical_h);
            }
            layer.commit();

            self.popup_overlay = Some((
                kind,
                OverlaySurface {
                    layer,
                    configured: false,
                    logical_width: logical_w,
                    logical_height: logical_h,
                },
            ));
        } else {
            self.draw_popup_overlay(qh);
        }
    }

    fn sync_toast_overlay(&mut self, qh: &QueueHandle<Self>) {
        let pixmap = match render_toast_overlay_pixmap(
            &mut self.toast_renderer,
            &self.notification_center,
        ) {
            Ok(Some(p)) => p,
            Ok(None) => {
                self.toast_overlay = None;
                return;
            }
            Err(err) => {
                warn!(error = %err, "failed to render notification toast stack");
                return;
            }
        };

        let scale = self.controller.panel().scale_factor().max(0.1);
        let logical_w = ((pixmap.width() as f32) / scale).round().max(1.0) as u32;
        let logical_h = ((pixmap.height() as f32) / scale).round().max(1.0) as u32;

        if self.toast_overlay.is_none() {
            let surface = self.compositor.create_surface(qh);
            let buf_scale = scale.round().max(1.0) as i32;
            if buf_scale > 1 {
                surface.set_buffer_scale(buf_scale);
            }
            let layer = self.layer_shell.create_layer_surface(
                qh,
                surface,
                Layer::Overlay,
                Some("krystal-kicker-notifications"),
                None,
            );
            layer.set_anchor(Anchor::TOP | Anchor::RIGHT);
            layer.set_exclusive_zone(0);
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_margin(12, 12, 0, 0);
            layer.set_size(logical_w, logical_h);
            layer.commit();

            self.toast_overlay = Some(OverlaySurface {
                layer,
                configured: false,
                logical_width: logical_w,
                logical_height: logical_h,
            });
            return;
        }

        if let Some(ref mut overlay) = self.toast_overlay {
            if overlay.logical_width != logical_w || overlay.logical_height != logical_h {
                overlay.logical_width = logical_w;
                overlay.logical_height = logical_h;
                overlay.layer.set_size(logical_w, logical_h);
                overlay.layer.commit();
            }
            if overlay.configured {
                attach_pixmap_to_surface(
                    &mut self.pool,
                    overlay.layer.wl_surface(),
                    &pixmap,
                    qh,
                    false,
                );
            }
        }
    }
}

impl CompositorHandler for WaylandKickerApp {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if new_factor > 0 {
            surface.set_buffer_scale(new_factor);
            if surface == self.layer.wl_surface() {
                self.controller
                    .panel_mut()
                    .set_scale_factor(new_factor as f32);
                self.toast_renderer.set_scale_factor(new_factor as f32);
                let cfg = self.controller.panel().layer_config();
                self.layer.set_exclusive_zone(cfg.exclusive_zone);
                if !self.first_configure {
                    self.draw(qh);
                    self.draw_popup_overlay(qh);
                    self.sync_toast_overlay(qh);
                }
            }
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if surface == self.layer.wl_surface() {
            self.frame_callback_pending = false;
            if self.hover_animating {
                // `tick_hover` expects milliseconds (`HOVER_TAU_MS = 55.0`), NOT seconds!
                let dt_ms =
                    (self.last_hover_tick.elapsed().as_secs_f32() * 1000.0).clamp(1.0, 100.0);
                self.last_hover_tick = Instant::now();
                self.hover_animating = self.controller.panel_mut().tick_hover(dt_ms);
                self.draw(qh);
            }
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for WaylandKickerApp {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for WaylandKickerApp {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let wl = layer.wl_surface();
        if wl == self.layer.wl_surface() {
            self.exit = true;
        } else if self
            .popup_overlay
            .as_ref()
            .is_some_and(|(_, ov)| ov.layer.wl_surface() == wl)
        {
            self.controller.cascade_menu_mut().set_open(false);
            self.controller.panel_mut().set_k_menu_open(false);
            self.controller.power_menu_mut().close();
            self.popup_overlay = None;
        } else if self
            .toast_overlay
            .as_ref()
            .is_some_and(|ov| ov.layer.wl_surface() == wl)
        {
            self.toast_overlay = None;
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let wl = layer.wl_surface();
        if wl == self.layer.wl_surface() {
            if configure.new_size.0 > 0 {
                self.controller
                    .panel_mut()
                    .set_logical_width(configure.new_size.0);
            }

            if self.first_configure {
                self.first_configure = false;
                self.draw(qh);
            }
            return;
        }

        if let Some((_, ref mut overlay)) = self.popup_overlay
            && overlay.layer.wl_surface() == wl
        {
            overlay.configured = true;
            self.draw_popup_overlay(qh);
            return;
        }

        if let Some(ref mut overlay) = self.toast_overlay
            && overlay.layer.wl_surface() == wl
        {
            overlay.configured = true;
            self.sync_toast_overlay(qh);
        }
    }
}

impl SeatHandler for WaylandKickerApp {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => self.pointer = Some(pointer),
                Err(err) => warn!(error = %err, "failed to create wl_pointer"),
            }
        }
        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard(qh, &seat, None) {
                Ok(keyboard) => self.keyboard = Some(keyboard),
                Err(err) => warn!(error = %err, "failed to create wl_keyboard"),
            }
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(pointer) = self.pointer.take()
        {
            pointer.release();
        }
        if capability == Capability::Keyboard
            && let Some(keyboard) = self.keyboard.take()
        {
            keyboard.release();
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl PointerHandler for WaylandKickerApp {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut needs_redraw = false;
        let mut sync_popup = false;

        for event in events {
            let is_popup_surface = self
                .popup_overlay
                .as_ref()
                .is_some_and(|(_, ov)| *ov.layer.wl_surface() == event.surface);
            let is_toast_surface = self
                .toast_overlay
                .as_ref()
                .is_some_and(|ov| *ov.layer.wl_surface() == event.surface);

            if is_popup_surface {
                if let PointerEventKind::Press { button, .. } = event.kind
                    && button == BTN_LEFT
                {
                    if matches!(
                        self.popup_overlay,
                        Some((ActivePopupKind::QuickSettings, _))
                    ) {
                        if let Some(qs_action) =
                            shell_kicker::quick_settings::handle_quick_settings_click(
                                &mut self.quick_settings_state,
                                event.position.0,
                                event.position.1,
                            )
                        {
                            info!(?qs_action, "quick settings click");
                            if qs_action
                                == shell_kicker::quick_settings::QuickSettingsClickAction::OpenControlCenter
                            {
                                spawn_krystal_app("krystal-control");
                                self.quick_settings_open = false;
                            }
                            sync_popup = true;
                        }
                    } else if matches!(self.popup_overlay, Some((ActivePopupKind::CascadeMenu, _)))
                    {
                        let menu_cfg = shell_kicker::menu_styles::load_shell_menu_config();
                        if let Some(menu_action) =
                            shell_kicker::menu_styles::handle_menu_style_click(
                                menu_cfg.menu_shell_style,
                                event.position.0,
                                event.position.1,
                            )
                        {
                            info!(
                                ?menu_action,
                                x = event.position.0,
                                y = event.position.1,
                                "start menu click"
                            );
                            match menu_action {
                                shell_kicker::menu_styles::MenuStyleAction::LaunchCommand(cmd) => {
                                    spawn_krystal_app(cmd);
                                    self.controller.handle_key_press(&ShellKeyEvent {
                                        keysym: 0xff1b,
                                        utf8: None,
                                        modifiers: KeyModifiers::default(),
                                    });
                                    sync_popup = true;
                                    needs_redraw = true;
                                }
                                shell_kicker::menu_styles::MenuStyleAction::OpenPowerMenu => {
                                    self.controller
                                        .handle_key_press(&ShellKeyEvent::super_alt_space());
                                    sync_popup = true;
                                    needs_redraw = true;
                                }
                            }
                        } else {
                            info!(
                                x = event.position.0,
                                y = event.position.1,
                                style = ?menu_cfg.menu_shell_style,
                                "unhandled click inside start menu"
                            );
                        }
                    } else if let Some(action) = self
                        .controller
                        .handle_popup_pointer_click(event.position.0, event.position.1)
                    {
                        debug!(?action, "popup overlay action");
                        if matches!(action, ShellActionEvent::ThemeSwitched { .. }) {
                            self.toast_renderer
                                .set_theme(self.controller.panel().manifest().clone());
                        }
                        sync_popup = true;
                        needs_redraw = true;
                    }
                }
                continue;
            }

            if is_toast_surface {
                continue;
            }

            match event.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    if self
                        .controller
                        .handle_pointer_motion(event.position.0, event.position.1)
                    {
                        self.hover_animating = true;
                        self.last_hover_tick = Instant::now();
                        needs_redraw = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if self.controller.handle_pointer_motion(-1.0, -1.0) {
                        self.hover_animating = true;
                        self.last_hover_tick = Instant::now();
                        needs_redraw = true;
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                    let panel_w = (self.controller.panel().logical_width() as f64).max(1.0);
                    let clicked_tray_area = event.position.0 >= (panel_w - 220.0);
                    // Handle clicks on the 4 pinned Quick Launch SVG icons when taskbar is empty.
                    let ql_hit = if self.controller.panel().tasks().is_empty() {
                        let scale = self.controller.panel().scale_factor().max(0.1) as f64;
                        let ctx = self.controller.panel().render_context();
                        let layout = self.controller.panel().compute_layout(&ctx);
                        let tb_x = (layout.taskbar.x as f64) / scale;
                        let lx = event.position.0 - tb_x;
                        if (0.0..160.0).contains(&lx) {
                            let idx = ((lx - 6.0) / 36.0).floor() as isize;
                            match idx {
                                0 => Some("krate"),
                                1 => Some("kadenza"),
                                2 => Some("terminal"),
                                3 => Some("krystal-control"),
                                _ => None,
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    if let Some(cmd) = ql_hit {
                        info!(app = %cmd, "quick launch click");
                        self.quick_settings_open = false;
                        spawn_krystal_app(cmd);
                        sync_popup = true;
                    } else if let Some(action) = self
                        .controller
                        .handle_pointer_click(event.position.0, event.position.1)
                    {
                        info!(?action, "kicker slot action");
                        if matches!(action, ShellActionEvent::TrayItemClicked { .. }) {
                            self.quick_settings_open = !self.quick_settings_open;
                            if self.quick_settings_open {
                                self.spawn_async_quick_settings_probe();
                            }
                        } else {
                            self.quick_settings_open = false;
                            dispatch_shell_action(&action);
                        }
                        let cfg = self.controller.panel().layer_config();
                        self.layer
                            .set_keyboard_interactivity(cfg.keyboard_interactivity);
                        sync_popup = true;
                        needs_redraw = true;
                    } else if clicked_tray_area {
                        info!("tray area click toggling Quick Settings");
                        self.quick_settings_open = !self.quick_settings_open;
                        if self.quick_settings_open {
                            self.spawn_async_quick_settings_probe();
                        }
                        sync_popup = true;
                    }
                }
                _ => {}
            }
        }

        if sync_popup {
            self.sync_popup_overlay(qh);
        }

        if needs_redraw && !self.first_configure {
            self.draw(qh);
        }
    }
}

impl KeyboardHandler for WaylandKickerApp {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        if event.keysym.raw() == 0xff1b && self.quick_settings_open {
            self.quick_settings_open = false;
            self.sync_popup_overlay(qh);
            return;
        }
        let shell_event = ShellKeyEvent {
            keysym: event.keysym.raw(),
            utf8: event.utf8,
            modifiers: self.modifiers,
        };
        if let Some(action) = self.controller.handle_key_press(&shell_event) {
            debug!(?action, "kicker key action");
            if matches!(action, ShellActionEvent::ThemeSwitched { .. }) {
                self.toast_renderer
                    .set_theme(self.controller.panel().manifest().clone());
            }
            let cfg = self.controller.panel().layer_config();
            self.layer
                .set_keyboard_interactivity(cfg.keyboard_interactivity);
            self.sync_popup_overlay(qh);
            if !self.first_configure {
                self.draw(qh);
            }
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _layout: u32,
    ) {
        self.modifiers = KeyModifiers {
            ctrl: modifiers.ctrl,
            alt: modifiers.alt,
            shift: modifiers.shift,
            super_key: modifiers.logo,
        };
    }
}

impl ShmHandler for WaylandKickerApp {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for WaylandKickerApp {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(WaylandKickerApp);
delegate_output!(WaylandKickerApp);
delegate_layer!(WaylandKickerApp);
delegate_seat!(WaylandKickerApp);
delegate_pointer!(WaylandKickerApp);
delegate_keyboard!(WaylandKickerApp);
delegate_shm!(WaylandKickerApp);
delegate_registry!(WaylandKickerApp);

#[cfg(test)]
mod tests {
    use super::*;
    use krystal_protocol::NotificationUrgency;
    use shell_kicker::notifications::NotifyRequest;

    #[test]
    fn start_background_daemons_initializes_gracefully_and_shuts_down() {
        let center = Arc::new(RwLock::new(NotificationCenter::new()));
        let registry = Arc::new(RwLock::new(TrayRegistry::new()));

        let handle = start_background_daemons(Arc::clone(&center), Arc::clone(&registry))
            .expect("start_background_daemons should succeed even without a D-Bus session bus");

        // Give the background runtime thread a moment to enter its event loop.
        std::thread::sleep(Duration::from_millis(50));

        assert!(center.blocking_read().is_empty());
        assert_eq!(registry.blocking_read().len(), 0);

        drop(handle);
    }

    #[test]
    fn popup_overlay_renders_buffers_when_cascade_and_power_menus_open() {
        let manifest = ThemeManifest::plastik_2026();
        let mut ctrl = KickerShellController::new(
            manifest,
            1.5,
            DEFAULT_LOGICAL_WIDTH,
            KickerShellConfig::default(),
        )
        .expect("controller init");

        let qs = shell_kicker::quick_settings::QuickSettingsState::default();
        assert!(desired_popup(&ctrl, false).is_none());
        assert_eq!(
            desired_popup(&ctrl, true),
            Some(ActivePopupKind::QuickSettings)
        );
        let qs_pixmap = render_popup_pixmap(&mut ctrl, ActivePopupKind::QuickSettings, &qs)
            .expect("quick settings render")
            .expect("quick settings pixmap should be Some when open");
        assert!(qs_pixmap.width() > 0 && qs_pixmap.height() > 0);
        assert!(qs_pixmap.data().iter().any(|&b| b != 0));

        // Click K-button to open CascadeMenu.
        let ctx = ctrl.panel().render_context();
        let layout = ctrl.panel().compute_layout(&ctx);
        let kx = (layout.k_button.x as f64 + 4.0) / 1.5;
        let ky = (layout.k_button.y as f64 + 4.0) / 1.5;
        ctrl.handle_pointer_click(kx, ky);

        assert_eq!(
            desired_popup(&ctrl, false),
            Some(ActivePopupKind::CascadeMenu)
        );
        let cascade_pixmap = render_popup_pixmap(&mut ctrl, ActivePopupKind::CascadeMenu, &qs)
            .expect("cascade render")
            .expect("cascade pixmap should be Some when open");
        assert!(cascade_pixmap.width() > 0 && cascade_pixmap.height() > 0);
        assert!(cascade_pixmap.data().iter().any(|&b| b != 0));

        // Super+Alt+Space opens PowerUserMenu and closes CascadeMenu.
        ctrl.handle_key_press(&ShellKeyEvent::super_alt_space());
        assert_eq!(
            desired_popup(&ctrl, false),
            Some(ActivePopupKind::PowerUserMenu)
        );
        let power_pixmap = render_popup_pixmap(&mut ctrl, ActivePopupKind::PowerUserMenu, &qs)
            .expect("power render")
            .expect("power pixmap should be Some when open");
        assert!(power_pixmap.width() > 0 && power_pixmap.height() > 0);
        assert!(power_pixmap.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn toast_overlay_renders_buffer_when_notification_center_has_visible_toasts() {
        let manifest = ThemeManifest::plastik_2026();
        let center = Arc::new(RwLock::new(NotificationCenter::new()));
        let mut toast_renderer = NotificationToastRenderer::new(manifest, 1.5);

        assert!(
            render_toast_overlay_pixmap(&mut toast_renderer, &center)
                .expect("empty toast render")
                .is_none()
        );

        {
            let mut guard = center.blocking_write();
            guard.notify(NotifyRequest {
                app_name: "krystal-test".to_string(),
                replaces_id: 0,
                app_icon: String::new(),
                summary: "Build Complete".to_string(),
                body: "All crates compiled cleanly.".to_string(),
                actions: Vec::new(),
                urgency: NotificationUrgency::Normal,
                resident: false,
                transient: false,
                desktop_entry: None,
                category: None,
                expire_timeout: 5_000,
            });
        }

        let pixmap = render_toast_overlay_pixmap(&mut toast_renderer, &center)
            .expect("toast render")
            .expect("toast pixmap should be Some when notification is visible");
        assert!(pixmap.width() > 0 && pixmap.height() > 0);
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }
}
