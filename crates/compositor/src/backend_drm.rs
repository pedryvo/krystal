//! DRM/KMS + `libinput` + `libseat` bare-metal Wayland backend for `kde35-rs`.
//!
//! Hardware session initialization (`libseat`, `udev`, DRM/KMS, and `libinput`)
//! is gated behind the `drm-kms` Cargo feature so that development builds and
//! CI environments without `libseat-dev` can still compile, test layout/input
//! logic, and run with `--backend winit` or `--backend headless`.

use std::path::PathBuf;

use anyhow::{Result, anyhow, bail};
use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    desktop::WindowSurfaceType,
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    output::{Mode as OutputMode, Output},
    utils::{Logical, Physical, Point, Rectangle, SERIAL_COUNTER, Size},
};

use crate::state::CompositorState;

/// Configuration for a bare-metal DRM/KMS + `libseat` compositor session.
#[derive(Debug, Clone, PartialEq)]
pub struct DrmSessionConfig {
    /// Seat name passed to `libseat` (typically `"seat0"` or `$XDG_SEAT`).
    pub seat_name: String,
    /// Optional explicit DRM render/card node path (e.g. `/dev/dri/card0`).
    /// When `None`, `udev` auto-discovers the primary KMS GPU.
    pub drm_device_override: Option<PathBuf>,
    /// Fallback refresh rate in millihertz when a connector reports `0`.
    pub default_refresh_mhz: i32,
    /// Initial multi-monitor layout configuration.
    pub outputs: Vec<OutputConfig>,
}

impl Default for DrmSessionConfig {
    fn default() -> Self {
        Self {
            seat_name: std::env::var("XDG_SEAT").unwrap_or_else(|_| "seat0".to_string()),
            drm_device_override: None,
            default_refresh_mhz: 60_000,
            outputs: Vec::new(),
        }
    }
}

/// Strategy for positioning an output in logical compositor space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputPlacement {
    /// Place immediately to the right of the previous output, aligned at `y = 0`.
    #[default]
    AutoHorizontal,
    /// Place immediately below the previous output, aligned at `x = 0`.
    AutoVertical,
    /// Place at an explicit logical coordinate.
    Explicit(Point<i32, Logical>),
}

/// Declarative specification for a physical DRM connector / output.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputConfig {
    /// Connector name (e.g., `"DP-1"`, `"HDMI-A-1"`, `"eDP-1"`).
    pub name: String,
    /// Native physical mode dimensions in device pixels.
    pub physical_size: Size<i32, Physical>,
    /// Refresh rate in millihertz (e.g., `60_000` for 60 Hz).
    pub refresh_mhz: i32,
    /// Per-output fractional scale factor (e.g., `2.0` for 4K HiDPI, `1.0` for 1080p).
    pub scale_factor: f64,
    /// Logical placement strategy.
    pub placement: OutputPlacement,
}

impl OutputConfig {
    /// Creates an auto-horizontally-placed output configuration.
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        physical_size: Size<i32, Physical>,
        refresh_mhz: i32,
        scale_factor: f64,
    ) -> Self {
        Self {
            name: name.into(),
            physical_size,
            refresh_mhz,
            scale_factor,
            placement: OutputPlacement::AutoHorizontal,
        }
    }
}

/// Resolved output geometry in both physical and logical coordinate spaces.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedOutput {
    /// Connector name.
    pub name: String,
    /// Physical pixel dimensions.
    pub physical_size: Size<i32, Physical>,
    /// Logical dimensions (`physical_size / scale_factor`, rounded).
    pub logical_size: Size<i32, Logical>,
    /// Top-left origin in global logical space.
    pub logical_position: Point<i32, Logical>,
    /// Refresh rate in millihertz.
    pub refresh_mhz: i32,
    /// Fractional scale factor.
    pub scale_factor: f64,
}

impl PlacedOutput {
    /// Returns the logical bounding rectangle of this output.
    #[must_use]
    pub fn logical_geometry(&self) -> Rectangle<i32, Logical> {
        Rectangle::new(self.logical_position, self.logical_size)
    }

