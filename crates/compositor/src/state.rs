//! Core Smithay compositor state for `kde35-rs`.

use std::os::unix::io::OwnedFd;

use kde35_protocol::WindowInfo;
use smithay::{
    backend::{
        allocator::dmabuf::Dmabuf,
        renderer::utils::on_commit_buffer_handler,
    },
    delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_output, delegate_seat,
    delegate_shm, delegate_xdg_shell,
    desktop::{Space, Window},
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::KeyboardHandle,
        pointer::{CursorImageStatus, PointerHandle},
    },
    output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::{
            Client, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::{wl_buffer::WlBuffer, wl_seat::WlSeat, wl_surface::WlSurface},
        },
    },
    utils::{Logical, Point, Rectangle, Serial},
    wayland::{
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler,
            CompositorState as SmithayCompositorState, SurfaceAttributes, TraversalAction,
            with_surface_tree_downward,
        },
        dmabuf::{
            DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState,
            ImportNotifier,
        },
        output::{OutputHandler, OutputManagerState},
        seat::WaylandFocus,
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
        },
        shell::xdg::{
            PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
            XdgToplevelSurfaceData,
        },
        shm::{ShmHandler, ShmState},
    },
};
use theme_engine::ThemeManifest;
use tracing::{debug, info, warn};

/// Default workspace index (1-based, matching `kde35-protocol` contracts).
pub const DEFAULT_WORKSPACE: u32 = 1;

/// Per-client Wayland state attached to each connected Wayland client.
#[derive(Debug, Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, client_id: ClientId) {
        debug!(?client_id, "wayland client initialized");
    }

    fn disconnected(&self, client_id: ClientId, reason: DisconnectReason) {
        debug!(?client_id, ?reason, "wayland client disconnected");
    }
}

/// Managed window entry tracked by [`CompositorState`].
#[derive(Debug, Clone)]
pub struct ManagedWindow {
    pub id: u64,
    pub window: Option<Window>,
    pub app_id: String,
    pub title: String,
    pub workspace: u32,
    pub floating: bool,
    pub geometry: Rectangle<i32, Logical>,
}

impl ManagedWindow {
    /// Converts this managed window into the protocol [`WindowInfo`] payload.
    #[must_use]
    pub fn to_window_info(&self, focused: bool, scale_factor: f64) -> WindowInfo {
        WindowInfo {
            id: self.id,
            app_id: self.app_id.clone(),
            title: self.title.clone(),
            workspace: self.workspace,
            focused,
            floating: self.floating,
            x: self.geometry.loc.x,
            y: self.geometry.loc.y,
            width: self.geometry.size.w.max(0) as u32,
            height: self.geometry.size.h.max(0) as u32,
            scale_factor,
        }
    }
}

/// Core Smithay compositor state managing Wayland globals, input, outputs, and windows.
pub struct CompositorState {
    pub display_handle: DisplayHandle,
    pub compositor_state: SmithayCompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub keyboard: Option<KeyboardHandle<Self>>,
    pub pointer: Option<PointerHandle<Self>>,
    pub data_device_state: DataDeviceState,
    pub output_manager_state: OutputManagerState,
    pub space: Space<Window>,
    pub outputs: Vec<Output>,
    pub windows: Vec<ManagedWindow>,
    pub next_window_id: u64,
    pub active_workspace: u32,
    pub focused_window_id: Option<u64>,
    pub running: bool,
    pub theme: ThemeManifest,
}

impl CompositorState {
    /// Creates a new [`CompositorState`] and registers core Wayland globals on `dh`.
    pub fn new(dh: &DisplayHandle) -> Self {
        let compositor_state = SmithayCompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let shm_state = ShmState::new::<Self>(dh, Vec::new());
        let dmabuf_state = DmabufState::new();
        let data_device_state = DataDeviceState::new::<Self>(dh);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "kde35-seat");
        let keyboard = seat
            .add_keyboard(Default::default(), 200, 25)
            .map_err(|err| warn!(?err, "failed to initialize seat keyboard"))
            .ok();
        let pointer = Some(seat.add_pointer());

