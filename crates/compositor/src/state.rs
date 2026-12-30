//! Core Smithay compositor state for `krystal`.

use std::{collections::HashMap, os::unix::io::OwnedFd};

use krystal_protocol::WindowInfo;
use smithay::{
    backend::{allocator::dmabuf::Dmabuf, renderer::utils::on_commit_buffer_handler},
    delegate_alpha_modifier, delegate_compositor, delegate_content_type, delegate_cursor_shape,
    delegate_data_device, delegate_dmabuf, delegate_foreign_toplevel_list,
    delegate_fractional_scale, delegate_idle_inhibit, delegate_input_method_manager,
    delegate_keyboard_shortcuts_inhibit, delegate_layer_shell, delegate_output,
    delegate_pointer_constraints, delegate_pointer_gestures, delegate_presentation,
    delegate_primary_selection, delegate_relative_pointer, delegate_seat, delegate_session_lock,
    delegate_shm, delegate_single_pixel_buffer, delegate_text_input_manager, delegate_viewporter,
    delegate_xdg_activation, delegate_xdg_decoration, delegate_xdg_shell, delegate_xdg_system_bell,
    delegate_xdg_toplevel_icon,
    desktop::{
        LayerSurface as DesktopLayerSurface, PopupKind, PopupManager, Space, Window,
        layer_map_for_output,
    },
    input::{
        Seat, SeatHandler, SeatState,
        keyboard::KeyboardHandle,
        pointer::{CursorImageStatus, PointerHandle},
    },
    output::{Mode as OutputMode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        wayland_protocols::xdg::{
            decoration::zv1::server::zxdg_toplevel_decoration_v1 as xdg_decoration,
            shell::server::xdg_toplevel::{self, XdgToplevel},
        },
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            backend::{ClientData, ClientId, DisconnectReason, GlobalId},
            protocol::{
                wl_buffer::WlBuffer, wl_output::WlOutput, wl_seat::WlSeat, wl_shm,
                wl_surface::WlSurface,
            },
        },
    },
    utils::{Logical, Point, Rectangle, Serial, Transform as SmithayTransform},
    wayland::{
        alpha_modifier::AlphaModifierState,
        buffer::BufferHandler,
        compositor::{
            CompositorClientState, CompositorHandler, CompositorState as SmithayCompositorState,
            SurfaceAttributes, TraversalAction, with_states, with_surface_tree_downward,
        },
        content_type::ContentTypeState,
        cursor_shape::CursorShapeManagerState,
        dmabuf::{
            DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState,
            ImportNotifier,
        },
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
        fractional_scale::{self, FractionalScaleHandler, FractionalScaleManagerState},
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        input_method::{
            InputMethodHandler, InputMethodManagerState, PopupSurface as ImePopupSurface,
        },
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor,
        },
        output::{OutputHandler, OutputManagerState},
        pointer_constraints::{
            PointerConstraintsHandler, PointerConstraintsState, with_pointer_constraint,
        },
        pointer_gestures::PointerGesturesState,
        presentation::PresentationState,
        relative_pointer::RelativePointerManagerState,
        seat::WaylandFocus,
        selection::{
            SelectionHandler,
            data_device::{
                ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
            },
            primary_selection::{PrimarySelectionHandler, PrimarySelectionState},
        },
        session_lock::{
            LockSurface as ExtLockSurface, SessionLockHandler, SessionLockManagerState,
            SessionLocker,
        },
        shell::{
            wlr_layer::{
                Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData, WlrLayerShellHandler,
                WlrLayerShellState,
            },
            xdg::{
                PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
                XdgToplevelSurfaceData,
                decoration::{XdgDecorationHandler, XdgDecorationState},
            },
        },
        shm::{ShmHandler, ShmState},
        single_pixel_buffer::SinglePixelBufferState,
        tablet_manager::TabletSeatHandler,
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_system_bell::{XdgSystemBellHandler, XdgSystemBellState},
        xdg_toplevel_icon::{XdgToplevelIconHandler, XdgToplevelIconManager},
    },
};
use theme_engine::ThemeManifest;
use tracing::{debug, info, warn};

use crate::{
    events::DesktopEvent,
    rules::WindowRuleEngine,
    session_lock::SessionLockManager,
    ssd::{DecorationMode, DecorationPolicy, DecorationState},
    virtual_desktops::DesktopSwitchAnimation,
    window_anim::{AnimGeometry, ScratchpadState, WindowAnimKind, WindowAnimator},
    wobbly::WobblyManager,
};

pub use crate::protocols::{
    ActivationHandoff, ActivationTokenEntry, IdleInhibitReason, IdleInhibitTracker, ImeInputState,
    PointerConstraintMode, PointerConstraintState, XdgActivationTracker,
};

/// Default workspace index (1-based, matching `krystal-protocol` contracts).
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

/// Managed layer-shell surface entry tracked by [`CompositorState`].
#[derive(Debug, Clone)]
pub struct ManagedLayerSurface {
    pub surface: WlrLayerSurface,
    pub namespace: String,
    pub layer: Layer,
}

/// Tracks `ext-foreign-toplevel-list-v1` handles for managed windows so taskbar
/// clients (`tasks`) stay synchronized with window lifecycle events.
#[derive(Debug, Default)]
pub struct ForeignToplevelTracker {
    handles: HashMap<u64, ForeignToplevelHandle>,
}