    /// Returns the Smithay [`OutputMode`] for this output.
    #[must_use]
    pub fn mode(&self) -> OutputMode {
        OutputMode {
            size: self.physical_size,
            refresh: self.refresh_mhz,
        }
    }
}

/// Multi-monitor layout manager computing logical/physical placement and per-output scaling.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutputLayout {
    outputs: Vec<PlacedOutput>,
}

impl OutputLayout {
    /// Builds a validated [`OutputLayout`] from a slice of [`OutputConfig`]s.
    ///
    /// # Errors
    /// Returns an error if any output has non-positive dimensions or an invalid
    /// (non-finite or non-positive) scale factor.
    pub fn from_configs(configs: &[OutputConfig]) -> Result<Self> {
        let mut outputs = Vec::with_capacity(configs.len());
        let mut next_x: i32 = 0;
        let mut next_y: i32 = 0;

        for cfg in configs {
            if cfg.physical_size.w <= 0 || cfg.physical_size.h <= 0 {
                bail!(
                    "output '{}' has invalid physical size {}x{}",
                    cfg.name,
                    cfg.physical_size.w,
                    cfg.physical_size.h
                );
            }
            if !cfg.scale_factor.is_finite() || cfg.scale_factor <= 0.0 {
                bail!(
                    "output '{}' has invalid scale factor {}",
                    cfg.name,
                    cfg.scale_factor
                );
            }

            let logical_size = logical_size_for(cfg.physical_size, cfg.scale_factor);
            let logical_position = match cfg.placement {
                OutputPlacement::AutoHorizontal => Point::from((next_x, 0)),
                OutputPlacement::AutoVertical => Point::from((0, next_y)),
                OutputPlacement::Explicit(pt) => pt,
            };

            next_x = logical_position.x + logical_size.w;
            next_y = logical_position.y + logical_size.h;

            outputs.push(PlacedOutput {
                name: cfg.name.clone(),
                physical_size: cfg.physical_size,
                logical_size,
                logical_position,
                refresh_mhz: cfg.refresh_mhz,
                scale_factor: cfg.scale_factor,
            });
        }

        Ok(Self { outputs })
    }

    /// Returns the placed outputs in layout order.
    #[must_use]
    pub fn outputs(&self) -> &[PlacedOutput] {
        &self.outputs
    }

    /// Returns the combined bounding box covering all outputs in logical space.
    #[must_use]
    pub fn total_logical_bounds(&self) -> Rectangle<i32, Logical> {
        let Some(first) = self.outputs.first() else {
            return Rectangle::default();
        };

        let mut min_x = first.logical_position.x;
        let mut min_y = first.logical_position.y;
        let mut max_x = first.logical_position.x + first.logical_size.w;
        let mut max_y = first.logical_position.y + first.logical_size.h;

        for out in &self.outputs[1..] {
            min_x = min_x.min(out.logical_position.x);
            min_y = min_y.min(out.logical_position.y);
            max_x = max_x.max(out.logical_position.x + out.logical_size.w);
            max_y = max_y.max(out.logical_position.y + out.logical_size.h);
        }

        Rectangle::new(
            Point::from((min_x, min_y)),
            Size::from((max_x - min_x, max_y - min_y)),
        )
    }

    /// Finds the output containing `point` in global logical coordinates.
    #[must_use]
    pub fn output_at(&self, point: Point<i32, Logical>) -> Option<&PlacedOutput> {
        self.outputs
            .iter()
            .find(|out| out.logical_geometry().contains(point))
    }

    /// Clamps a floating-point logical pointer coordinate to the layout's bounds.
    #[must_use]
    pub fn clamp_pointer(&self, pos: Point<f64, Logical>) -> Point<f64, Logical> {
        let bounds = self.total_logical_bounds();
        if bounds.size.w <= 0 || bounds.size.h <= 0 {
            return pos;
        }
        let min_x = f64::from(bounds.loc.x);
        let min_y = f64::from(bounds.loc.y);
        let max_x = f64::from(bounds.loc.x + bounds.size.w - 1);
        let max_y = f64::from(bounds.loc.y + bounds.size.h - 1);
        Point::from((pos.x.clamp(min_x, max_x), pos.y.clamp(min_y, max_y)))
    }