        Self {
            display_handle: dh.clone(),
            compositor_state,
            xdg_shell_state,
            shm_state,
            dmabuf_state,
            dmabuf_global: None,
            seat_state,
            seat,
            keyboard,
            pointer,
            data_device_state,
            output_manager_state,
            space: Space::default(),
            outputs: Vec::new(),
            windows: Vec::new(),
            next_window_id: 1,
            active_workspace: DEFAULT_WORKSPACE,
            focused_window_id: None,
            running: true,
            theme: ThemeManifest::plastik_2026(),
        }
    }

    /// Initializes the `linux-dmabuf` global using the provided render device node and formats.
    pub fn init_dmabuf(
        &mut self,
        main_device: u64,
        formats: impl IntoIterator<Item = smithay::backend::allocator::Format>,
    ) {
        match DmabufFeedbackBuilder::new(main_device, formats).build() {
            Ok(feedback) => {
                let global = self
                    .dmabuf_state
                    .create_global_with_default_feedback::<Self>(&self.display_handle, &feedback);
                self.dmabuf_global = Some(global);
                info!("initialized linux-dmabuf global");
            }
            Err(err) => {
                warn!(?err, "failed to build default dmabuf feedback");
            }
        }
    }

    /// Registers a new output, exposes its `wl_output` global, and maps it into `space`.
    pub fn add_output(
        &mut self,
        name: impl Into<String>,
        mode: OutputMode,
        scale_factor: f64,
        location: Point<i32, Logical>,
    ) -> Output {
        let output = Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "kde35-rs".to_string(),
                model: "VirtualOutput".to_string(),
            },
        );
        output.change_current_state(
            Some(mode),
            None,
            Some(Scale::Fractional(scale_factor)),
            Some(location),
        );
        output.set_preferred(mode);
        output.create_global::<Self>(&self.display_handle);
        self.space.map_output(&output, location);
        self.outputs.push(output.clone());
        output
    }

    /// Unmaps and removes all outputs matching `name`, returning `true` if any were removed.
    pub fn remove_output(&mut self, name: &str) -> bool {
        let mut removed = false;
        self.outputs.retain(|output| {
            if output.name() == name {
                self.space.unmap_output(output);
                removed = true;
                false
            } else {
                true
            }
        });
        removed
    }

    /// Returns the primary output's physical scale factor, defaulting to `1.0`.
    #[must_use]
    pub fn primary_scale_factor(&self) -> f64 {
        self.outputs
            .first()
            .map(|output| output.current_scale().fractional_scale())
            .unwrap_or(1.0)
    }

    /// Registers a real Wayland [`Window`] in the active workspace, maps it into `space`, and focuses it.
    pub fn register_window(&mut self, window: Window) -> u64 {
        let id = self.next_window_id;
        self.next_window_id += 1;

        let (app_id, title) = read_toplevel_metadata(window.toplevel());
        let location = self.next_window_origin();
        let geometry = Rectangle::new(location, (800, 600).into());

        self.space.map_element(window.clone(), location, true);

        self.windows.push(ManagedWindow {
            id,
            window: Some(window),
            app_id,
            title,
            workspace: self.active_workspace,
            floating: false,
            geometry,
        });

        self.focus_window(id);
        id
    }

    /// Registers a synthetic/headless window entry (used by automated tests and headless IPC).
    pub fn register_headless_window(
        &mut self,
        app_id: impl Into<String>,
        title: impl Into<String>,
        geometry: Rectangle<i32, Logical>,
    ) -> u64 {
        let id = self.next_window_id;
        self.next_window_id += 1;

        self.windows.push(ManagedWindow {
            id,
            window: None,
            app_id: app_id.into(),
            title: title.into(),
            workspace: self.active_workspace,
            floating: false,
            geometry,
        });

        self.focus_window(id);
        id
    }

    /// Focuses the window with `window_id`, switching workspace if needed. Returns `true` if found.
    pub fn focus_window(&mut self, window_id: u64) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.id == window_id) else {
            return false;
        };

        let target_workspace = self.windows[idx].workspace;
        if target_workspace != self.active_workspace {
            self.active_workspace = target_workspace;
        }

        // Deactivate previously focused Wayland toplevel if different.
        if let Some(prev_id) = self.focused_window_id
            && prev_id != window_id
            && let Some(prev) = self.windows.iter().find(|w| w.id == prev_id)
            && let Some(win) = &prev.window
            && let Some(toplevel) = win.toplevel()
        {
            toplevel.with_pending_state(|state| {
                state.states.unset(xdg_toplevel::State::Activated);
            });
            toplevel.send_pending_configure();
        }

        self.focused_window_id = Some(window_id);

        if let Some(win) = self.windows[idx].window.clone() {
            self.space.raise_element(&win, true);
            if let Some(toplevel) = win.toplevel() {
                toplevel.with_pending_state(|state| {
                    state.states.set(xdg_toplevel::State::Activated);
                });
                toplevel.send_pending_configure();
            }
            if let Some(keyboard) = self.keyboard.clone() {
                let surface = win.wl_surface().map(|s| s.into_owned());
                keyboard.set_focus(self, surface, Serial::from(0));
            }
        }

        true
    }

    /// Closes and unregisters the window with `window_id`. Returns `true` if found.
    pub fn close_window(&mut self, window_id: u64) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.id == window_id) else {
            return false;
        };

        let removed = self.windows.remove(idx);
        if let Some(win) = &removed.window {
            if let Some(toplevel) = win.toplevel() {
                toplevel.send_close();
            }
            self.space.unmap_elem(win);
        }

        if self.focused_window_id == Some(window_id) {
            self.focused_window_id = self
                .windows
                .iter()
                .rev()
                .find(|w| w.workspace == self.active_workspace)
                .map(|w| w.id);

            if let Some(next_id) = self.focused_window_id {
                self.focus_window(next_id);
            } else if let Some(keyboard) = self.keyboard.clone() {
                keyboard.set_focus(self, None, Serial::from(0));
            }
        }

        true
    }

    /// Switches the active workspace and updates focus to a window on the target workspace if any.
    /// Returns `(previous_workspace, current_workspace)`.
    pub fn switch_workspace(&mut self, workspace: u32) -> (u32, u32) {
        let previous = self.active_workspace;
        if previous == workspace {
            return (previous, workspace);
        }

        self.active_workspace = workspace;

        // Keep focus only if current focused window is on the new workspace; otherwise pick one.
        let keep_focus = self
            .focused_window_id
            .and_then(|id| self.windows.iter().find(|w| w.id == id))
            .is_some_and(|w| w.workspace == workspace);

        if !keep_focus {
            let next_focus = self
                .windows
                .iter()
                .rev()
                .find(|w| w.workspace == workspace)
                .map(|w| w.id);
            if let Some(id) = next_focus {
                self.focus_window(id);
            } else {
                self.focused_window_id = None;
                if let Some(keyboard) = self.keyboard.clone() {
                    keyboard.set_focus(self, None, Serial::from(0));
                }
            }
        }

        (previous, workspace)
    }

    /// Moves a managed window to `workspace` and updates focus if necessary. Returns `true` if found.
    pub fn move_window_to_workspace(&mut self, window_id: u64, workspace: u32) -> bool {
        let Some(win) = self.windows.iter_mut().find(|w| w.id == window_id) else {
            return false;
        };
        win.workspace = workspace;

        if self.focused_window_id == Some(window_id) && workspace != self.active_workspace {
            let next_focus = self
                .windows
                .iter()
                .rev()
                .find(|w| w.workspace == self.active_workspace)
                .map(|w| w.id);
            if let Some(id) = next_focus {
                self.focus_window(id);
            } else {
                self.focused_window_id = None;
            }
        }

        true
    }

    /// Lists managed windows, optionally filtered by `workspace`.
    #[must_use]
    pub fn list_windows(&self, workspace: Option<u32>) -> Vec<WindowInfo> {
        let scale = self.primary_scale_factor();
        self.windows
            .iter()
            .filter(|w| workspace.is_none_or(|ws| w.workspace == ws))
            .map(|w| w.to_window_info(self.focused_window_id == Some(w.id), scale))
            .collect()
    }

    /// Refreshes cached metadata (`app_id`, `title`, `geometry`) from Wayland surfaces.
    pub fn refresh_window_metadata(&mut self) {
        for managed in &mut self.windows {
            if let Some(win) = &managed.window {
                let (app_id, title) = read_toplevel_metadata(win.toplevel());
                if !app_id.is_empty() {
                    managed.app_id = app_id;
                }
                if !title.is_empty() {
                    managed.title = title;
                }
                let bbox = win.geometry();
                if bbox.size.w > 0
                    && bbox.size.h > 0
                    && let Some(loc) = self.space.element_location(win)
                {
                    managed.geometry = Rectangle::new(loc, bbox.size);
                }
            }
        }
    }

    /// Sends frame callbacks to all mapped Wayland windows.
    pub fn send_frames(&self, time_ms: u32) {
        for managed in &self.windows {
            if let Some(win) = &managed.window
                && let Some(surface) = win.wl_surface()
            {
                send_frames_surface_tree(&surface, time_ms);
            }
        }
    }

    fn next_window_origin(&self) -> Point<i32, Logical> {
        let count = self
            .windows
            .iter()
            .filter(|w| w.workspace == self.active_workspace)
            .count() as i32;
        Point::from((32 + (count * 28) % 240, 32 + (count * 28) % 180))
    }
}