impl ForeignToplevelTracker {
    /// Associates a `ForeignToplevelHandle` with `window_id`.
    pub fn track(&mut self, window_id: u64, handle: ForeignToplevelHandle) {
        self.handles.insert(window_id, handle);
    }

    /// Broadcasts updated `title` and `app_id` metadata to bound `ext_foreign_toplevel_list_v1` clients.
    pub fn update(&self, window_id: u64, title: &str, app_id: &str) {
        if let Some(handle) = self.handles.get(&window_id) {
            handle.send_title(title);
            handle.send_app_id(app_id);
            handle.send_done();
        }
    }

    /// Closes and removes the tracked foreign-toplevel handle for `window_id`.
    pub fn untrack(&mut self, window_id: u64) {
        if let Some(handle) = self.handles.remove(&window_id) {
            handle.send_closed();
        }
    }

    /// Returns the number of tracked foreign-toplevel handles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.handles.len()
    }

    /// Returns `true` when no foreign-toplevel handles are tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.handles.is_empty()
    }

    /// Returns the handle for `window_id` if present.
    #[must_use]
    pub fn get(&self, window_id: u64) -> Option<&ForeignToplevelHandle> {
        self.handles.get(&window_id)
    }
}

/// Per-frame user data attached to `zwlr_screencopy_frame_v1` resources.
#[derive(Debug, Clone)]
pub struct ScreencopyFrameData {
    pub output: Option<Output>,
    pub region: Rectangle<i32, Logical>,
    pub overlay_cursor: bool,
}

/// Queued `zwlr_screencopy_v1` capture request awaiting renderer fulfillment (e.g. for `grim`).
#[derive(Debug, Clone)]
pub struct ScreencopyRequest {
    pub frame: ZwlrScreencopyFrameV1,
    pub output: Option<Output>,
    pub region: Rectangle<i32, Logical>,
    pub overlay_cursor: bool,
    pub buffer: WlBuffer,
    pub with_damage: bool,
}

/// Binds a Wayland [`ListeningSocket`], honoring `WAYLAND_DISPLAY` when set and
/// falling back to `ListeningSocket::bind_auto("wayland", 1..33)` otherwise.
pub fn bind_wayland_socket()
-> anyhow::Result<(smithay::reexports::wayland_server::ListeningSocket, String)> {
    use anyhow::Context;
    use smithay::reexports::wayland_server::ListeningSocket;

    let explicit_child = std::env::var("KRYSTAL_CHILD_WAYLAND_DISPLAY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("WAYLAND_DISPLAY")
                .ok()
                .filter(|s| !s.trim().is_empty())
        });
    if let Some(explicit) = explicit_child {
        match ListeningSocket::bind(explicit.trim()) {
            Ok(listener) => {
                let name = listener
                    .socket_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(explicit.trim())
                    .to_owned();
                return Ok((listener, name));
            }
            Err(err) => {
                warn!(
                    wayland_display = %explicit,
                    ?err,
                    "failed to bind WAYLAND_DISPLAY socket, falling back to bind_auto"
                );
            }
        }
    }

    let listener =
        ListeningSocket::bind_auto("wayland", 1..33).context("bind Wayland listening socket")?;
    let name = listener
        .socket_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wayland-0")
        .to_owned();
    Ok((listener, name))
}

/// Core Smithay compositor state managing Wayland globals, input, outputs, and windows.
pub struct CompositorState {
    pub display_handle: DisplayHandle,
    pub compositor_state: SmithayCompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: XdgDecorationState,
    pub decoration_policy: DecorationPolicy,
    pub fractional_scale_manager_state: FractionalScaleManagerState,
    pub viewporter_state: ViewporterState,
    pub layer_shell_state: WlrLayerShellState,
    pub layer_surfaces: Vec<ManagedLayerSurface>,
    pub foreign_toplevel_list_state: ForeignToplevelListState,
    pub foreign_toplevel_tracker: ForeignToplevelTracker,
    pub screencopy_global: GlobalId,
    pub pending_screencopy_requests: Vec<ScreencopyRequest>,
    pub shm_state: ShmState,
    pub dmabuf_state: DmabufState,
    pub dmabuf_global: Option<DmabufGlobal>,
    pub seat_state: SeatState<Self>,
    pub seat: Seat<Self>,
    pub keyboard: Option<KeyboardHandle<Self>>,
    pub pointer: Option<PointerHandle<Self>>,
    pub data_device_state: DataDeviceState,
    pub primary_selection_state: PrimarySelectionState,
    pub output_manager_state: OutputManagerState,
    pub idle_inhibit_manager_state: IdleInhibitManagerState,
    pub idle_inhibit_tracker: IdleInhibitTracker,
    pub pointer_constraints_state: PointerConstraintsState,
    pub pointer_constraint_state: PointerConstraintState,
    pub relative_pointer_manager_state: RelativePointerManagerState,
    pub xdg_activation_state: XdgActivationState,
    pub xdg_activation_tracker: XdgActivationTracker,
    pub text_input_manager_state: TextInputManagerState,
    pub input_method_manager_state: InputMethodManagerState,
    pub ime_input_state: ImeInputState,
    pub cursor_shape_manager_state: CursorShapeManagerState,
    pub pointer_gestures_state: PointerGesturesState,
    pub single_pixel_buffer_state: SinglePixelBufferState,
    pub alpha_modifier_state: AlphaModifierState,
    pub content_type_state: ContentTypeState,
    pub keyboard_shortcuts_inhibit_state: KeyboardShortcutsInhibitState,
    pub xdg_system_bell_state: XdgSystemBellState,
    pub xdg_toplevel_icon_manager: XdgToplevelIconManager,
    pub presentation_state: PresentationState,
    pub session_lock_manager_state: SessionLockManagerState,
    pub session_lock_manager: SessionLockManager,
    pub rule_engine: WindowRuleEngine,
    pub space: Space<Window>,
    pub popups: PopupManager,
    pub outputs: Vec<Output>,
    pub windows: Vec<ManagedWindow>,
    pub next_window_id: u64,
    pub active_workspace: u32,
    pub desktop_switch_animation: DesktopSwitchAnimation,
    pub scratchpad: ScratchpadState,
    pub window_animator: WindowAnimator,
    pub wobbly_manager: WobblyManager,
    pub focused_window_id: Option<u64>,
    pub running: bool,
    pub theme: ThemeManifest,
    pub theme_revision: u64,
    pub pending_events: Vec<DesktopEvent>,
}