    /// Registers every output in this layout into [`CompositorState`].
    pub fn apply_to_state(&self, state: &mut CompositorState) -> Vec<Output> {
        self.outputs
            .iter()
            .map(|placed| {
                state.add_output(
                    &placed.name,
                    placed.mode(),
                    placed.scale_factor,
                    placed.logical_position,
                )
            })
            .collect()
    }
}

/// Computes the rounded logical size from a physical pixel size and scale factor.
#[must_use]
pub fn logical_size_for(
    physical: Size<i32, Physical>,
    scale_factor: f64,
) -> Size<i32, Logical> {
    let w = (f64::from(physical.w) / scale_factor).round().max(1.0) as i32;
    let h = (f64::from(physical.h) / scale_factor).round().max(1.0) as i32;
    Size::from((w, h))
}

/// Translates `libinput` pointer, keyboard, and axis events into [`CompositorState`]
/// seat updates clamped against the active [`OutputLayout`].
#[derive(Debug, Clone)]
pub struct LibinputEventBridge {
    layout: OutputLayout,
    pointer_location: Point<f64, Logical>,
}

impl LibinputEventBridge {
    /// Creates a new bridge with the given [`OutputLayout`], centering the initial
    /// pointer inside the first output (or `(0.0, 0.0)` if empty).
    #[must_use]
    pub fn new(layout: OutputLayout) -> Self {
        let initial = layout
            .outputs()
            .first()
            .map(|out| {
                Point::from((
                    f64::from(out.logical_position.x) + f64::from(out.logical_size.w) / 2.0,
                    f64::from(out.logical_position.y) + f64::from(out.logical_size.h) / 2.0,
                ))
            })
            .unwrap_or_else(|| Point::from((0.0, 0.0)));

        Self {
            layout,
            pointer_location: initial,
        }
    }

    /// Returns the current global logical pointer position.
    #[must_use]
    pub fn pointer_location(&self) -> Point<f64, Logical> {
        self.pointer_location
    }

    /// Updates the active [`OutputLayout`] (e.g. on hotplug) and re-clamps the pointer.
    pub fn set_layout(&mut self, layout: OutputLayout) {
        self.layout = layout;
        self.pointer_location = self.layout.clamp_pointer(self.pointer_location);
    }

    /// Applies a relative pointer delta (`dx`, `dy`) in logical units, returning the new position.
    pub fn apply_relative_motion(&mut self, dx: f64, dy: f64) -> Point<f64, Logical> {
        let next = Point::from((self.pointer_location.x + dx, self.pointer_location.y + dy));
        self.pointer_location = self.layout.clamp_pointer(next);
        self.pointer_location
    }

    /// Forwards a relative pointer motion event to [`CompositorState`].
    pub fn handle_relative_motion(
        &mut self,
        state: &mut CompositorState,
        dx: f64,
        dy: f64,
        time_msec: u32,
    ) {
        let pos = self.apply_relative_motion(dx, dy);
        self.dispatch_pointer_motion(state, pos, time_msec);
    }

    /// Forwards an absolute pointer motion event (e.g. touchscreen/tablet) to [`CompositorState`].
    pub fn handle_absolute_motion(
        &mut self,
        state: &mut CompositorState,
        pos: Point<f64, Logical>,
        time_msec: u32,
    ) {
        let clamped = self.layout.clamp_pointer(pos);
        self.pointer_location = clamped;
        self.dispatch_pointer_motion(state, clamped, time_msec);
    }

