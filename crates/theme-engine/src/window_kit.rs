//! Reusable Wayland `xdg_shell` + `wl_shm` + `wl_seat` window host for `krystal` applications.
//!
//! Applications implement [`WindowApp`] using [`RenderContext`] and `tiny_skia::Pixmap` for
//! HiDPI-aware vector rendering, and either run live on Wayland via [`WindowHost::run`] or render
//! offscreen in CI/tests via [`WindowHost::render_once_headless`].

use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, delegate_xdg_shell, delegate_xdg_window,
    output::{OutputHandler, OutputState},
    reexports::client::{
        Connection, QueueHandle,
        globals::registry_queue_init,
        protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
    },
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers},
        pointer::{
            AxisScroll, BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind,
            PointerHandler,
        },
    },
    shell::{
        WaylandSurface,
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use tiny_skia::Pixmap;

use crate::{RenderContext, ThemeError};

/// Mouse button identifier delivered in [`WindowPointerKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowPointerButton {
    Left,
    Right,
    Middle,
    Other(u32),
}

impl WindowPointerButton {
    /// Converts a Linux input event button code (e.g., `BTN_LEFT`) into [`WindowPointerButton`].
    pub fn from_linux_button(button: u32) -> Self {
        match button {
            BTN_LEFT => Self::Left,
            BTN_RIGHT => Self::Right,
            BTN_MIDDLE => Self::Middle,
            other => Self::Other(other),
        }
    }
}

/// Kind of pointer interaction on a window surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WindowPointerKind {
    Enter,
    Leave,
    Motion,
    Press { button: WindowPointerButton },
    Release { button: WindowPointerButton },
    Scroll { delta_x: f64, delta_y: f64 },
}

/// Pointer event in surface-local logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowPointerEvent {
    pub x: f64,
    pub y: f64,
    pub kind: WindowPointerKind,
}

/// Key press/release state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKeyState {
    Pressed,
    Released,
}

/// Active keyboard modifier flags.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowModifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    pub caps_lock: bool,
}

impl From<Modifiers> for WindowModifiers {
    fn from(m: Modifiers) -> Self {
        Self {
            ctrl: m.ctrl,
            alt: m.alt,
            shift: m.shift,
            logo: m.logo,
            caps_lock: m.caps_lock,
        }
    }
}

/// Keyboard event delivered to [`WindowApp::on_key_event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowKeyEvent {
    pub state: WindowKeyState,
    pub raw_code: u32,
    pub keysym: u32,
    pub utf8: Option<String>,
    pub modifiers: WindowModifiers,
}

/// Application trait hosted by [`WindowHost`] on Wayland or in headless mode.
pub trait WindowApp {
    /// Window title displayed by the compositor.
    fn title(&self) -> &str;

    /// Initial logical window size `(width, height)` in logical pixels.
    fn initial_size(&self) -> (u32, u32);

    /// Renders the current frame into a premultiplied RGBA8 `tiny_skia::Pixmap` at physical resolution.
    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError>;

    /// Handles a pointer event. Returns `true` if the window should be redrawn.
    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool;

    /// Handles a keyboard event. Returns `true` if the window should be redrawn.
    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool;

    /// Notifies the application of a logical size or scale factor change.
    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32);

    /// Advances time-based animations by `dt_ms` milliseconds.
    ///
    /// Returns `true` if the window should be redrawn. Default implementation is a no-op.
    fn tick(&mut self, _dt_ms: f32) -> bool {
        false
    }
}

/// Wayland `xdg_shell` + `wl_shm` window host and headless test runner.
pub struct WindowHost;