impl CompositorState {
    /// Creates a new [`CompositorState`] and registers core Wayland globals on `dh`.
    pub fn new(dh: &DisplayHandle) -> Self {
        let compositor_state = SmithayCompositorState::new::<Self>(dh);
        let xdg_shell_state = XdgShellState::new::<Self>(dh);
        let xdg_decoration_state = XdgDecorationState::new::<Self>(dh);
        let fractional_scale_manager_state = FractionalScaleManagerState::new::<Self>(dh);
        let viewporter_state = ViewporterState::new::<Self>(dh);
        let layer_shell_state = WlrLayerShellState::new::<Self>(dh);
        let foreign_toplevel_list_state = ForeignToplevelListState::new::<Self>(dh);
        let screencopy_global = dh.create_global::<Self, ZwlrScreencopyManagerV1, ()>(3, ());
        let shm_state = ShmState::new::<Self>(dh, Vec::new());
        let dmabuf_state = DmabufState::new();
        let data_device_state = DataDeviceState::new::<Self>(dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(dh);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(dh);
        let idle_inhibit_manager_state = IdleInhibitManagerState::new::<Self>(dh);
        let pointer_constraints_state = PointerConstraintsState::new::<Self>(dh);
        let relative_pointer_manager_state = RelativePointerManagerState::new::<Self>(dh);
        let xdg_activation_state = XdgActivationState::new::<Self>(dh);
        let text_input_manager_state = TextInputManagerState::new::<Self>(dh);
        let input_method_manager_state = InputMethodManagerState::new::<Self, _>(dh, |_| true);
        let cursor_shape_manager_state = CursorShapeManagerState::new::<Self>(dh);
        let pointer_gestures_state = PointerGesturesState::new::<Self>(dh);
        let single_pixel_buffer_state = SinglePixelBufferState::new::<Self>(dh);
        let alpha_modifier_state = AlphaModifierState::new::<Self>(dh);
        let content_type_state = ContentTypeState::new::<Self>(dh);
        let keyboard_shortcuts_inhibit_state = KeyboardShortcutsInhibitState::new::<Self>(dh);
        let xdg_system_bell_state = XdgSystemBellState::new::<Self>(dh);
        let xdg_toplevel_icon_manager = XdgToplevelIconManager::new::<Self>(dh);
        // Linux CLOCK_MONOTONIC = 1.
        let presentation_state = PresentationState::new::<Self>(dh, 1);
        let session_lock_manager_state = SessionLockManagerState::new::<Self, _>(dh, |_| true);

        let mut seat_state = SeatState::new();
        let mut seat = seat_state.new_wl_seat(dh, "krystal-seat");
        let keyboard = seat
            .add_keyboard(Default::default(), 200, 25)
            .map_err(|err| warn!(?err, "failed to initialize seat keyboard"))
            .ok();
        let pointer = Some(seat.add_pointer());

        Self {
            display_handle: dh.clone(),
            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            decoration_policy: DecorationPolicy::PreferServerSide,
            fractional_scale_manager_state,
            viewporter_state,
            layer_shell_state,
            layer_surfaces: Vec::new(),
            foreign_toplevel_list_state,
            foreign_toplevel_tracker: ForeignToplevelTracker::default(),
            screencopy_global,
            pending_screencopy_requests: Vec::new(),
            shm_state,
            dmabuf_state,
            dmabuf_global: None,
            seat_state,
            seat,
            keyboard,
            pointer,
            data_device_state,
            primary_selection_state,
            output_manager_state,
            idle_inhibit_manager_state,
            idle_inhibit_tracker: IdleInhibitTracker::new(),
            pointer_constraints_state,
            pointer_constraint_state: PointerConstraintState::new(),
            relative_pointer_manager_state,
            xdg_activation_state,
            xdg_activation_tracker: XdgActivationTracker::default(),
            text_input_manager_state,
            input_method_manager_state,
            ime_input_state: ImeInputState::new(),
            cursor_shape_manager_state,
            pointer_gestures_state,
            single_pixel_buffer_state,
            alpha_modifier_state,
            content_type_state,
            keyboard_shortcuts_inhibit_state,
            xdg_system_bell_state,
            xdg_toplevel_icon_manager,
            presentation_state,
            session_lock_manager_state,
            session_lock_manager: SessionLockManager::new(),
            rule_engine: load_default_rule_engine(),
            space: Space::default(),
            popups: PopupManager::default(),
            outputs: Vec::new(),
            windows: Vec::new(),
            next_window_id: 1,
            active_workspace: DEFAULT_WORKSPACE,
            desktop_switch_animation: DesktopSwitchAnimation::default(),
            scratchpad: ScratchpadState::new(),
            window_animator: WindowAnimator::new(),
            wobbly_manager: WobblyManager::new(),
            focused_window_id: None,
            running: true,
            theme: ThemeManifest::plastik_2026(),
            theme_revision: 1,
            pending_events: Vec::new(),
        }
    }

    /// Negotiates an `xdg-decoration-unstable-v1` mode using `self.decoration_policy`
    /// from [`crate::ssd::DecorationState`].
    #[must_use]
    pub fn negotiate_decoration_mode(
        &self,
        requested: Option<xdg_decoration::Mode>,
    ) -> xdg_decoration::Mode {
        let mut ssd_state = DecorationState::new(self.decoration_policy);
        let negotiated = ssd_state.negotiate(requested.and_then(to_ssd_mode));
        from_ssd_mode(negotiated)
    }

    /// Drains all queued `zwlr_screencopy_v1` requests for renderer fulfillment.
    pub fn take_screencopy_requests(&mut self) -> Vec<ScreencopyRequest> {
        std::mem::take(&mut self.pending_screencopy_requests)
    }

    /// Consumes pending `zwlr_screencopy_v1` requests and signals `frame.ready(...)`
    /// with the current monotonic timestamp.
    pub fn fulfill_screencopy_requests(&mut self, elapsed_ms: u32) -> usize {
        let requests = self.take_screencopy_requests();
        let count = requests.len();
        let secs = u64::from(elapsed_ms / 1000);
        let tv_sec_hi = (secs >> 32) as u32;
        let tv_sec_lo = secs as u32;
        let tv_nsec = (elapsed_ms % 1000) * 1_000_000;
        for req in requests {
            req.frame.flags(zwlr_screencopy_frame_v1::Flags::empty());
            if req.with_damage {
                req.frame.damage(
                    req.region.loc.x.max(0) as u32,
                    req.region.loc.y.max(0) as u32,
                    req.region.size.w.max(0) as u32,
                    req.region.size.h.max(0) as u32,
                );
            }
            req.frame.ready(tv_sec_hi, tv_sec_lo, tv_nsec);
        }
        count
    }

    /// Queues a [`DesktopEvent`] for broadcast on `events.sock`.
    pub fn push_event(&mut self, event: DesktopEvent) {
        self.pending_events.push(event);
    }

    /// Drains all queued [`DesktopEvent`]s for broadcast on `events.sock`.
    pub fn take_events(&mut self) -> Vec<DesktopEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Updates the active theme manifest, increments `theme_revision`, and emits [`DesktopEvent::ThemeReloaded`].
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.theme_revision = self.theme_revision.saturating_add(1);
        let theme_id = manifest.id.clone();
        let theme_name = manifest.name.clone();
        self.theme = manifest;
        self.push_event(DesktopEvent::ThemeReloaded {
            theme_id,
            theme_name,
            revision: self.theme_revision,
        });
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
        let name = name.into();
        let output = Output::new(
            name.clone(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "krystal".to_string(),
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
        self.push_event(DesktopEvent::MonitorHotplug {
            name,
            action: "added".to_string(),
            width: mode.size.w,
            height: mode.size.h,
            scale_factor,
        });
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
        if removed {
            self.push_event(DesktopEvent::MonitorHotplug {
                name: name.to_string(),
                action: "removed".to_string(),
                width: 0,
                height: 0,
                scale_factor: 1.0,
            });
        }
        removed
    }

    /// Configures an existing output (or creates one if absent) with mode, scale, transform, and logical position.
    pub fn configure_output(
        &mut self,
        name: &str,
        mode: OutputMode,
        scale_factor: f64,
        transform: SmithayTransform,
        location: Point<i32, Logical>,
    ) -> Output {
        let clamped_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        if let Some(existing) = self.outputs.iter().find(|o| o.name() == name).cloned() {
            existing.change_current_state(
                Some(mode),
                Some(transform),
                Some(Scale::Fractional(clamped_scale)),
                Some(location),
            );
            existing.set_preferred(mode);
            self.space.map_output(&existing, location);
            self.push_event(DesktopEvent::MonitorHotplug {
                name: name.to_string(),
                action: "changed".to_string(),
                width: mode.size.w,
                height: mode.size.h,
                scale_factor: clamped_scale,
            });
            existing
        } else {
            let output = self.add_output(name, mode, clamped_scale, location);
            output.change_current_state(None, Some(transform), None, None);
            output
        }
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
        let resolved_rule = self.rule_engine.evaluate(
            (!app_id.is_empty()).then_some(app_id.as_str()),
            (!title.is_empty()).then_some(title.as_str()),
        );

        let workspace = resolved_rule.desktop.unwrap_or(self.active_workspace);
        let (out_w, out_h) = self
            .outputs
            .first()
            .and_then(|o| o.current_mode().map(|m| (m.size.w, m.size.h)))
            .unwrap_or((1920, 1080));
        let scale = self.primary_scale_factor().max(0.5);
        let logical_w = (f64::from(out_w) / scale).round().max(640.0) as i32;
        let logical_h = (f64::from(out_h) / scale).round().max(480.0) as i32;
        let panel_h = self.theme.metrics.panel_height.round().max(40.0) as i32;
        let tb_h = self.theme.metrics.titlebar_height.round().max(30.0) as i32;
        let max_client_w = (logical_w - 48).max(480);
        let max_client_h = (logical_h - panel_h - tb_h - 32).max(320);

        let default_w = max_client_w.min(1020);
        let default_h = max_client_h.min(680);
        let size: (i32, i32) = resolved_rule
            .size
            .map(|(w, h)| {
                (
                    (w.max(1) as i32).min(max_client_w),
                    (h.max(1) as i32).min(max_client_h),
                )
            })
            .unwrap_or((default_w, default_h));

        let location = if resolved_rule.center {
            Point::from((
                ((logical_w - size.0) / 2).max(12),
                ((logical_h - panel_h - size.1) / 2).max(tb_h + 8),
            ))
        } else {
            let raw = self.next_window_origin();
            let max_x = (logical_w - size.0 - 16).max(12);
            let max_y = (logical_h - panel_h - size.1 - 12).max(tb_h + 8);
            Point::from((raw.x.clamp(12, max_x), raw.y.clamp(tb_h + 8, max_y)))
        };
        let geometry = Rectangle::new(location, size.into());

        if let Some(toplevel) = window.toplevel() {
            toplevel.with_pending_state(|state| {
                state.states.set(xdg_toplevel::State::Activated);
                state.size = Some(size.into());
            });
            toplevel.send_configure();
        }

        if workspace == self.active_workspace {
            self.space.map_element(window.clone(), location, true);
        }
        if let Some(out) = self.outputs.first()
            && let Some(wl) = window.wl_surface()
        {
            out.enter(&wl);
        }

        let target_geom = AnimGeometry::new(
            geometry.loc.x as f32,
            geometry.loc.y as f32,
            geometry.size.w as f32,
            geometry.size.h as f32,
        );
        self.window_animator
            .start(id, WindowAnimKind::Open, target_geom, target_geom);

        self.windows.push(ManagedWindow {
            id,
            window: Some(window),
            app_id: app_id.clone(),
            title: title.clone(),
            workspace,
            floating: resolved_rule.floating,
            geometry,
        });

        let handle = self
            .foreign_toplevel_list_state
            .new_toplevel::<Self>(title.clone(), app_id.clone());
        self.foreign_toplevel_tracker.track(id, handle);

        self.push_event(DesktopEvent::WindowOpened {
            window_id: id,
            app_id,
            title,
            workspace,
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
        let app_id = app_id.into();
        let title = title.into();

        self.windows.push(ManagedWindow {
            id,
            window: None,
            app_id: app_id.clone(),
            title: title.clone(),
            workspace: self.active_workspace,
            floating: false,
            geometry,
        });

        let handle = self
            .foreign_toplevel_list_state
            .new_toplevel::<Self>(title.clone(), app_id.clone());
        self.foreign_toplevel_tracker.track(id, handle);

        self.push_event(DesktopEvent::WindowOpened {
            window_id: id,
            app_id,
            title,
            workspace: self.active_workspace,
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
            self.sync_space_for_active_workspace();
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
        let focused_app_id = self.windows[idx].app_id.clone();
        let focused_title = self.windows[idx].title.clone();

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

        self.push_event(DesktopEvent::WindowFocused {
            window_id,
            app_id: focused_app_id,
            title: focused_title,
            workspace: target_workspace,
        });

        true
    }

    /// Closes and unregisters the window with `window_id`. Returns `true` if found.
    pub fn close_window(&mut self, window_id: u64) -> bool {
        let Some(idx) = self.windows.iter().position(|w| w.id == window_id) else {
            return false;
        };

        let removed = self.windows.remove(idx);
        self.foreign_toplevel_tracker.untrack(window_id);
        self.push_event(DesktopEvent::WindowClosed {
            window_id,
            app_id: removed.app_id.clone(),
            title: removed.title.clone(),
            workspace: removed.workspace,
        });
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
        self.scratchpad.set_active_desktop(workspace);
        self.sync_space_for_active_workspace();
        self.push_event(DesktopEvent::DesktopSwitched {
            previous,
            current: workspace,
            animation: self.desktop_switch_animation.as_str().to_string(),
        });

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
        self.sync_space_for_active_workspace();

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
                let mut metadata_changed = false;
                if !app_id.is_empty() && app_id != managed.app_id {
                    managed.app_id = app_id;
                    metadata_changed = true;
                }
                if !title.is_empty() && title != managed.title {
                    managed.title = title;
                    metadata_changed = true;
                }
                if metadata_changed {
                    self.foreign_toplevel_tracker.update(
                        managed.id,
                        &managed.title,
                        &managed.app_id,
                    );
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

    /// Sends frame callbacks to all mapped Wayland windows and layer surfaces.
    pub fn send_frames(&self, time_ms: u32) {
        for managed in &self.windows {
            if let Some(win) = &managed.window
                && let Some(surface) = win.wl_surface()
            {
                send_frames_surface_tree(&surface, time_ms);
            }
        }
        for layer in &self.layer_surfaces {
            send_frames_surface_tree(layer.surface.wl_surface(), time_ms);
        }
    }

    fn sync_space_for_active_workspace(&mut self) {
        let active_ws = self.active_workspace;
        for managed in &self.windows {
            if let Some(win) = &managed.window {
                if managed.workspace == active_ws {
                    if self.space.element_location(win).is_none() {
                        self.space
                            .map_element(win.clone(), managed.geometry.loc, false);
                    }
                } else {
                    self.space.unmap_elem(win);
                }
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

fn load_default_rule_engine() -> WindowRuleEngine {
    for path in WindowRuleEngine::default_user_config_paths() {
        if path.is_file() {
            match WindowRuleEngine::from_file(&path) {
                Ok(engine) => return engine,
                Err(err) => {
                    warn!(path = %path.display(), %err, "failed to load window rules, using defaults");
                }
            }
        }
    }
    WindowRuleEngine::defaults()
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
        self.popups.commit(surface);
        if let Some(window) = self
            .windows
            .iter()
            .filter_map(|m| m.window.as_ref())
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .cloned()
        {
            window.on_commit();
            let bbox = window.geometry();
            if bbox.size.w > 0
                && bbox.size.h > 0
                && let Some(managed) = self.windows.iter_mut().find(|m| {
                    m.window.as_ref().and_then(|w| w.wl_surface()).as_deref() == Some(surface)
                })
            {
                managed.geometry.size = bbox.size;
            }
        }
        for output in &self.outputs {
            let mut map = layer_map_for_output(output);
            let layer = map.layers().find(|l| l.wl_surface() == surface).cloned();
            if let Some(layer) = layer {
                let initial_configure_sent = with_states(surface, |states| {
                    states
                        .data_map
                        .get::<LayerSurfaceData>()
                        .map(|data| data.lock().unwrap().initial_configure_sent)
                        .unwrap_or(true)
                });
                map.arrange();
                if !initial_configure_sent {
                    layer.layer_surface().send_configure();
                }
            }
        }
        self.refresh_window_metadata();
    }
}

impl XdgShellHandler for CompositorState {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let window = Window::new_wayland_window(surface);
        let id = self.register_window(window);
        info!(
            window_id = id,
            workspace = self.active_workspace,
            "registered new xdg toplevel"
        );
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
        if let Err(err) = self.popups.track_popup(PopupKind::Xdg(surface.clone())) {
            warn!(?err, "failed to track xdg popup");
        }
        if let Err(err) = surface.send_configure() {
            warn!(?err, "failed to configure xdg popup");
        }
    }

    fn grab(&mut self, _surface: PopupSurface, _seat: WlSeat, _serial: Serial) {}

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });
        surface.send_repositioned(token);
        if let Err(err) = surface.send_configure() {
            warn!(?err, "failed to reconfigure repositioned xdg popup");
        }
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

fn to_ssd_mode(mode: xdg_decoration::Mode) -> Option<DecorationMode> {
    match mode {
        xdg_decoration::Mode::ClientSide => Some(DecorationMode::ClientSide),
        xdg_decoration::Mode::ServerSide => Some(DecorationMode::ServerSide),
        _ => None,
    }
}

fn from_ssd_mode(mode: DecorationMode) -> xdg_decoration::Mode {
    match mode {
        DecorationMode::ClientSide => xdg_decoration::Mode::ClientSide,
        DecorationMode::ServerSide => xdg_decoration::Mode::ServerSide,
    }
}

impl XdgDecorationHandler for CompositorState {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        let mode = self.negotiate_decoration_mode(None);
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(mode);
        });
        toplevel.send_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, mode: xdg_decoration::Mode) {
        let negotiated = self.negotiate_decoration_mode(Some(mode));
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(negotiated);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        let negotiated = self.negotiate_decoration_mode(None);
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(negotiated);
        });
        toplevel.send_configure();
    }
}

impl FractionalScaleHandler for CompositorState {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        let scale = self.primary_scale_factor();
        with_states(&surface, |states| {
            fractional_scale::with_fractional_scale(states, |fractional_scale| {
                fractional_scale.set_preferred_scale(scale);
            });
        });
    }
}

impl WlrLayerShellHandler for CompositorState {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        let target_output = output
            .as_ref()
            .and_then(Output::from_resource)
            .or_else(|| self.outputs.first().cloned());

        if let Some(out) = target_output {
            out.enter(surface.wl_surface());
            let mut map = layer_map_for_output(&out);
            let desktop_layer = DesktopLayerSurface::new(surface.clone(), namespace.clone());
            if let Err(err) = map.map_layer(&desktop_layer) {
                warn!(?err, %namespace, "failed to map wlr layer surface");
            }
        } else {
            warn!(%namespace, "new layer surface created with no active outputs");
        }

        self.layer_surfaces.push(ManagedLayerSurface {
            surface,
            namespace: namespace.clone(),
            layer,
        });
        info!(%namespace, ?layer, "registered wlr layer surface");
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        for output in &self.outputs {
            let mut map = layer_map_for_output(output);
            let layer = map
                .layers()
                .find(|l| l.layer_surface() == &surface)
                .cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
            }
        }
        self.layer_surfaces.retain(|l| l.surface != surface);
        debug!("wlr layer surface destroyed");
    }
}

impl ForeignToplevelListHandler for CompositorState {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_list_state
    }
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, ()> for CompositorState {
    fn bind(
        _state: &mut Self,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrScreencopyManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZwlrScreencopyManagerV1,
        request: zwlr_screencopy_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let (frame, overlay_cursor, wl_output, requested_region) = match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput {
                frame,
                overlay_cursor,
                output,
            } => (frame, overlay_cursor != 0, output, None),
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion {
                frame,
                overlay_cursor,
                output,
                x,
                y,
                width,
                height,
            } => (
                frame,
                overlay_cursor != 0,
                output,
                Some(Rectangle::new((x, y).into(), (width, height).into())),
            ),
            zwlr_screencopy_manager_v1::Request::Destroy => return,
            _ => return,
        };

        let output = Output::from_resource(&wl_output).or_else(|| state.outputs.first().cloned());
        let mode = output.as_ref().and_then(Output::current_mode);
        let region = requested_region.unwrap_or_else(|| {
            mode.map(|m| Rectangle::from_size((m.size.w, m.size.h).into()))
                .unwrap_or_default()
        });

        let frame_resource = data_init.init(
            frame,
            ScreencopyFrameData {
                output: output.clone(),
                region,
                overlay_cursor,
            },
        );

        let Some(mode) = mode else {
            frame_resource.failed();
            return;
        };

        let scale = output
            .as_ref()
            .map(|o| o.current_scale().fractional_scale())
            .unwrap_or(1.0);
        let (buf_w, buf_h) = if requested_region.is_some() {
            (
                ((f64::from(region.size.w.max(1)) * scale).round() as u32).max(1),
                ((f64::from(region.size.h.max(1)) * scale).round() as u32).max(1),
            )
        } else {
            (mode.size.w.max(1) as u32, mode.size.h.max(1) as u32)
        };

        frame_resource.buffer(wl_shm::Format::Argb8888, buf_w, buf_h, buf_w * 4);
        if frame_resource.version() >= 3 {
            frame_resource.buffer_done();
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ScreencopyFrameData> for CompositorState {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZwlrScreencopyFrameV1,
        request: zwlr_screencopy_frame_v1::Request,
        data: &ScreencopyFrameData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => {
                state.pending_screencopy_requests.push(ScreencopyRequest {
                    frame: resource.clone(),
                    output: data.output.clone(),
                    region: data.region,
                    overlay_cursor: data.overlay_cursor,
                    buffer,
                    with_damage: false,
                });
            }
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => {
                state.pending_screencopy_requests.push(ScreencopyRequest {
                    frame: resource.clone(),
                    output: data.output.clone(),
                    region: data.region,
                    overlay_cursor: data.overlay_cursor,
                    buffer,
                    with_damage: true,
                });
            }
            zwlr_screencopy_frame_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

delegate_compositor!(CompositorState);
delegate_xdg_shell!(CompositorState);
delegate_xdg_decoration!(CompositorState);
delegate_fractional_scale!(CompositorState);
delegate_viewporter!(CompositorState);
delegate_layer_shell!(CompositorState);
delegate_foreign_toplevel_list!(CompositorState);
delegate_shm!(CompositorState);
delegate_dmabuf!(CompositorState);
delegate_seat!(CompositorState);
delegate_data_device!(CompositorState);
delegate_primary_selection!(CompositorState);
delegate_output!(CompositorState);
delegate_idle_inhibit!(CompositorState);
delegate_pointer_constraints!(CompositorState);
delegate_relative_pointer!(CompositorState);
delegate_xdg_activation!(CompositorState);
delegate_text_input_manager!(CompositorState);
delegate_input_method_manager!(CompositorState);
delegate_cursor_shape!(CompositorState);
delegate_pointer_gestures!(CompositorState);
delegate_single_pixel_buffer!(CompositorState);
delegate_alpha_modifier!(CompositorState);
delegate_content_type!(CompositorState);
delegate_keyboard_shortcuts_inhibit!(CompositorState);
delegate_xdg_system_bell!(CompositorState);
delegate_xdg_toplevel_icon!(CompositorState);
delegate_presentation!(CompositorState);
delegate_session_lock!(CompositorState);

impl PrimarySelectionHandler for CompositorState {
    fn primary_selection_state(&self) -> &PrimarySelectionState {
        &self.primary_selection_state
    }
}

impl IdleInhibitHandler for CompositorState {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle_inhibit_tracker
            .inhibit_surface(format!("{:?}", surface.id()));
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.idle_inhibit_tracker
            .uninhibit_surface(&format!("{:?}", surface.id()));
    }
}

impl PointerConstraintsHandler for CompositorState {
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &PointerHandle<Self>) {
        let surface_id = format!("{:?}", surface.id());
        let region = self
            .space
            .elements()
            .find(|w| w.wl_surface().as_deref() == Some(surface))
            .map(|w| w.geometry())
            .unwrap_or_else(|| Rectangle::new((0, 0).into(), (1920, 1080).into()));
        let anchor = pointer.current_location();

        with_pointer_constraint(surface, pointer, |constraint| {
            if let Some(constraint) = constraint {
                match *constraint {
                    smithay::wayland::pointer_constraints::PointerConstraint::Locked(_) => {
                        self.pointer_constraint_state.lock_pointer(
                            surface_id.clone(),
                            region,
                            anchor,
                        );
                    }
                    smithay::wayland::pointer_constraints::PointerConstraint::Confined(_) => {
                        self.pointer_constraint_state
                            .confine_pointer(surface_id.clone(), region);
                    }
                }
                constraint.activate();
            }
        });
    }

    fn cursor_position_hint(
        &mut self,
        surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        location: Point<f64, Logical>,
    ) {
        self.pointer_constraint_state
            .set_cursor_hint(&format!("{:?}", surface.id()), location);
    }
}

impl XdgActivationHandler for CompositorState {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.xdg_activation_state
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        let now = std::time::Instant::now();
        let surface_id = format!("{:?}", surface.id());
        self.xdg_activation_tracker.register_token(
            token.as_str(),
            token_data.app_id.clone(),
            None,
            now,
        );
        if let Some(_handoff) =
            self.xdg_activation_tracker
                .activate(token.as_str(), surface_id, now)
            && let Some(win_id) = self
                .windows
                .iter()
                .find(|w| {
                    w.window
                        .as_ref()
                        .and_then(|win| win.wl_surface())
                        .as_deref()
                        == Some(&surface)
                })
                .map(|w| w.id)
        {
            self.focus_window(win_id);
        }
    }
}

impl InputMethodHandler for CompositorState {
    fn new_popup(&mut self, _surface: ImePopupSurface) {
        self.ime_input_state.popup_opened();
    }