    /// Forwards a pointer button press/release event to [`CompositorState`].
    pub fn handle_pointer_button(
        &self,
        state: &mut CompositorState,
        button: u32,
        button_state: ButtonState,
        time_msec: u32,
    ) {
        let serial = SERIAL_COUNTER.next_serial();
        if button_state == ButtonState::Pressed
            && let Some((win, _)) = state.space.element_under(self.pointer_location)
        {
            let win_clone = win.clone();
            if let Some(id) = state
                .windows
                .iter()
                .find(|m| m.window.as_ref() == Some(&win_clone))
                .map(|m| m.id)
            {
                state.focus_window(id);
            }
        }

        if let Some(pointer) = state.pointer.clone() {
            pointer.button(
                state,
                &ButtonEvent {
                    serial,
                    time: time_msec,
                    button,
                    state: button_state,
                },
            );
            pointer.frame(state);
        }
    }

    /// Forwards a pointer scroll axis event to [`CompositorState`].
    pub fn handle_pointer_axis(
        &self,
        state: &mut CompositorState,
        source: AxisSource,
        horizontal: Option<f64>,
        vertical: Option<f64>,
        time_msec: u32,
    ) {
        if let Some(pointer) = state.pointer.clone() {
            let mut frame = AxisFrame::new(time_msec).source(source);
            if let Some(h) = horizontal {
                frame = frame.value(Axis::Horizontal, h);
            }
            if let Some(v) = vertical {
                frame = frame.value(Axis::Vertical, v);
            }
            pointer.axis(state, frame);
            pointer.frame(state);
        }
    }

    /// Forwards a keyboard key event to [`CompositorState`].
    pub fn handle_keyboard_key(
        &self,
        state: &mut CompositorState,
        key_code: smithay::input::keyboard::Keycode,
        key_state: KeyState,
        time_msec: u32,
    ) {
        if let Some(keyboard) = state.keyboard.clone() {
            let serial = SERIAL_COUNTER.next_serial();
            keyboard.input::<(), _>(
                state,
                key_code,
                key_state,
                serial,
                time_msec,
                |_, _, _| FilterResult::Forward,
            );
        }
    }

    fn dispatch_pointer_motion(
        &self,
        state: &mut CompositorState,
        pos: Point<f64, Logical>,
        time_msec: u32,
    ) {
        let surface_under = state
            .space
            .element_under(pos)
            .and_then(|(window, loc)| {
                window
                    .surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, s_loc)| (s, (s_loc + loc).to_f64()))
            });

        if let Some(pointer) = state.pointer.clone() {
            let serial = SERIAL_COUNTER.next_serial();
            pointer.motion(
                state,
                surface_under,
                &MotionEvent {
                    location: pos,
                    serial,
                    time: time_msec,
                },
            );
            pointer.frame(state);
        }
    }

    /// Dispatches a raw Smithay `libinput` [`InputEvent`] when compiled with `drm-kms`.
    #[cfg(feature = "drm-kms")]
    pub fn handle_libinput_event(
        &mut self,
        state: &mut CompositorState,
        event: smithay::backend::input::InputEvent<smithay::backend::libinput::LibinputInputBackend>,
    ) {
        use smithay::backend::input::{
            AbsolutePositionEvent, Event as InputEventTrait, InputEvent, KeyboardKeyEvent,
            PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
        };

        match event {
            InputEvent::Keyboard { event } => {
                self.handle_keyboard_key(
                    state,
                    event.key_code(),
                    event.state(),
                    InputEventTrait::time_msec(&event),
                );
            }
            InputEvent::PointerMotion { event } => {
                let delta = event.delta();
                self.handle_relative_motion(
                    state,
                    delta.x,
                    delta.y,
                    InputEventTrait::time_msec(&event),
                );
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let bounds = self.layout.total_logical_bounds();
                let pos = event.position_transformed(bounds.size);
                self.handle_absolute_motion(
                    state,
                    Point::from((
                        f64::from(bounds.loc.x) + pos.x,
                        f64::from(bounds.loc.y) + pos.y,
                    )),
                    InputEventTrait::time_msec(&event),
                );
            }
            InputEvent::PointerButton { event } => {
                self.handle_pointer_button(
                    state,
                    event.button_code(),
                    event.state(),
                    InputEventTrait::time_msec(&event),
                );
            }
            InputEvent::PointerAxis { event } => {
                self.handle_pointer_axis(
                    state,
                    event.source(),
                    event.amount(Axis::Horizontal),
                    event.amount(Axis::Vertical),
                    InputEventTrait::time_msec(&event),
                );
            }
            _ => {}
        }
    }
}