impl WindowHost {
    /// Runs `app` in a blocking Wayland `xdg_shell` event loop until the window is closed.
    pub fn run(mut app: impl WindowApp + 'static) -> Result<(), ThemeError> {
        let conn = Connection::connect_to_env()
            .map_err(|err| ThemeError::Render(format!("failed to connect to Wayland: {err}")))?;
        let (globals, mut event_queue) = registry_queue_init::<WaylandWindowState<_>>(&conn)
            .map_err(|err| {
                ThemeError::Render(format!("failed to initialize Wayland registry: {err}"))
            })?;
        let qh = event_queue.handle();

        let compositor = CompositorState::bind(&globals, &qh)
            .map_err(|err| ThemeError::Render(format!("wl_compositor unavailable: {err}")))?;
        let xdg_shell = XdgShell::bind(&globals, &qh)
            .map_err(|err| ThemeError::Render(format!("xdg_wm_base unavailable: {err}")))?;
        let shm = Shm::bind(&globals, &qh)
            .map_err(|err| ThemeError::Render(format!("wl_shm unavailable: {err}")))?;

        let (init_w, init_h) = app.initial_size();
        let logical_width = init_w.max(1);
        let logical_height = init_h.max(1);
        app.on_resize(logical_width, logical_height, 1.0);

        let surface = compositor.create_surface(&qh);
        let window = xdg_shell.create_window(surface, WindowDecorations::RequestServer, &qh);
        window.set_title(app.title());
        window.set_min_size(Some((1, 1)));
        window.commit();

        let initial_bytes = (logical_width * logical_height * 4).max(4096) as usize;
        let pool = SlotPool::new(initial_bytes, &shm).map_err(|err| {
            ThemeError::Render(format!("failed to create wl_shm SlotPool: {err}"))
        })?;

        let mut state = WaylandWindowState {
            registry_state: RegistryState::new(&globals),
            seat_state: SeatState::new(&globals, &qh),
            output_state: OutputState::new(&globals, &qh),
            shm,
            pool,
            window,
            pointer: None,
            keyboard: None,
            modifiers: WindowModifiers::default(),
            app,
            logical_width,
            logical_height,
            scale_factor: 1.0,
            first_configure: true,
            frame_callback_pending: false,
            last_frame_instant: None,
            exit: false,
            last_render_error: None,
        };

        loop {
            event_queue
                .blocking_dispatch(&mut state)
                .map_err(|err| ThemeError::Render(format!("Wayland dispatch failed: {err}")))?;
            if let Some(err) = state.last_render_error.take() {
                return Err(err);
            }
            if state.exit {
                break;
            }
        }

        Ok(())
    }

    /// Renders a single frame offscreen without requiring a Wayland compositor.
    ///
    /// Useful for headless smoke tests and CI verification at arbitrary HiDPI scale factors.
    pub fn render_once_headless<A: WindowApp + ?Sized>(
        app: &mut A,
        width: u32,
        height: u32,
        scale_factor: f32,
    ) -> Result<Pixmap, ThemeError> {
        let logical_w = width.max(1);
        let logical_h = height.max(1);
        let scale = sanitize_scale(scale_factor);
        let physical_w = ((logical_w as f32) * scale).round().max(1.0) as u32;
        let physical_h = ((logical_h as f32) * scale).round().max(1.0) as u32;

        app.on_resize(logical_w, logical_h, scale);
        let ctx = RenderContext::new(scale, physical_w, physical_h);
        app.render(&ctx)
    }
}

fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn scroll_delta(scroll: AxisScroll) -> f64 {
    if scroll.absolute != 0.0 {
        scroll.absolute
    } else if scroll.discrete != 0 {
        f64::from(scroll.discrete) * 15.0
    } else {
        0.0
    }
}

struct WaylandWindowState<A: WindowApp + 'static> {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    window: Window,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    modifiers: WindowModifiers,
    app: A,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    first_configure: bool,
    frame_callback_pending: bool,
    last_frame_instant: Option<std::time::Instant>,
    exit: bool,
    last_render_error: Option<ThemeError>,
}