fn read_toplevel_metadata(toplevel: Option<&ToplevelSurface>) -> (String, String) {
    let Some(toplevel) = toplevel else {
        return (String::new(), String::new());
    };
    smithay::wayland::compositor::with_states(toplevel.wl_surface(), |states| {
        let attrs = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .map(|data| data.lock().unwrap());
        match attrs {
            Some(guard) => (
                guard.app_id.clone().unwrap_or_default(),
                guard.title.clone().unwrap_or_default(),
            ),
            None => (String::new(), String::new()),
        }
    })
}

/// Traverses a surface tree and triggers pending frame callbacks.
pub fn send_frames_surface_tree(surface: &WlSurface, time: u32) {
    with_surface_tree_downward(
        surface,
        (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_surf, states, &()| {
            for callback in states
                .cached_state
                .get::<SurfaceAttributes>()
                .current()
                .frame_callbacks
                .drain(..)
            {
                callback.done(time);
            }
        },
        |_, _, &()| true,
    );
}

impl BufferHandler for CompositorState {
    fn buffer_destroyed(&mut self, _buffer: &WlBuffer) {}
}

impl CompositorHandler for CompositorState {
    fn compositor_state(&mut self) -> &mut SmithayCompositorState {
        &mut self.compositor_state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client
            .get_data::<ClientState>()
            .expect("client must have ClientState")
            .compositor_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        on_commit_buffer_handler::<Self>(surface);
        if let Some(window) = self
            .windows
            .iter()
            .filter_map(|m| m.window.as_ref())
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
        {
            window.on_commit();
        }
        self.refresh_window_metadata();
    }
}

impl XdgShellHandler for CompositorState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        surface.with_pending_state(|state| {
            state.states.set(xdg_toplevel::State::Activated);
        });
        surface.send_configure();

        let window = Window::new_wayland_window(surface);
        let id = self.register_window(window);
        info!(window_id = id, workspace = self.active_workspace, "registered new xdg toplevel");
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        let id = self
            .windows
            .iter()
            .find(|m| {
                m.window
                    .as_ref()
                    .and_then(|w| w.toplevel())
                    .is_some_and(|t| t == &surface)
            })
            .map(|m| m.id);
        if let Some(id) = id {
            self.close_window(id);
            info!(window_id = id, "xdg toplevel destroyed");
        }
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        if let Err(err) = surface.send_configure() {
            warn!(?err, "failed to configure xdg popup");
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        _surface: PopupSurface,
        _positioner: PositionerState,
        _token: u32,
    ) {
    }
}