/// Runs the compositor on the bare-metal DRM/KMS + `libseat` + `libinput` backend.
pub fn run_drm(ipc_socket_path: Option<PathBuf>) -> Result<()> {
    run_drm_with_config(DrmSessionConfig::default(), ipc_socket_path)
}

/// Runs the DRM/KMS backend with an explicit [`DrmSessionConfig`].
#[cfg(feature = "drm-kms")]
pub fn run_drm_with_config(
    config: DrmSessionConfig,
    ipc_socket_path: Option<PathBuf>,
) -> Result<()> {
    use std::sync::Arc;

    use anyhow::Context;
    use smithay::{
        backend::{
            libinput::{LibinputInputBackend, LibinputSessionInterface},
            session::{Session, libseat::LibSeatSession},
            udev::UdevBackend,
        },
        reexports::{
            input::Libinput,
            wayland_server::{Display, ListeningSocket},
        },
    };
    use tracing::info;

    let (mut session, _notifier) =
        LibSeatSession::new().map_err(|err| anyhow!("open libseat session: {err:?}"))?;

    let seat_name = session.seat();
    info!(seat = %seat_name, configured_seat = %config.seat_name, "opened libseat session");

    let _udev = UdevBackend::new(&seat_name)
        .map_err(|err| anyhow!("initialize udev backend for seat '{seat_name}': {err:?}"))?;

    let mut libinput_context =
        Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput_context
        .udev_assign_seat(&seat_name)
        .map_err(|()| anyhow!("assign libinput seat '{seat_name}'"))?;
    let _libinput_backend = LibinputInputBackend::new(libinput_context);

    let mut display: Display<CompositorState> =
        Display::new().context("create Wayland display")?;
    let dh = display.handle();
    let mut state = CompositorState::new(&dh);

    let layout = OutputLayout::from_configs(&config.outputs)?;
    layout.apply_to_state(&mut state);
    let _input_bridge = LibinputEventBridge::new(layout);

    let listener = ListeningSocket::bind_auto("wayland", 1..33)
        .context("bind Wayland listening socket")?;
    let socket_name = listener
        .socket_name()
        .and_then(|s| s.to_str())
        .unwrap_or("wayland-0")
        .to_owned();
    info!(wayland_display = %socket_name, "DRM Wayland compositor socket bound");

    let ipc_path = ipc_socket_path.unwrap_or_else(crate::ipc::IpcServer::default_socket_path);
    let ipc_server = crate::ipc::IpcServer::bind(ipc_path)?;

    while state.running {
        while let Some(stream) = listener.accept()? {
            let _ = display
                .handle()
                .insert_client(stream, Arc::new(crate::state::ClientState::default()));
        }
        ipc_server.poll(&mut state);
        display.dispatch_clients(&mut state)?;
        state.send_frames(0);
        state.space.refresh();
        display.flush_clients()?;
        std::thread::sleep(std::time::Duration::from_millis(16));
    }

    Ok(())
}