    fn dismiss_popup(&mut self, _surface: ImePopupSurface) {
        self.ime_input_state.popup_dismissed();
    }

    fn popup_repositioned(&mut self, _surface: ImePopupSurface) {}

    fn parent_geometry(&self, _parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.ime_input_state.cursor_rect
    }
}

impl TabletSeatHandler for CompositorState {}

impl KeyboardShortcutsInhibitHandler for CompositorState {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.keyboard_shortcuts_inhibit_state
    }

    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl XdgSystemBellHandler for CompositorState {
    fn ring(&mut self, surface: Option<WlSurface>) {
        debug!(?surface, "xdg_system_bell ring");
    }
}

impl XdgToplevelIconHandler for CompositorState {
    fn set_icon(&mut self, toplevel: XdgToplevel, wl_surface: WlSurface) {
        debug!(?toplevel, ?wl_surface, "xdg_toplevel_icon updated");
    }
}

impl SessionLockHandler for CompositorState {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_manager_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        if let Err(err) = self.session_lock_manager.begin_lock(None) {
            warn!(?err, "session lock requested while already locking/locked");
        }
        confirmation.lock();
    }

    fn unlock(&mut self) {
        self.session_lock_manager.force_unlock();
    }

    fn new_surface(&mut self, _surface: ExtLockSurface, _output: WlOutput) {
        if self.session_lock_manager.state() == crate::session_lock::LockState::Locking
            && let Err(err) = self.session_lock_manager.commit_lock_surface()
        {
            warn!(?err, "failed to commit session lock surface");
        }
    }
}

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
            "org.krystal.Files",
            "Konqueror Files",
            Rectangle::new((10, 20).into(), (800, 600).into()),
        );
        let w2 = state.register_headless_window(
            "org.krystal.Amarok",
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

    #[test]
    fn compositor_state_registers_protocol_globals_cleanly() {
        let mut display: Display<CompositorState> = Display::new().expect("create wayland display");
        let dh = display.handle();
        let mut state = CompositorState::new(&dh);
        state.add_output(
            "DP-1",
            OutputMode {
                size: (2560, 1440).into(),
                refresh: 144_000,
            },
            1.25,
            (0, 0).into(),
        );

        display
            .dispatch_clients(&mut state)
            .expect("dispatch empty client set");
        display.flush_clients().expect("flush clients");

        assert_eq!(state.primary_scale_factor(), 1.25);
        assert_eq!(state.decoration_policy, DecorationPolicy::PreferServerSide);
        assert!(state.layer_surfaces.is_empty());
        assert!(state.foreign_toplevel_tracker.is_empty());
        assert!(state.take_screencopy_requests().is_empty());
        assert!(!state.idle_inhibit_tracker.is_inhibited());
        assert!(state.pointer_constraint_state.is_empty());
        assert_eq!(state.xdg_activation_tracker.active_token_count(), 0);
        assert!(!state.ime_input_state.enabled);
    }

    #[test]
    fn decoration_negotiation_uses_ssd_policy() {
        let (_display, mut state) = create_test_state();

        // Default policy is PreferServerSide: None and ServerSide -> ServerSide;
        // explicit ClientSide is honored.
        assert_eq!(
            state.negotiate_decoration_mode(None),
            xdg_decoration::Mode::ServerSide
        );
        assert_eq!(
            state.negotiate_decoration_mode(Some(xdg_decoration::Mode::ServerSide)),
            xdg_decoration::Mode::ServerSide
        );
        assert_eq!(
            state.negotiate_decoration_mode(Some(xdg_decoration::Mode::ClientSide)),
            xdg_decoration::Mode::ClientSide
        );

        // ForceServerSide overrides even explicit ClientSide requests.
        state.decoration_policy = DecorationPolicy::ForceServerSide;
        assert_eq!(
            state.negotiate_decoration_mode(Some(xdg_decoration::Mode::ClientSide)),
            xdg_decoration::Mode::ServerSide
        );
    }

    #[test]
    fn foreign_toplevel_and_layer_map_tracking() {
        let (_display, mut state) = create_test_state();

        // Layer map for the primary output starts empty and tracks output zone.
        let output = state.outputs[0].clone();
        {
            let map = layer_map_for_output(&output);
            assert_eq!(map.layers().count(), 0);
        }

        // Foreign toplevel tracker follows window registration and closing.
        let w1 = state.register_headless_window(
            "org.krystal.Shell",
            "Kicker",
            Rectangle::new((0, 0).into(), (800, 600).into()),
        );
        assert_eq!(state.foreign_toplevel_tracker.len(), 1);
        assert!(state.foreign_toplevel_tracker.get(w1).is_some());

        assert!(state.close_window(w1));
        assert!(state.foreign_toplevel_tracker.is_empty());
    }
}