impl ShmHandler for CompositorState {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl DmabufHandler for CompositorState {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        _dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let _ = notifier.successful::<Self>();
    }

    fn new_surface_feedback(
        &mut self,
        _surface: &WlSurface,
        _global: &DmabufGlobal,
    ) -> Option<DmabufFeedback> {
        None
    }
}

impl SeatHandler for CompositorState {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }

    fn focus_changed(&mut self, _seat: &Seat<Self>, _focused: Option<&WlSurface>) {}

    fn cursor_image(&mut self, _seat: &Seat<Self>, _image: CursorImageStatus) {}
}

impl SelectionHandler for CompositorState {
    type SelectionUserData = ();
}

impl DataDeviceHandler for CompositorState {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for CompositorState {}

impl ServerDndGrabHandler for CompositorState {
    fn send(&mut self, _mime_type: String, _fd: OwnedFd, _seat: Seat<Self>) {}
}

impl OutputHandler for CompositorState {}

delegate_compositor!(CompositorState);
delegate_xdg_shell!(CompositorState);
delegate_shm!(CompositorState);
delegate_dmabuf!(CompositorState);
delegate_seat!(CompositorState);
delegate_data_device!(CompositorState);
delegate_output!(CompositorState);

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;

    fn create_test_state() -> (Display<CompositorState>, CompositorState) {
        let display: Display<CompositorState> = Display::new().expect("create wayland display");
        let dh = display.handle();
        let mut state = CompositorState::new(&dh);
        state.add_output(
            "TEST-1",
            OutputMode {
                size: (1920, 1080).into(),
                refresh: 60_000,
            },
            1.5,
            (0, 0).into(),
        );
        (display, state)
    }