/// Returns a clear diagnostic when `compositor` is compiled without the `drm-kms` feature.
#[cfg(not(feature = "drm-kms"))]
pub fn run_drm_with_config(
    config: DrmSessionConfig,
    _ipc_socket_path: Option<PathBuf>,
) -> Result<()> {
    Err(anyhow!(
        "DRM/KMS backend requested for seat '{}', but `compositor` was built without the \
         `drm-kms` feature (requires `libseat`, `libinput`, `libudev`, and `libdrm`). \
         Rebuild with `cargo build -p compositor --features drm-kms`, or use `--backend winit` / `--backend headless`.",
        config.seat_name
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_layout_dual_4k_and_1080p_fractional_scales() {
        let configs = vec![
            OutputConfig::new("DP-1", Size::from((3840, 2160)), 60_000, 2.0),
            OutputConfig::new("HDMI-A-1", Size::from((1920, 1080)), 60_000, 1.0),
        ];

        let layout = OutputLayout::from_configs(&configs).expect("valid dual-monitor layout");
        assert_eq!(layout.outputs().len(), 2);

        let dp1 = &layout.outputs()[0];
        assert_eq!(dp1.name, "DP-1");
        assert_eq!(dp1.physical_size, Size::from((3840, 2160)));
        assert_eq!(dp1.logical_size, Size::from((1920, 1080)));
        assert_eq!(dp1.logical_position, Point::from((0, 0)));
        assert!((dp1.scale_factor - 2.0).abs() < f64::EPSILON);

        let hdmi1 = &layout.outputs()[1];
        assert_eq!(hdmi1.name, "HDMI-A-1");
        assert_eq!(hdmi1.physical_size, Size::from((1920, 1080)));
        assert_eq!(hdmi1.logical_size, Size::from((1920, 1080)));
        assert_eq!(hdmi1.logical_position, Point::from((1920, 0)));
        assert!((hdmi1.scale_factor - 1.0).abs() < f64::EPSILON);

        let bounds = layout.total_logical_bounds();
        assert_eq!(bounds.loc, Point::from((0, 0)));
        assert_eq!(bounds.size, Size::from((3840, 1080)));

        assert_eq!(
            layout.output_at(Point::from((960, 540))).map(|o| o.name.as_str()),
            Some("DP-1")
        );
        assert_eq!(
            layout.output_at(Point::from((2400, 540))).map(|o| o.name.as_str()),
            Some("HDMI-A-1")
        );
        assert!(layout.output_at(Point::from((4000, 540))).is_none());
    }

    #[test]
    fn output_layout_rejects_invalid_scale_or_size() {
        let bad_scale = vec![OutputConfig::new("DP-1", Size::from((1920, 1080)), 60_000, 0.0)];
        assert!(OutputLayout::from_configs(&bad_scale).is_err());

        let bad_size = vec![OutputConfig::new("DP-1", Size::from((0, 1080)), 60_000, 1.0)];
        assert!(OutputLayout::from_configs(&bad_size).is_err());
    }

    #[test]
    fn libinput_bridge_clamps_pointer_across_monitors() {
        let layout = OutputLayout::from_configs(&[
            OutputConfig::new("DP-1", Size::from((3840, 2160)), 60_000, 2.0),
            OutputConfig::new("HDMI-A-1", Size::from((1920, 1080)), 60_000, 1.0),
        ])
        .expect("valid layout");

        let mut bridge = LibinputEventBridge::new(layout);
        // Starts centered on DP-1 (1920x1080 logical -> 960, 540)
        assert_eq!(bridge.pointer_location(), Point::from((960.0, 540.0)));

        // Move right onto HDMI-A-1
        let pos = bridge.apply_relative_motion(1500.0, 0.0);
        assert_eq!(pos, Point::from((2460.0, 540.0)));

        // Overshooting right/bottom clamps to layout bounds (3839, 1079)
        let clamped = bridge.apply_relative_motion(5000.0, 5000.0);
        assert_eq!(clamped, Point::from((3839.0, 1079.0)));
    }

    #[test]
    fn validate_packaging_desktop_entry_and_portals() {
        let desktop = include_str!("../../../packaging/kde35-rs.desktop");
        assert!(desktop.contains("[Desktop Entry]"));
        assert!(desktop.contains("Exec=kde35-compositor --backend drm"));
        assert!(desktop.contains("Type=Application"));
        assert!(desktop.contains("Name="));
        assert!(desktop.contains("DesktopNames=kde35-rs"));

        let portals = include_str!("../../../packaging/portals.conf");
        assert!(portals.contains("[preferred]"));
        assert!(portals.contains("default=wlr"));
    }

    #[cfg(not(feature = "drm-kms"))]
    #[test]
    fn run_drm_without_feature_returns_diagnostic() {
        let err = run_drm(None).expect_err("drm-kms feature is disabled");
        let msg = err.to_string();
        assert!(msg.contains("drm-kms"));
        assert!(msg.contains("libseat"));
    }
}