impl<A: WindowApp + 'static> WaylandWindowState<A> {
    fn render_context(&self) -> RenderContext {
        let physical_w = ((self.logical_width as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let physical_h = ((self.logical_height as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        RenderContext::new(self.scale_factor, physical_w, physical_h)
    }

    fn draw(&mut self, qh: &QueueHandle<Self>) {
        let ctx = self.render_context();
        let pixmap = match self.app.render(&ctx) {
            Ok(p) => p,
            Err(err) => {
                self.last_render_error = Some(err);
                self.exit = true;
                return;
            }
        };

        let width = pixmap.width() as i32;
        let height = pixmap.height() as i32;
        let stride = width * 4;

        let (buffer, canvas) =
            match self
                .pool
                .create_buffer(width, height, stride, wl_shm::Format::Argb8888)
            {
                Ok(res) => res,
                Err(err) => {
                    self.last_render_error = Some(ThemeError::Render(format!(
                        "failed to allocate wl_shm buffer: {err}"
                    )));
                    self.exit = true;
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

        let wl_surface = self.window.wl_surface();
        wl_surface.damage_buffer(0, 0, width, height);
        if let Err(err) = buffer.attach_to(wl_surface) {
            self.last_render_error = Some(ThemeError::Render(format!(
                "failed to attach wl_shm buffer: {err}"
            )));
            self.exit = true;
            return;
        }
        if !self.frame_callback_pending {
            wl_surface.frame(qh, wl_surface.clone());
            self.frame_callback_pending = true;
        }
        wl_surface.commit();
    }
}

impl<A: WindowApp + 'static> CompositorHandler for WaylandWindowState<A> {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        if new_factor > 0 {
            self.scale_factor = new_factor as f32;
            surface.set_buffer_scale(new_factor);
            self.app
                .on_resize(self.logical_width, self.logical_height, self.scale_factor);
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
        self.frame_callback_pending = false;
        let now = std::time::Instant::now();
        let dt_ms = match self.last_frame_instant.replace(now) {
            Some(prev) => (now.saturating_duration_since(prev).as_secs_f32() * 1000.0).min(100.0),
            None => 1000.0 / 60.0,
        };
        if self.app.tick(dt_ms) && !self.first_configure {
            self.draw(qh);
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        if let Some(info) = self.output_state.info(output)
            && info.scale_factor > 0
        {
            let new_scale = info.scale_factor as f32;
            if (new_scale - self.scale_factor).abs() > f32::EPSILON {
                self.scale_factor = new_scale;
                surface.set_buffer_scale(info.scale_factor);
                self.app
                    .on_resize(self.logical_width, self.logical_height, self.scale_factor);
                if !self.first_configure {
                    self.draw(qh);
                }
            }
        }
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

impl<A: WindowApp + 'static> OutputHandler for WaylandWindowState<A> {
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

impl<A: WindowApp + 'static> WindowHandler for WaylandWindowState<A> {
    fn request_close(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _window: &Window) {
        self.exit = true;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _window: &Window,
        configure: WindowConfigure,
        _serial: u32,
    ) {
        let new_w = configure
            .new_size
            .0
            .map(|w| w.get())
            .unwrap_or(self.logical_width)
            .max(1);
        let new_h = configure
            .new_size
            .1
            .map(|h| h.get())
            .unwrap_or(self.logical_height)
            .max(1);

        let size_changed = new_w != self.logical_width || new_h != self.logical_height;
        self.logical_width = new_w;
        self.logical_height = new_h;

        if self.first_configure || size_changed {
            self.app
                .on_resize(self.logical_width, self.logical_height, self.scale_factor);
        }

        if self.first_configure {
            self.first_configure = false;
            self.draw(qh);
        } else if size_changed {
            self.draw(qh);
        }
    }
}

impl<A: WindowApp + 'static> SeatHandler for WaylandWindowState<A> {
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
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointer = Some(pointer);
        }
        if capability == Capability::Keyboard
            && self.keyboard.is_none()
            && let Ok(keyboard) = self.seat_state.get_keyboard(qh, &seat, None)
        {
            self.keyboard = Some(keyboard);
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

impl<A: WindowApp + 'static> PointerHandler for WaylandWindowState<A> {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut needs_redraw = false;
        for event in events {
            let kind = match event.kind {
                PointerEventKind::Enter { .. } => WindowPointerKind::Enter,
                PointerEventKind::Leave { .. } => WindowPointerKind::Leave,
                PointerEventKind::Motion { .. } => WindowPointerKind::Motion,
                PointerEventKind::Press { button, .. } => WindowPointerKind::Press {
                    button: WindowPointerButton::from_linux_button(button),
                },
                PointerEventKind::Release { button, .. } => WindowPointerKind::Release {
                    button: WindowPointerButton::from_linux_button(button),
                },
                PointerEventKind::Axis {
                    horizontal,
                    vertical,
                    ..
                } => WindowPointerKind::Scroll {
                    delta_x: scroll_delta(horizontal),
                    delta_y: scroll_delta(vertical),
                },
            };

            let mapped = WindowPointerEvent {
                x: event.position.0,
                y: event.position.1,
                kind,
            };
            if self.app.on_pointer_event(mapped) {
                needs_redraw = true;
            }
        }

        if needs_redraw && !self.first_configure {
            self.draw(qh);
        }
    }
}

impl<A: WindowApp + 'static> KeyboardHandler for WaylandWindowState<A> {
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
        let mapped = WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: event.raw_code,
            keysym: event.keysym.raw(),
            utf8: event.utf8,
            modifiers: self.modifiers,
        };
        if self.app.on_key_event(mapped) && !self.first_configure {
            self.draw(qh);
        }
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        event: KeyEvent,
    ) {
        let mapped = WindowKeyEvent {
            state: WindowKeyState::Released,
            raw_code: event.raw_code,
            keysym: event.keysym.raw(),
            utf8: event.utf8,
            modifiers: self.modifiers,
        };
        if self.app.on_key_event(mapped) && !self.first_configure {
            self.draw(qh);
        }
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
        self.modifiers = modifiers.into();
    }
}