    #[test]
    fn window_registration_and_metadata() {
        let (_display, mut state) = create_test_state();
        let w1 = state.register_headless_window(
            "org.kde35.Files",
            "Konqueror Files",
            Rectangle::new((10, 20).into(), (800, 600).into()),
        );
        let w2 = state.register_headless_window(
            "org.kde35.Amarok",
            "Amarok",
            Rectangle::new((50, 60).into(), (640, 480).into()),
        );

        let windows = state.list_windows(None);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, w1);
        assert!(!windows[0].focused);
        assert_eq!(windows[0].scale_factor, 1.5);
        assert_eq!(windows[1].id, w2);
        assert!(windows[1].focused);
        assert_eq!(state.focused_window_id, Some(w2));
    }

    #[test]
    fn focus_switching_and_closing() {
        let (_display, mut state) = create_test_state();
        let w1 = state.register_headless_window(
            "app.one",
            "One",
            Rectangle::new((0, 0).into(), (400, 300).into()),
        );
        let w2 = state.register_headless_window(
            "app.two",
            "Two",
            Rectangle::new((100, 100).into(), (400, 300).into()),
        );

        assert_eq!(state.focused_window_id, Some(w2));
        assert!(state.focus_window(w1));
        assert_eq!(state.focused_window_id, Some(w1));
        assert!(!state.focus_window(9999));

        assert!(state.close_window(w1));
        assert_eq!(state.focused_window_id, Some(w2));
        assert_eq!(state.list_windows(None).len(), 1);

        assert!(state.close_window(w2));
        assert_eq!(state.focused_window_id, None);
        assert!(state.list_windows(None).is_empty());
    }

    #[test]
    fn workspace_management_and_focus_isolation() {
        let (_display, mut state) = create_test_state();
        let w1 = state.register_headless_window(
            "app.ws1",
            "Workspace 1",
            Rectangle::new((0, 0).into(), (800, 600).into()),
        );

        let (prev, curr) = state.switch_workspace(2);
        assert_eq!((prev, curr), (1, 2));
        assert_eq!(state.focused_window_id, None);

        let w2 = state.register_headless_window(
            "app.ws2",
            "Workspace 2",
            Rectangle::new((0, 0).into(), (800, 600).into()),
        );
        assert_eq!(state.list_windows(Some(1)).len(), 1);
        assert_eq!(state.list_windows(Some(2)).len(), 1);
        assert_eq!(state.focused_window_id, Some(w2));

        // Focusing a window on workspace 1 switches back to workspace 1.
        assert!(state.focus_window(w1));
        assert_eq!(state.active_workspace, 1);
        assert_eq!(state.focused_window_id, Some(w1));

        // Moving w1 to workspace 3 clears focus on workspace 1.
        assert!(state.move_window_to_workspace(w1, 3));
        assert_eq!(state.list_windows(Some(1)).len(), 0);
        assert_eq!(state.list_windows(Some(3)).len(), 1);
        assert_eq!(state.focused_window_id, None);
    }
}
