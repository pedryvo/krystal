use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use shell_kicker::{
    DEFAULT_LOGICAL_WIDTH, KickerShellConfig, KickerShellController, load_theme_manifest,
};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    reexports::client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure,
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use theme_engine::ThemeManifest;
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
                let val = iter
                    .next()
                    .context("--theme requires a path argument")?;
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
                    "kde35-rs shell-kicker\n\n\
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

    let default_path = PathBuf::from("themes/plastik.toml");
    if default_path.exists() {
        return load_theme_manifest(&default_path);
    }

    Ok(ThemeManifest::plastik_2026())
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
    let conn = Connection::connect_to_env().context("failed to connect to Wayland display")?;
    let (globals, mut event_queue) =
        registry_queue_init(&conn).context("failed to initialize Wayland registry")?;
    let qh = event_queue.handle();

    let compositor =
        CompositorState::bind(&globals, &qh).context("wl_compositor is not available")?;
    let layer_shell =
        LayerShell::bind(&globals, &qh).context("zwlr_layer_shell_v1 is not available")?;
    let shm = Shm::bind(&globals, &qh).context("wl_shm is not available")?;

    let cfg = controller.panel().layer_config();
    let surface = compositor.create_surface(&qh);
    let layer = layer_shell.create_layer_surface(
        &qh,
        surface,
        cfg.layer,
        Some("kde35-kicker"),
        None,
    );

    layer.set_anchor(cfg.anchor);
    layer.set_exclusive_zone(cfg.exclusive_zone);
    layer.set_keyboard_interactivity(cfg.keyboard_interactivity);
    layer.set_size(0, cfg.logical_height);
    layer.commit();

    let initial_bytes =
        (controller.panel().logical_width() * cfg.physical_height * 4).max(4096) as usize;
    let pool = SlotPool::new(initial_bytes, &shm).context("failed to create wl_shm SlotPool")?;

    let mut app = WaylandKickerApp {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        layer,
        pointer: None,
        controller,
        first_configure: true,
        exit: false,
    };

    info!(
        theme = %app.controller.panel().manifest().id,
        exclusive_zone = cfg.exclusive_zone,
        "starting shell-kicker Wayland layer-shell loop"
    );

    loop {
        if app.controller.poll_theme_reload().is_some() && !app.first_configure {
            app.draw(&qh);
        }
        let _ = app.controller.poll_applet_outcomes();
        event_queue
            .blocking_dispatch(&mut app)
            .context("Wayland event dispatch failed")?;
        if app.exit {
            break;
        }
    }

    Ok(())
}

struct WaylandKickerApp {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    layer: LayerSurface,
    pointer: Option<wl_pointer::WlPointer>,
    controller: KickerShellController,
    first_configure: bool,
    exit: bool,
}

impl WaylandKickerApp {
    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let pixmap = match self.controller.panel_mut().render_offscreen() {
            Ok(p) => p,
            Err(err) => {
                warn!(error = %err, "failed to render kicker panel");
                return;
            }
        };

        let width = pixmap.width() as i32;
        let height = pixmap.height() as i32;
        let stride = width * 4;

        let (buffer, canvas) = match self.pool.create_buffer(
            width,
            height,
            stride,
            wl_shm::Format::Argb8888,
        ) {
            Ok(res) => res,
            Err(err) => {
                warn!(error = %err, "failed to allocate shm buffer");
                return;
            }
        };

        // tiny-skia stores premultiplied RGBA8; wl_shm::Format::Argb8888 on little-endian is BGRA8.
        for (dst, src) in canvas.as_chunks_mut::<4>().0.iter_mut().zip(pixmap.pixels().iter()) {
            dst[0] = src.blue();
            dst[1] = src.green();
            dst[2] = src.red();
            dst[3] = src.alpha();
        }

        let wl_surface = self.layer.wl_surface();
        wl_surface.damage_buffer(0, 0, width, height);
        wl_surface.frame(qh, wl_surface.clone());
        if let Err(err) = buffer.attach_to(wl_surface) {
            warn!(error = %err, "failed to attach shm buffer");
            return;
        }
        wl_surface.commit();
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
            self.controller
                .panel_mut()
                .set_scale_factor(new_factor as f32);
            surface.set_buffer_scale(new_factor);
            let cfg = self.controller.panel().layer_config();
            self.layer.set_exclusive_zone(cfg.exclusive_zone);
            if !self.first_configure {
                self.draw(qh);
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
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        self.draw(qh);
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
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if configure.new_size.0 > 0 {
            self.controller
                .panel_mut()
                .set_logical_width(configure.new_size.0);
        }

        if self.first_configure {
            self.first_configure = false;
            self.draw(qh);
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
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {}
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
        for event in events {
            match event.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                    if self
                        .controller
                        .handle_pointer_motion(event.position.0, event.position.1)
                    {
                        needs_redraw = true;
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if self.controller.handle_pointer_motion(-1.0, -1.0) {
                        needs_redraw = true;
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                    if let Some(action) = self
                        .controller
                        .handle_pointer_click(event.position.0, event.position.1)
                    {
                        debug!(?action, "kicker slot action");
                        let cfg = self.controller.panel().layer_config();
                        self.layer
                            .set_keyboard_interactivity(cfg.keyboard_interactivity);
                        needs_redraw = true;
                    }
                }
                _ => {}
            }
        }

        if needs_redraw && !self.first_configure {
            self.draw(qh);
        }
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
delegate_shm!(WaylandKickerApp);
delegate_registry!(WaylandKickerApp);