impl<A: WindowApp + 'static> ShmHandler for WaylandWindowState<A> {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl<A: WindowApp + 'static> ProvidesRegistryState for WaylandWindowState<A> {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }

    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_output!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_shm!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_seat!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_keyboard!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_pointer!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_xdg_shell!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_xdg_window!(@<A: WindowApp + 'static> WaylandWindowState<A>);
delegate_registry!(@<A: WindowApp + 'static> WaylandWindowState<A>);

#[cfg(test)]
mod tests {
    use super::*;

    struct MockWindowApp {
        title: String,
        initial: (u32, u32),
        resizes: Vec<(u32, u32, f32)>,
        pointer_events: Vec<WindowPointerEvent>,
        key_events: Vec<WindowKeyEvent>,
        render_count: usize,
        redraw_on_input: bool,
    }

    impl MockWindowApp {
        fn new() -> Self {
            Self {
                title: "Mock KRYSTAL Window".to_string(),
                initial: (640, 480),
                resizes: Vec::new(),
                pointer_events: Vec::new(),
                key_events: Vec::new(),
                render_count: 0,
                redraw_on_input: true,
            }
        }
    }

    impl WindowApp for MockWindowApp {
        fn title(&self) -> &str {
            &self.title
        }

        fn initial_size(&self) -> (u32, u32) {
            self.initial
        }

        fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
            self.render_count += 1;
            let mut pixmap = Pixmap::new(ctx.physical_width, ctx.physical_height)
                .ok_or_else(|| ThemeError::Render("failed to allocate mock pixmap".to_string()))?;
            pixmap.fill(tiny_skia::Color::from_rgba8(0xD4, 0xD0, 0xC8, 0xFF));
            Ok(pixmap)
        }

        fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
            self.pointer_events.push(event);
            self.redraw_on_input
        }

        fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
            self.key_events.push(event);
            self.redraw_on_input
        }

        fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
            self.resizes.push((width, height, scale_factor));
        }
    }

    #[test]
    fn headless_render_at_1x_and_15x() {
        let mut app = MockWindowApp::new();
        assert_eq!(app.title(), "Mock KRYSTAL Window");
        assert_eq!(app.initial_size(), (640, 480));

        let pixmap_1x =
            WindowHost::render_once_headless(&mut app, 400, 300, 1.0).expect("1x headless render");
        assert_eq!(pixmap_1x.width(), 400);
        assert_eq!(pixmap_1x.height(), 300);

        let pixmap_15x = WindowHost::render_once_headless(&mut app, 400, 300, 1.5)
            .expect("1.5x headless render");
        assert_eq!(pixmap_15x.width(), 600);
        assert_eq!(pixmap_15x.height(), 450);

        assert_eq!(app.render_count, 2);
        assert_eq!(app.resizes, vec![(400, 300, 1.0), (400, 300, 1.5)]);
    }

    #[test]
    fn pointer_click_and_scroll_delivery() {
        let mut app = MockWindowApp::new();

        let click = WindowPointerEvent {
            x: 120.5,
            y: 44.0,
            kind: WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            },
        };
        assert!(app.on_pointer_event(click));

        let scroll = WindowPointerEvent {
            x: 120.5,
            y: 44.0,
            kind: WindowPointerKind::Scroll {
                delta_x: 0.0,
                delta_y: -30.0,
            },
        };
        assert!(app.on_pointer_event(scroll));

        app.redraw_on_input = false;
        let release = WindowPointerEvent {
            x: 120.5,
            y: 44.0,
            kind: WindowPointerKind::Release {
                button: WindowPointerButton::from_linux_button(BTN_LEFT),
            },
        };
        assert!(!app.on_pointer_event(release));

        assert_eq!(app.pointer_events, vec![click, scroll, release]);
    }

    #[test]
    fn key_event_delivery() {
        let mut app = MockWindowApp::new();

        let press = WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 36,
            keysym: 0xff0d,
            utf8: Some("\r".to_string()),
            modifiers: WindowModifiers {
                ctrl: true,
                alt: false,
                shift: false,
                logo: false,
                caps_lock: false,
            },
        };
        assert!(app.on_key_event(press.clone()));

        let release = WindowKeyEvent {
            state: WindowKeyState::Released,
            raw_code: 36,
            keysym: 0xff0d,
            utf8: None,
            modifiers: WindowModifiers::default(),
        };
        assert!(app.on_key_event(release.clone()));

        assert_eq!(app.key_events, vec![press, release]);
    }

    #[test]
    fn window_app_tick_default_and_custom_animation() {
        let mut default_app = MockWindowApp::new();
        assert!(!default_app.tick(16.0));

        struct AnimatedApp {
            ticker: crate::motion::AnimationTicker,
        }

        impl WindowApp for AnimatedApp {
            fn title(&self) -> &str {
                "Animated"
            }

            fn initial_size(&self) -> (u32, u32) {
                (320, 240)
            }

            fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
                Pixmap::new(ctx.physical_width, ctx.physical_height)
                    .ok_or_else(|| ThemeError::Render("pixmap alloc failed".to_string()))
            }

            fn on_pointer_event(&mut self, _event: WindowPointerEvent) -> bool {
                false
            }

            fn on_key_event(&mut self, _event: WindowKeyEvent) -> bool {
                false
            }

            fn on_resize(&mut self, _width: u32, _height: u32, _scale_factor: f32) {}

            fn tick(&mut self, dt_ms: f32) -> bool {
                self.ticker.tick(dt_ms)
            }
        }

        let mut anim = AnimatedApp {
            ticker: crate::motion::AnimationTicker::new(),
        };
        anim.ticker.insert_tween(
            "fade",
            crate::motion::Tween::new(0.0, 1.0, 100.0, crate::motion::Curve::Linear),
        );

        assert!(anim.tick(50.0));
        assert!((anim.ticker.tween_value("fade").unwrap() - 0.5).abs() < 1e-4);
        assert!(anim.tick(50.0));
        assert!((anim.ticker.tween_value("fade").unwrap() - 1.0).abs() < 1e-4);
        assert!(!anim.tick(16.0));
    }
}
