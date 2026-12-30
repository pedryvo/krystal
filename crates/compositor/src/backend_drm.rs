//! DRM/KMS + `libinput` + `libseat` bare-metal Wayland backend for `krystal`.
//!
//! Hardware session initialization (`libseat`, `udev`, DRM/KMS, and `libinput`)
//! is gated behind the `drm-kms` Cargo feature so that development builds and
//! CI environments without `libseat-dev` can still compile, test layout/input
//! logic, and run with `--backend winit` or `--backend headless`.

use std::{path::PathBuf, time::Instant};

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

use crate::{
    backend_winit::{LiveCompositorRuntime, LiveKeyOutcome, keysym_to_input_key},
    input_router::{
        ButtonState as RouterButtonState, PointerButton as RouterPointerButton, PointerOutcome,
    },
    state::CompositorState,
    tiling::KeyModifiers,
};

/// Special compositor-level key action returned by [`LibinputEventBridge::handle_keyboard_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrmKeyAction {
    /// Normal key event handled or forwarded to the focused Wayland client.
    None,
    /// User pressed `Ctrl+Alt+F1..F12` (`XF86_Switch_VT_1..12`); switch virtual terminal.
    SwitchVt(i32),
    /// User pressed emergency exit (`Ctrl+Alt+Backspace`); exit session cleanly.
    ExitSession,
}

/// Maps `XF86_Switch_VT_1..=12` keysyms to virtual terminal numbers `1..=12`.
#[must_use]
pub fn keysym_to_vt(sym: smithay::input::keyboard::Keysym) -> Option<i32> {
    use smithay::input::keyboard::Keysym;
    match sym {
        Keysym::XF86_Switch_VT_1 => Some(1),
        Keysym::XF86_Switch_VT_2 => Some(2),
        Keysym::XF86_Switch_VT_3 => Some(3),
        Keysym::XF86_Switch_VT_4 => Some(4),
        Keysym::XF86_Switch_VT_5 => Some(5),
        Keysym::XF86_Switch_VT_6 => Some(6),
        Keysym::XF86_Switch_VT_7 => Some(7),
        Keysym::XF86_Switch_VT_8 => Some(8),
        Keysym::XF86_Switch_VT_9 => Some(9),
        Keysym::XF86_Switch_VT_10 => Some(10),
        Keysym::XF86_Switch_VT_11 => Some(11),
        Keysym::XF86_Switch_VT_12 => Some(12),
        _ => None,
    }
}

/// VESA/DRM DPMS (Display Power Management Signaling) state for a physical connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DpmsState {
    #[default]
    On,
    Standby,
    Suspend,
    Off,
}

impl DpmsState {
    /// Returns the standard DRM `"DPMS"` connector property value (`0..=3`).
    #[must_use]
    pub const fn as_drm_value(self) -> u64 {
        match self {
            Self::On => 0,
            Self::Standby => 1,
            Self::Suspend => 2,
            Self::Off => 3,
        }
    }

    /// Returns `true` when the connector is actively scanning out (`DpmsState::On`).
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::On)
    }
}

/// Hardware-independent scanout, damage, and DPMS state tracked per DRM connector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrmScanoutPlan {
    pub connector_name: String,
    pub width: i32,
    pub height: i32,
    pub refresh_mhz: i32,
    pub dpms: DpmsState,
    pub pending_damage: Vec<Rectangle<i32, Physical>>,
    pub frames_queued: u64,
}

impl DrmScanoutPlan {
    /// Creates a new scanout plan in [`DpmsState::On`] with full initial damage.
    #[must_use]
    pub fn new(
        connector_name: impl Into<String>,
        width: i32,
        height: i32,
        refresh_mhz: i32,
    ) -> Self {
        let initial_damage = if width > 0 && height > 0 {
            vec![Rectangle::from_size(Size::from((width, height)))]
        } else {
            Vec::new()
        };
        Self {
            connector_name: connector_name.into(),
            width,
            height,
            refresh_mhz,
            dpms: DpmsState::On,
            pending_damage: initial_damage,
            frames_queued: 0,
        }
    }

    /// Records a damaged physical rectangle for the next scanout commit.
    pub fn queue_damage(&mut self, rect: Rectangle<i32, Physical>) {
        if rect.size.w > 0 && rect.size.h > 0 {
            self.pending_damage.push(rect);
        }
    }

    /// Drains all queued damage rectangles for submission to the DRM surface.
    pub fn take_damage(&mut self) -> Vec<Rectangle<i32, Physical>> {
        std::mem::take(&mut self.pending_damage)
    }

    /// Increments the queued frame counter when a frame is handed to scanout.
    pub fn mark_frame_queued(&mut self) {
        self.frames_queued = self.frames_queued.saturating_add(1);
    }

    /// Updates the tracked DPMS state, returning `true` if the state changed.
    pub fn set_dpms(&mut self, state: DpmsState) -> bool {
        if self.dpms == state {
            return false;
        }
        self.dpms = state;
        true
    }
}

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
    /// Global default VRR (Variable Refresh Rate / Adaptive Sync) setting for auto-discovered connectors.
    pub vrr_enabled: bool,
    /// Initial multi-monitor layout configuration.
    pub outputs: Vec<OutputConfig>,
}

impl Default for DrmSessionConfig {
    fn default() -> Self {
        Self {
            seat_name: std::env::var("XDG_SEAT").unwrap_or_else(|_| "seat0".to_string()),
            drm_device_override: None,
            default_refresh_mhz: 60_000,
            vrr_enabled: false,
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
    /// Whether Variable Refresh Rate (VRR / Adaptive Sync) is enabled on this output.
    pub vrr_enabled: bool,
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
            vrr_enabled: false,
        }
    }

    /// Sets [`OutputConfig::vrr_enabled`] using builder-style chaining.
    #[must_use]
    pub const fn with_vrr(mut self, enabled: bool) -> Self {
        self.vrr_enabled = enabled;
        self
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
    /// Whether Variable Refresh Rate (VRR / Adaptive Sync) is enabled.
    pub vrr_enabled: bool,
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
    configs: Vec<OutputConfig>,
    outputs: Vec<PlacedOutput>,
}

fn validate_output_config(cfg: &OutputConfig) -> Result<()> {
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
    Ok(())
}

fn compute_placed_outputs(configs: &[OutputConfig]) -> Result<Vec<PlacedOutput>> {
    let mut outputs = Vec::with_capacity(configs.len());
    let mut next_x: i32 = 0;
    let mut next_y: i32 = 0;

    for cfg in configs {
        validate_output_config(cfg)?;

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
            vrr_enabled: cfg.vrr_enabled,
        });
    }

    Ok(outputs)
}

impl OutputLayout {
    /// Builds a validated [`OutputLayout`] from a slice of [`OutputConfig`]s.
    ///
    /// # Errors
    /// Returns an error if any output has non-positive dimensions or an invalid
    /// (non-finite or non-positive) scale factor.
    pub fn from_configs(configs: &[OutputConfig]) -> Result<Self> {
        let outputs = compute_placed_outputs(configs)?;
        Ok(Self {
            configs: configs.to_vec(),
            outputs,
        })
    }

    /// Adds a new output or updates an existing output with the same name, then re-computes
    /// the layout positions for all outputs.
    ///
    /// # Errors
    /// Returns an error if `config` has non-positive dimensions or an invalid scale factor.
    pub fn add_or_update_output(&mut self, config: OutputConfig) -> Result<()> {
        validate_output_config(&config)?;
        if let Some(existing) = self.configs.iter_mut().find(|c| c.name == config.name) {
            *existing = config;
        } else {
            self.configs.push(config);
        }
        self.outputs = compute_placed_outputs(&self.configs)?;
        Ok(())
    }

    /// Removes the output matching `name` and re-computes layout positions for remaining outputs.
    /// Returns `true` if an output was removed.
    pub fn remove_output(&mut self, name: &str) -> bool {
        let before = self.configs.len();
        self.configs.retain(|c| c.name != name);
        if self.configs.len() == before {
            return false;
        }
        // Existing configs were already validated on insertion.
        if let Ok(outputs) = compute_placed_outputs(&self.configs) {
            self.outputs = outputs;
        }
        true
    }

    /// Returns the placed outputs in layout order.
    #[must_use]
    pub fn outputs(&self) -> &[PlacedOutput] {
        &self.outputs
    }

    /// Updates `vrr_enabled` for the output matching `name`, returning `true` if found.
    pub fn set_output_vrr(&mut self, name: &str, enabled: bool) -> bool {
        let Some(cfg) = self.configs.iter_mut().find(|c| c.name == name) else {
            return false;
        };
        cfg.vrr_enabled = enabled;
        if let Some(placed) = self.outputs.iter_mut().find(|o| o.name == name) {
            placed.vrr_enabled = enabled;
        }
        true
    }

    /// Returns whether VRR is enabled for the output matching `name`.
    #[must_use]
    pub fn is_vrr_enabled(&self, name: &str) -> bool {
        self.outputs
            .iter()
            .find(|o| o.name == name)
            .is_some_and(|o| o.vrr_enabled)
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

    /// Synchronizes [`CompositorState`] outputs with this layout (adding, updating, or removing).
    pub fn sync_to_state(&self, state: &mut CompositorState) {
        let stale: Vec<String> = state
            .outputs
            .iter()
            .map(Output::name)
            .filter(|name| !self.outputs.iter().any(|o| &o.name == name))
            .collect();
        for name in stale {
            state.remove_output(&name);
        }

        for placed in &self.outputs {
            if let Some(existing) = state
                .outputs
                .iter()
                .find(|o| o.name() == placed.name)
                .cloned()
            {
                let mode = placed.mode();
                existing.change_current_state(
                    Some(mode),
                    None,
                    Some(smithay::output::Scale::Fractional(placed.scale_factor)),
                    Some(placed.logical_position),
                );
                existing.set_preferred(mode);
                state.space.map_output(&existing, placed.logical_position);
            } else {
                state.add_output(
                    &placed.name,
                    placed.mode(),
                    placed.scale_factor,
                    placed.logical_position,
                );
            }
        }
    }
}

/// Computes the rounded logical size from a physical pixel size and scale factor.
#[must_use]
pub fn logical_size_for(physical: Size<i32, Physical>, scale_factor: f64) -> Size<i32, Logical> {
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

    /// Forwards a relative pointer motion event to [`CompositorState`] and [`LiveCompositorRuntime`],
    /// keeping cursor position, SSD hover/drag/resize, and layer-shell focus synchronized.
    pub fn handle_relative_motion_with_runtime(
        &mut self,
        state: &mut CompositorState,
        runtime: &mut LiveCompositorRuntime,
        dx: f64,
        dy: f64,
        time_msec: u32,
    ) {
        let pos = self.apply_relative_motion(dx, dy);
        self.dispatch_pointer_motion_with_runtime(state, Some(runtime), pos, time_msec);
    }

    /// Forwards an absolute pointer motion event to [`CompositorState`] and [`LiveCompositorRuntime`].
    pub fn handle_absolute_motion_with_runtime(
        &mut self,
        state: &mut CompositorState,
        runtime: &mut LiveCompositorRuntime,
        pos: Point<f64, Logical>,
        time_msec: u32,
    ) {
        let clamped = self.layout.clamp_pointer(pos);
        self.pointer_location = clamped;
        self.dispatch_pointer_motion_with_runtime(state, Some(runtime), clamped, time_msec);
    }

    /// Forwards a pointer button press/release event through `wlr-layer-shell`, SSD hitboxes
    /// (`Close`/`Maximize`/`Minimize`/`Move`/`Resize`), and Wayland client surfaces.
    pub fn handle_pointer_button_with_runtime(
        &self,
        state: &mut CompositorState,
        runtime: &mut LiveCompositorRuntime,
        button: u32,
        button_state: ButtonState,
        time_msec: u32,
    ) {
        let serial = SERIAL_COUNTER.next_serial();
        let now = Instant::now();
        let pos = self.pointer_location;
        let scale = f64::from(runtime.fractional_scale().as_f32().max(0.5));
        let px = (pos.x * scale).round() as i32;
        let py = (pos.y * scale).round() as i32;

        let over_top_layer = state.space.outputs().any(|out| {
            let out_loc = out.current_location().to_f64();
            let local_pos = pos - out_loc;
            let layer_map = smithay::desktop::layer_map_for_output(out);
            [
                smithay::wayland::shell::wlr_layer::Layer::Overlay,
                smithay::wayland::shell::wlr_layer::Layer::Top,
            ]
            .into_iter()
            .any(|layer| layer_map.layer_under(layer, local_pos).is_some())
        });

        if !over_top_layer {
            let mapped_btn = match button {
                0x110 => RouterPointerButton::Left,
                0x111 => RouterPointerButton::Right,
                0x112 => RouterPointerButton::Middle,
                other => RouterPointerButton::Other(other),
            };
            let mapped_state = match button_state {
                ButtonState::Pressed => RouterButtonState::Pressed,
                ButtonState::Released => RouterButtonState::Released,
            };
            let outcome =
                runtime.handle_pointer_button(state, px, py, mapped_btn, mapped_state, now);
            if matches!(
                outcome,
                PointerOutcome::CloseRequested { .. }
                    | PointerOutcome::MaximizeToggled { .. }
                    | PointerOutcome::MinimizeRequested { .. }
                    | PointerOutcome::MoveStarted { .. }
                    | PointerOutcome::ResizeStarted { .. }
            ) {
                return;
            }
        } else {
            runtime.idle_notifier.record_activity(now);
        }

        if runtime.lock_manager.should_suppress_normal_input() {
            return;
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

    /// Forwards a keyboard key event through [`LiveCompositorRuntime`] and [`CompositorState`],
    /// executing VT switching (`Ctrl+Alt+F1..F12`), emergency logout (`Ctrl+Alt+Backspace`),
    /// compositor keybind actions, and global shortcuts.
    pub fn handle_keyboard_key(
        &self,
        state: &mut CompositorState,
        runtime: &mut LiveCompositorRuntime,
        key_code: smithay::input::keyboard::Keycode,
        key_state: KeyState,
        time_msec: u32,
    ) -> DrmKeyAction {
        let mut drm_action = DrmKeyAction::None;
        if let Some(keyboard) = state.keyboard.clone() {
            let serial = SERIAL_COUNTER.next_serial();
            let pressed = key_state == KeyState::Pressed;
            let now = Instant::now();
            keyboard.input::<(), _>(
                state,
                key_code,
                key_state,
                serial,
                time_msec,
                |comp_state, modifiers, handle| {
                    let sym = handle.modified_sym();
                    let mods = KeyModifiers {
                        super_key: modifiers.logo,
                        shift: modifiers.shift,
                        ctrl: modifiers.ctrl,
                        alt: modifiers.alt,
                    };

                    if pressed && let Some(vt) = keysym_to_vt(sym) {
                        drm_action = DrmKeyAction::SwitchVt(vt);
                        return FilterResult::Intercept(());
                    }

                    if pressed
                        && mods.ctrl
                        && mods.alt
                        && sym == smithay::input::keyboard::Keysym::BackSpace
                    {
                        tracing::info!("Ctrl+Alt+Backspace pressed: exiting DRM session cleanly");
                        comp_state.running = false;
                        drm_action = DrmKeyAction::ExitSession;
                        return FilterResult::Intercept(());
                    }

                    if !pressed
                        && (sym == smithay::input::keyboard::Keysym::Alt_L
                            || sym == smithay::input::keyboard::Keysym::Alt_R)
                        && let LiveKeyOutcome::SwitcherCommitted { .. } =
                            runtime.handle_alt_release(comp_state, now)
                    {
                        return FilterResult::Intercept(());
                    }

                    if pressed
                        && mods.alt
                        && (sym == smithay::input::keyboard::Keysym::Tab
                            || sym == smithay::input::keyboard::Keysym::ISO_Left_Tab)
                    {
                        let reverse =
                            mods.shift || sym == smithay::input::keyboard::Keysym::ISO_Left_Tab;
                        let _ = runtime.handle_alt_tab(comp_state, reverse, now);
                        return FilterResult::Intercept(());
                    }

                    let input_key = keysym_to_input_key(sym);
                    let typed_char = sym.key_char();
                    match runtime
                        .handle_key_event(comp_state, mods, input_key, pressed, typed_char, now)
                    {
                        LiveKeyOutcome::GlobalShortcut(shortcut) => {
                            runtime.execute_global_shortcut(comp_state, shortcut);
                            FilterResult::Intercept(())
                        }
                        LiveKeyOutcome::KeybindAction(action) => {
                            runtime.execute_keybind_action(comp_state, &action);
                            FilterResult::Intercept(())
                        }
                        LiveKeyOutcome::ForwardToClient => FilterResult::Forward,
                        _ => FilterResult::Intercept(()),
                    }
                },
            );
        }
        drm_action
    }

    fn dispatch_pointer_motion(
        &self,
        state: &mut CompositorState,
        pos: Point<f64, Logical>,
        time_msec: u32,
    ) {
        self.dispatch_pointer_motion_with_runtime(state, None, pos, time_msec);
    }

    fn dispatch_pointer_motion_with_runtime(
        &self,
        state: &mut CompositorState,
        runtime: Option<&mut LiveCompositorRuntime>,
        pos: Point<f64, Logical>,
        time_msec: u32,
    ) {
        let layer_surface_under = state.space.outputs().find_map(|out| {
            let out_loc = out.current_location().to_f64();
            let local_pos = pos - out_loc;
            let layer_map = smithay::desktop::layer_map_for_output(out);
            for layer in [
                smithay::wayland::shell::wlr_layer::Layer::Overlay,
                smithay::wayland::shell::wlr_layer::Layer::Top,
                smithay::wayland::shell::wlr_layer::Layer::Bottom,
            ] {
                if let Some(surface) = layer_map.layer_under(layer, local_pos)
                    && let Some(geo) = layer_map.layer_geometry(surface)
                    && let Some((s, s_loc)) =
                        surface.surface_under(local_pos - geo.loc.to_f64(), WindowSurfaceType::ALL)
                {
                    return Some((s, (s_loc + geo.loc).to_f64() + out_loc));
                }
            }
            None
        });

        if let Some(rt) = runtime {
            let now = Instant::now();
            let scale = f64::from(rt.fractional_scale().as_f32().max(0.5));
            let px = (pos.x * scale).round() as i32;
            let py = (pos.y * scale).round() as i32;
            if layer_surface_under.is_some() {
                rt.idle_notifier.record_activity(now);
                rt.pointer_pos_physical = (px, py);
                rt.current_cursor_shape = smithay::input::pointer::CursorIcon::Default;
            } else {
                let _ = rt.handle_pointer_motion(state, px, py, now);
            }
            if rt.lock_manager.should_suppress_normal_input() {
                return;
            }
        }

        let surface_under = layer_surface_under.or_else(|| {
            state.space.element_under(pos).and_then(|(window, loc)| {
                window
                    .surface_under(pos - loc.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, s_loc)| (s, (s_loc + loc).to_f64()))
            })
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

    /// Dispatches a raw Smithay `libinput` [`InputEvent`] when compiled with `drm-kms`,
    /// returning any compositor-level [`DrmKeyAction`] (such as VT switch or session exit).
    #[cfg(feature = "drm-kms")]
    pub fn handle_libinput_event(
        &mut self,
        state: &mut CompositorState,
        runtime: &mut LiveCompositorRuntime,
        event: smithay::backend::input::InputEvent<
            smithay::backend::libinput::LibinputInputBackend,
        >,
    ) -> DrmKeyAction {
        use smithay::backend::input::{
            AbsolutePositionEvent, Event as InputEventTrait, InputEvent, KeyboardKeyEvent,
            PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
        };

        match event {
            InputEvent::Keyboard { event } => self.handle_keyboard_key(
                state,
                runtime,
                event.key_code(),
                event.state(),
                InputEventTrait::time_msec(&event),
            ),
            InputEvent::PointerMotion { event } => {
                let delta = event.delta();
                self.handle_relative_motion_with_runtime(
                    state,
                    runtime,
                    delta.x,
                    delta.y,
                    InputEventTrait::time_msec(&event),
                );
                DrmKeyAction::None
            }
            InputEvent::PointerMotionAbsolute { event } => {
                let bounds = self.layout.total_logical_bounds();
                let pos = event.position_transformed(bounds.size);
                self.handle_absolute_motion_with_runtime(
                    state,
                    runtime,
                    Point::from((
                        f64::from(bounds.loc.x) + pos.x,
                        f64::from(bounds.loc.y) + pos.y,
                    )),
                    InputEventTrait::time_msec(&event),
                );
                DrmKeyAction::None
            }
            InputEvent::PointerButton { event } => {
                self.handle_pointer_button_with_runtime(
                    state,
                    runtime,
                    event.button_code(),
                    event.state(),
                    InputEventTrait::time_msec(&event),
                );
                DrmKeyAction::None
            }
            InputEvent::PointerAxis { event } => {
                runtime.idle_notifier.record_activity(Instant::now());
                if !runtime.lock_manager.should_suppress_normal_input() {
                    self.handle_pointer_axis(
                        state,
                        event.source(),
                        event.amount(Axis::Horizontal),
                        event.amount(Axis::Vertical),
                        InputEventTrait::time_msec(&event),
                    );
                }
                DrmKeyAction::None
            }
            _ => DrmKeyAction::None,
        }
    }
}

/// Creates a [`LiveCompositorRuntime`] configured for a DRM/KMS output.
pub fn create_drm_runtime(
    state: &CompositorState,
    output_size: Size<i32, Physical>,
    scale_factor: f64,
) -> Result<LiveCompositorRuntime> {
    LiveCompositorRuntime::new(
        state.theme.clone(),
        output_size,
        scale_factor,
        Instant::now(),
    )
}

/// Advances idle evaluation, animations, and prepares SSD/lockscreen buffers for a DRM/KMS frame.
pub fn tick_drm_runtime(
    runtime: &mut LiveCompositorRuntime,
    state: &mut CompositorState,
    now: Instant,
) -> Result<()> {
    let _ = runtime.tick_idle_with_state(now, state);
    runtime.sync_theme_from_state(state);
    runtime.sync_lock_from_state(state);
    let _ = runtime.tick_wobbly(1.0 / 60.0);
    if state.window_animator.active_count() > 0 {
        let _ = state.window_animator.advance(16.67);
    }
    let _ = runtime.tick_desktop_transition(16.67);
    if runtime.lock_manager.should_suppress_normal_rendering() {
        let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
        let _ = runtime.render_lock_overlay(&username)?;
    } else {
        let _ = runtime.prepare_ssd_for_windows(state)?;
        if runtime.switcher.is_active() {
            let _ = runtime.render_switcher_overlay()?;
        }
    }
    Ok(())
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
    use std::{
        collections::{HashMap, HashSet},
        os::unix::fs::MetadataExt,
        path::Path,
        sync::Arc,
        time::{Duration, Instant},
    };

    use anyhow::Context;
    use smithay::{
        backend::{
            allocator::{
                Fourcc,
                gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
            },
            drm::{DrmDevice, DrmDeviceFd, DrmEvent, GbmBufferedSurface},
            egl::{EGLContext, EGLDisplay},
            libinput::{LibinputInputBackend, LibinputSessionInterface},
            renderer::{Bind, Color32F, damage::OutputDamageTracker, gles::GlesRenderer},
            session::{Event as SessionEvent, Session, libseat::LibSeatSession},
            udev::{UdevBackend, UdevEvent, primary_gpu},
        },
        reexports::{
            calloop::{EventLoop, LoopHandle},
            drm::control::{
                Device as ControlDevice, ModeTypeFlags, connector::State as ConnectorState, crtc,
            },
            input::Libinput,
            rustix::fs::OFlags,
            wayland_server::Display,
        },
        utils::{DeviceFd, Transform},
    };
    use theme_engine::ThemeManifest;
    use tracing::{info, warn};

    struct DrmScanoutSlot {
        crtc: crtc::Handle,
        surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
        damage_tracker: OutputDamageTracker,
        plan: DrmScanoutPlan,
        waiting_vblank: bool,
        last_flip: Instant,
    }

    struct DrmGpuDevice {
        path: PathBuf,
        drm: DrmDevice,
        gbm: GbmDevice<DrmDeviceFd>,
        renderer: Option<GlesRenderer>,
        connector_names: Vec<String>,
        scanout_surfaces: HashMap<String, DrmScanoutSlot>,
        dpms_states: HashMap<String, DpmsState>,
    }

    impl DrmGpuDevice {
        fn set_connector_dpms(&mut self, connector_name: &str, state: DpmsState) -> bool {
            self.dpms_states.insert(connector_name.to_string(), state);
            if let Some(slot) = self.scanout_surfaces.get_mut(connector_name) {
                slot.plan.set_dpms(state);
            }
            apply_connector_dpms_property(&self.drm, connector_name, state)
        }

        fn ensure_scanout_surfaces(&mut self, config: &DrmSessionConfig, layout: &OutputLayout) {
            let Some(ref renderer) = self.renderer else {
                warn!(
                    path = %self.path.display(),
                    "skipping DRM scanout surface creation: no EGL/GLES renderer on this GPU"
                );
                return;
            };
            let renderer_formats: Vec<_> = renderer
                .egl_context()
                .dmabuf_render_formats()
                .iter()
                .copied()
                .collect();

            let Ok(res_handles) = self.drm.resource_handles() else {
                return;
            };
            let mut used_crtcs: HashSet<crtc::Handle> = self
                .scanout_surfaces
                .values()
                .map(|slot| slot.crtc)
                .collect();

            for &conn_handle in res_handles.connectors() {
                let Ok(info) = self.drm.get_connector(conn_handle, false) else {
                    continue;
                };
                if info.state() != ConnectorState::Connected {
                    continue;
                }
                let name = format!("{:?}-{}", info.interface(), info.interface_id());
                if self.scanout_surfaces.contains_key(&name) {
                    continue;
                }
                let Some(mode) = info
                    .modes()
                    .iter()
                    .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
                    .or_else(|| info.modes().first())
                    .copied()
                else {
                    continue;
                };
                let Some(encoder_handle) = info
                    .current_encoder()
                    .or_else(|| info.encoders().first().copied())
                else {
                    continue;
                };
                let Ok(encoder) = self.drm.get_encoder(encoder_handle) else {
                    continue;
                };
                let Some(crtc) = encoder
                    .crtc()
                    .filter(|c| !used_crtcs.contains(c))
                    .or_else(|| {
                        res_handles
                            .filter_crtcs(encoder.possible_crtcs())
                            .into_iter()
                            .find(|c| !used_crtcs.contains(c))
                    })
                else {
                    warn!(output = %name, "no free CRTC available for DRM connector");
                    continue;
                };
                let Ok(drm_surface) = self.drm.create_surface(crtc, mode, &[conn_handle]) else {
                    warn!(output = %name, path = %self.path.display(), "failed to create DRM surface");
                    continue;
                };
                let allocator = GbmAllocator::new(
                    self.gbm.clone(),
                    GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
                );
                let gbm_surface = match GbmBufferedSurface::new(
                    drm_surface,
                    allocator,
                    &[Fourcc::Argb8888, Fourcc::Xrgb8888],
                    renderer_formats.iter().copied(),
                ) {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(
                            output = %name,
                            path = %self.path.display(),
                            ?err,
                            "failed to create GbmBufferedSurface for connector"
                        );
                        continue;
                    }
                };
                let (w, h) = mode.size();
                let phys_size = Size::from((i32::from(w), i32::from(h)));
                let vrefresh = i32::try_from(mode.vrefresh()).unwrap_or(0);
                let refresh_mhz = if vrefresh > 0 {
                    vrefresh * 1000
                } else {
                    config.default_refresh_mhz
                };
                let mut plan =
                    DrmScanoutPlan::new(name.clone(), i32::from(w), i32::from(h), refresh_mhz);
                let dpms = self
                    .dpms_states
                    .get(&name)
                    .copied()
                    .unwrap_or(DpmsState::On);
                plan.set_dpms(dpms);
                let out_scale = layout
                    .outputs()
                    .iter()
                    .find(|o| o.name == name)
                    .map(|o| o.scale_factor)
                    .unwrap_or(1.0);
                let damage_tracker =
                    OutputDamageTracker::new(phys_size, out_scale, Transform::Normal);
                used_crtcs.insert(crtc);
                info!(
                    output = %name,
                    path = %self.path.display(),
                    width = w,
                    height = h,
                    refresh_mhz,
                    scale = out_scale,
                    "created GPU-agnostic GbmBufferedSurface scanout with full compositor damage tracker"
                );
                self.scanout_surfaces.insert(
                    name,
                    DrmScanoutSlot {
                        crtc,
                        surface: gbm_surface,
                        damage_tracker,
                        plan,
                        waiting_vblank: false,
                        last_flip: Instant::now() - Duration::from_secs(1),
                    },
                );
            }
        }

        fn render_and_flip_all(
            &mut self,
            state: &CompositorState,
            runtime: &mut LiveCompositorRuntime,
            username: &str,
            clear_color: Color32F,
        ) {
            let Some(ref mut renderer) = self.renderer else {
                return;
            };
            for (name, slot) in &mut self.scanout_surfaces {
                if slot.plan.dpms != DpmsState::On {
                    continue;
                }
                if slot.waiting_vblank && slot.last_flip.elapsed() < Duration::from_millis(250) {
                    continue;
                }
                let Some(output) = state.outputs.iter().find(|o| o.name() == *name) else {
                    continue;
                };
                let Ok((dmabuf, age)) = slot.surface.next_buffer() else {
                    continue;
                };
                if renderer.bind(dmabuf).is_err() {
                    warn!(output = %name, "failed to bind DRM scanout dmabuf");
                    continue;
                }
                let ordered = crate::backend_winit::build_output_render_elements(
                    renderer, state, runtime, output, username,
                );
                match slot.damage_tracker.render_output(
                    renderer,
                    usize::from(age),
                    &ordered,
                    clear_color,
                ) {
                    Ok(res) => {
                        let damage = res.damage.cloned();
                        match slot.surface.queue_buffer(Some(res.sync), damage, ()) {
                            Ok(()) => {
                                slot.waiting_vblank = true;
                                slot.last_flip = Instant::now();
                            }
                            Err(err) => {
                                warn!(output = %name, ?err, "failed to queue DRM scanout buffer");
                            }
                        }
                    }
                    Err(err) => {
                        warn!(output = %name, ?err, "DRM OutputDamageTracker render_output failed");
                    }
                }
            }
        }
    }

    fn apply_connector_dpms_property(
        drm: &DrmDevice,
        connector_name: &str,
        state: DpmsState,
    ) -> bool {
        let Ok(res_handles) = drm.resource_handles() else {
            return false;
        };
        for &conn_handle in res_handles.connectors() {
            let Ok(info) = drm.get_connector(conn_handle, false) else {
                continue;
            };
            let name = format!("{:?}-{}", info.interface(), info.interface_id());
            if name != connector_name {
                continue;
            }
            let Ok(props) = drm.get_properties(conn_handle) else {
                return false;
            };
            for (&prop_handle, _) in props.iter() {
                let Ok(prop_info) = drm.get_property(prop_handle) else {
                    continue;
                };
                if prop_info.name().to_str() == Ok("DPMS") {
                    match drm.set_property(conn_handle, prop_handle, state.as_drm_value()) {
                        Ok(()) => {
                            info!(
                                output = connector_name,
                                dpms = ?state,
                                "applied DRM DPMS property"
                            );
                            return true;
                        }
                        Err(err) => {
                            warn!(
                                output = connector_name,
                                dpms = ?state,
                                ?err,
                                "failed to apply DRM DPMS property"
                            );
                            return false;
                        }
                    }
                }
            }
        }
        false
    }

    struct DrmLoopData {
        config: DrmSessionConfig,
        session: LibSeatSession,
        libinput: Libinput,
        state: CompositorState,
        layout: OutputLayout,
        input_bridge: LibinputEventBridge,
        runtime: LiveCompositorRuntime,
        gpus: HashMap<u64, DrmGpuDevice>,
        active: bool,
        loop_handle: LoopHandle<'static, DrmLoopData>,
    }

    fn apply_connector_vrr_property(drm: &DrmDevice, connector_name: &str, enabled: bool) {
        let Ok(res_handles) = drm.resource_handles() else {
            return;
        };
        for &conn_handle in res_handles.connectors() {
            let Ok(info) = drm.get_connector(conn_handle, false) else {
                continue;
            };
            let name = format!("{:?}-{}", info.interface(), info.interface_id());
            if name != connector_name {
                continue;
            }
            let Some(encoder_handle) = info.current_encoder() else {
                continue;
            };
            let Ok(encoder) = drm.get_encoder(encoder_handle) else {
                continue;
            };
            let Some(crtc) = encoder.crtc() else {
                continue;
            };
            let Ok(props) = drm.get_properties(crtc) else {
                continue;
            };
            for (&prop_handle, _) in props.iter() {
                let Ok(prop_info) = drm.get_property(prop_handle) else {
                    continue;
                };
                if prop_info.name().to_str() == Ok("VRR_ENABLED") {
                    if let Err(err) = drm.set_property(crtc, prop_handle, u64::from(enabled)) {
                        warn!(
                            output = connector_name,
                            enabled,
                            ?err,
                            "failed to apply DRM VRR_ENABLED property"
                        );
                    } else {
                        info!(
                            output = connector_name,
                            enabled, "applied DRM VRR_ENABLED property"
                        );
                    }
                    return;
                }
            }
        }
    }

    fn scan_drm_connectors(drm: &DrmDevice, config: &DrmSessionConfig) -> Vec<OutputConfig> {
        let Ok(res_handles) = drm.resource_handles() else {
            return Vec::new();
        };
        let env_scale = std::env::var("KRYSTAL_SCALE")
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|&v| v.is_finite() && (0.5..=4.0).contains(&v));
        let mut discovered = Vec::new();
        for &conn_handle in res_handles.connectors() {
            let Ok(info) = drm.get_connector(conn_handle, false) else {
                continue;
            };
            if info.state() != ConnectorState::Connected {
                continue;
            }
            let Some(mode) = info
                .modes()
                .iter()
                .find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED))
                .or_else(|| info.modes().first())
            else {
                continue;
            };
            let name = format!("{:?}-{}", info.interface(), info.interface_id());
            let (w, h) = mode.size();
            let vrefresh = i32::try_from(mode.vrefresh()).unwrap_or(0);
            let refresh_mhz = if vrefresh > 0 {
                vrefresh * 1000
            } else {
                config.default_refresh_mhz
            };
            let vrr_enabled = config
                .outputs
                .iter()
                .find(|o| o.name == name)
                .map_or(config.vrr_enabled, |o| o.vrr_enabled);
            let scale = env_scale
                .or_else(|| {
                    config
                        .outputs
                        .iter()
                        .find(|o| o.name == name)
                        .map(|o| o.scale_factor)
                })
                .unwrap_or(1.0);
            discovered.push(
                OutputConfig::new(
                    name,
                    Size::from((i32::from(w), i32::from(h))),
                    refresh_mhz,
                    scale,
                )
                .with_vrr(vrr_enabled),
            );
        }
        discovered
    }

    fn sync_gpu_outputs(data: &mut DrmLoopData, device_id: u64) {
        let discovered = if let Some(gpu) = data.gpus.get(&device_id) {
            scan_drm_connectors(&gpu.drm, &data.config)
        } else {
            return;
        };

        let mut new_names = Vec::with_capacity(discovered.len());
        let vrr_targets: Vec<(String, bool)> = discovered
            .iter()
            .map(|c| (c.name.clone(), c.vrr_enabled))
            .collect();
        for cfg in discovered {
            new_names.push(cfg.name.clone());
            if let Err(err) = data.layout.add_or_update_output(cfg) {
                warn!(?err, "failed to add/update DRM connector in layout");
            }
        }

        // Prune the initial synthetic placeholder output once real KMS connectors are discovered.
        if !new_names.is_empty() && !new_names.iter().any(|n| n == "DP-1") {
            let owned_by_other = data
                .gpus
                .iter()
                .any(|(&id, g)| id != device_id && g.connector_names.iter().any(|n| n == "DP-1"));
            if !owned_by_other {
                data.layout.remove_output("DP-1");
            }
        }

        if let Some(gpu) = data.gpus.get_mut(&device_id) {
            gpu.ensure_scanout_surfaces(&data.config, &data.layout);
            for (name, enabled) in vrr_targets {
                apply_connector_vrr_property(&gpu.drm, &name, enabled);
                let dpms = gpu.dpms_states.get(&name).copied().unwrap_or(DpmsState::On);
                let _ = gpu.set_connector_dpms(&name, dpms);
            }
            let old_names = std::mem::replace(&mut gpu.connector_names, new_names.clone());
            for old in old_names {
                if !new_names.contains(&old) {
                    gpu.scanout_surfaces.remove(&old);
                    gpu.dpms_states.remove(&old);
                    data.layout.remove_output(&old);
                }
            }
        }

        data.layout.sync_to_state(&mut data.state);
        data.input_bridge.set_layout(data.layout.clone());
        if let Some(primary) = data.layout.outputs().first()
            && let Err(err) = data
                .runtime
                .resize_output(primary.physical_size, primary.scale_factor)
        {
            warn!(
                ?err,
                "failed to resize LiveCompositorRuntime to primary DRM output"
            );
        }
    }

    fn add_drm_device(data: &mut DrmLoopData, device_id: u64, path: &Path) {
        if data.gpus.contains_key(&device_id) {
            return;
        }
        let open_flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        let owned_fd = match data.session.open(path, open_flags) {
            Ok(fd) => fd,
            Err(err) => {
                warn!(path = %path.display(), ?err, "failed to open DRM device via libseat");
                return;
            }
        };

        let drm_fd = DrmDeviceFd::new(DeviceFd::from(owned_fd));
        let (drm, notifier) = match DrmDevice::new(drm_fd.clone(), true) {
            Ok(pair) => pair,
            Err(err) => {
                warn!(path = %path.display(), ?err, "failed to initialize DrmDevice");
                return;
            }
        };

        let gbm = match GbmDevice::new(drm_fd) {
            Ok(gbm) => gbm,
            Err(err) => {
                warn!(path = %path.display(), ?err, "failed to initialize GbmDevice");
                return;
            }
        };

        let renderer = match unsafe { EGLDisplay::new(gbm.clone()) } {
            Ok(egl_display) => match EGLContext::new(&egl_display) {
                Ok(egl_context) => match unsafe { GlesRenderer::new(egl_context) } {
                    Ok(renderer) => {
                        info!(path = %path.display(), "initialized hardware EGL/GLES2 renderer");
                        Some(renderer)
                    }
                    Err(err) => {
                        warn!(path = %path.display(), ?err, "failed to initialize GlesRenderer");
                        None
                    }
                },
                Err(err) => {
                    warn!(path = %path.display(), ?err, "failed to create EGLContext");
                    None
                }
            },
            Err(err) => {
                warn!(path = %path.display(), ?err, "failed to create EGLDisplay from GbmDevice");
                None
            }
        };

        if data.state.dmabuf_global.is_none()
            && let Some(ref r) = renderer
            && let Ok(meta) = std::fs::metadata(path)
        {
            let formats: Vec<_> = r
                .egl_context()
                .dmabuf_render_formats()
                .iter()
                .copied()
                .collect();
            data.state.init_dmabuf(meta.rdev(), formats);
        }

        let dev_id_copy = device_id;
        if let Err(err) =
            data.loop_handle
                .insert_source(notifier, move |event, _meta, state_data| match event {
                    DrmEvent::VBlank(crtc_handle) => {
                        if let Some(gpu) = state_data.gpus.get_mut(&dev_id_copy) {
                            for slot in gpu.scanout_surfaces.values_mut() {
                                if slot.crtc == crtc_handle {
                                    slot.waiting_vblank = false;
                                    if let Err(err) = slot.surface.frame_submitted() {
                                        warn!(?err, "DRM frame_submitted error on VBlank");
                                    }
                                }
                            }
                        }
                        state_data.state.send_frames(0);
                    }
                    DrmEvent::Error(err) => {
                        warn!(?err, "DRM device event error");
                    }
                })
        {
            warn!(path = %path.display(), ?err, "failed to register DrmDeviceNotifier in calloop");
        }

        info!(path = %path.display(), device_id, "initialized DRM device + GBM + EGL pipeline");
        data.gpus.insert(
            device_id,
            DrmGpuDevice {
                path: path.to_path_buf(),
                drm,
                gbm,
                renderer,
                connector_names: Vec::new(),
                scanout_surfaces: HashMap::new(),
                dpms_states: HashMap::new(),
            },
        );
        sync_gpu_outputs(data, device_id);
    }

    fn remove_drm_device(data: &mut DrmLoopData, device_id: u64) {
        if let Some(gpu) = data.gpus.remove(&device_id) {
            info!(path = %gpu.path.display(), device_id, "removing DRM device");
            for name in gpu.connector_names {
                data.layout.remove_output(&name);
            }
            data.layout.sync_to_state(&mut data.state);
            data.input_bridge.set_layout(data.layout.clone());
        }
    }

    let mut event_loop: EventLoop<'static, DrmLoopData> =
        EventLoop::try_new().context("create calloop EventLoop")?;
    let loop_handle = event_loop.handle();

    let (session, session_notifier) =
        LibSeatSession::new().map_err(|err| anyhow!("open libseat session: {err:?}"))?;

    let seat_name = session.seat();
    info!(seat = %seat_name, configured_seat = %config.seat_name, "opened libseat session");

    let udev = UdevBackend::new(&seat_name)
        .map_err(|err| anyhow!("initialize udev backend for seat '{seat_name}': {err:?}"))?;

    let mut libinput_context =
        Libinput::new_with_udev(LibinputSessionInterface::from(session.clone()));
    libinput_context
        .udev_assign_seat(&seat_name)
        .map_err(|()| anyhow!("assign libinput seat '{seat_name}'"))?;
    let libinput_backend = LibinputInputBackend::new(libinput_context.clone());

    let mut display: Display<CompositorState> = Display::new().context("create Wayland display")?;
    let dh = display.handle();
    let mut state = CompositorState::new(&dh);
    state.set_theme(ThemeManifest::load_active_or_aero());

    let layout = OutputLayout::from_configs(&config.outputs)?;
    layout.apply_to_state(&mut state);
    let input_bridge = LibinputEventBridge::new(layout.clone());

    let (listener, socket_name) = crate::state::bind_wayland_socket()?;
    info!(wayland_display = %socket_name, "DRM Wayland compositor socket bound");

    let ipc_path = ipc_socket_path.unwrap_or_else(crate::ipc::IpcServer::default_socket_path);
    let mut ipc_server = crate::ipc::IpcServer::bind(ipc_path)?;

    let initial_gpu_path = config
        .drm_device_override
        .clone()
        .or_else(|| primary_gpu(&seat_name).ok().flatten());
    let initial_devices: Vec<(u64, PathBuf)> = udev
        .device_list()
        .map(|(dev_id, path)| (dev_id, path.to_path_buf()))
        .collect();

    let primary_size = layout
        .outputs()
        .first()
        .map(|o| o.physical_size)
        .unwrap_or_else(|| Size::from((1920, 1080)));
    let primary_scale = layout
        .outputs()
        .first()
        .map(|o| o.scale_factor)
        .unwrap_or(1.0);
    let runtime = create_drm_runtime(&state, primary_size, primary_scale)?;

    let mut data = DrmLoopData {
        config,
        session,
        libinput: libinput_context,
        state,
        layout,
        input_bridge,
        runtime,
        gpus: HashMap::new(),
        active: true,
        loop_handle: loop_handle.clone(),
    };

    loop_handle
        .insert_source(session_notifier, |event, (), data| match event {
            SessionEvent::PauseSession => {
                info!("pausing libseat session");
                data.active = false;
                data.libinput.suspend();
                for gpu in data.gpus.values_mut() {
                    let names = gpu.connector_names.clone();
                    for name in names {
                        let _ = gpu.set_connector_dpms(&name, DpmsState::Off);
                    }
                    gpu.drm.pause();
                }
            }
            SessionEvent::ActivateSession => {
                info!("activating libseat session");
                data.active = true;
                if let Err(err) = data.libinput.resume() {
                    warn!(?err, "failed to resume libinput on session activation");
                }
                let ids: Vec<u64> = data.gpus.keys().copied().collect();
                for id in ids {
                    if let Some(gpu) = data.gpus.get_mut(&id) {
                        if let Err(err) = gpu.drm.activate(false) {
                            warn!(?err, "failed to activate DRM device");
                        }
                        let names = gpu.connector_names.clone();
                        for name in names {
                            let _ = gpu.set_connector_dpms(&name, DpmsState::On);
                        }
                    }
                    sync_gpu_outputs(data, id);
                }
            }
        })
        .map_err(|err| anyhow!("register LibSeatSessionNotifier: {err:?}"))?;

    loop_handle
        .insert_source(libinput_backend, |event, (), data| {
            if data.active {
                match data.input_bridge.handle_libinput_event(
                    &mut data.state,
                    &mut data.runtime,
                    event,
                ) {
                    DrmKeyAction::SwitchVt(vt) => {
                        info!(vt, "switching virtual terminal via libseat");
                        if let Err(err) = data.session.change_vt(vt) {
                            warn!(vt, ?err, "libseat change_vt failed");
                        }
                    }
                    DrmKeyAction::ExitSession | DrmKeyAction::None => {}
                }
            }
        })
        .map_err(|err| anyhow!("register LibinputInputBackend: {err:?}"))?;

    for (dev_id, path) in initial_devices {
        if initial_gpu_path.as_ref().is_none_or(|p| p == &path) {
            add_drm_device(&mut data, dev_id, &path);
        }
    }

    loop_handle
        .insert_source(udev, |event, (), data| match event {
            UdevEvent::Added { device_id, path } => {
                add_drm_device(data, device_id, &path);
            }
            UdevEvent::Changed { device_id } => {
                sync_gpu_outputs(data, device_id);
            }
            UdevEvent::Removed { device_id } => {
                remove_drm_device(data, device_id);
            }
        })
        .map_err(|err| anyhow!("register UdevBackend: {err:?}"))?;

    let start_time = Instant::now();
    let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    let [cr, cg, cb, _] = crate::ipc::parse_hex_color(&data.state.theme.colors.titlebar_active);
    let clear_color = Color32F::new(cr * 0.72, cg * 0.72, cb * 0.72, 1.0);
    while data.state.running {
        event_loop
            .dispatch(Some(Duration::from_millis(8)), &mut data)
            .context("dispatch DRM calloop event loop")?;

        while let Some(stream) = listener.accept()? {
            let _ = display
                .handle()
                .insert_client(stream, Arc::new(crate::state::ClientState::default()));
        }
        ipc_server.poll(&mut data.state);
        display.dispatch_clients(&mut data.state)?;
        for out in &data.state.outputs {
            let mut layer_map = smithay::desktop::layer_map_for_output(out);
            layer_map.cleanup();
        }
        if let Err(err) = tick_drm_runtime(&mut data.runtime, &mut data.state, Instant::now()) {
            warn!(?err, "failed to tick DRM LiveCompositorRuntime");
        }
        let elapsed_ms = start_time.elapsed().as_millis() as u32;
        if data.active {
            for gpu in data.gpus.values_mut() {
                gpu.render_and_flip_all(&data.state, &mut data.runtime, &username, clear_color);
            }
        }
        data.state.fulfill_screencopy_requests(elapsed_ms);
        data.state.send_frames(elapsed_ms);
        data.state.space.refresh();
        display.flush_clients()?;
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
            layout
                .output_at(Point::from((960, 540)))
                .map(|o| o.name.as_str()),
            Some("DP-1")
        );
        assert_eq!(
            layout
                .output_at(Point::from((2400, 540)))
                .map(|o| o.name.as_str()),
            Some("HDMI-A-1")
        );
        assert!(layout.output_at(Point::from((4000, 540))).is_none());
    }

    #[test]
    fn output_layout_rejects_invalid_scale_or_size() {
        let bad_scale = vec![OutputConfig::new(
            "DP-1",
            Size::from((1920, 1080)),
            60_000,
            0.0,
        )];
        assert!(OutputLayout::from_configs(&bad_scale).is_err());

        let bad_size = vec![OutputConfig::new(
            "DP-1",
            Size::from((0, 1080)),
            60_000,
            1.0,
        )];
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
        let desktop = include_str!("../../../packaging/krystal.desktop");
        assert!(desktop.contains("[Desktop Entry]"));
        assert!(desktop.contains("Exec=krystal-session --backend drm"));
        assert!(desktop.contains("Type=Application"));
        assert!(desktop.contains("Name="));
        assert!(desktop.contains("DesktopNames=krystal"));

        let portals = include_str!("../../../packaging/portals.conf");
        assert!(portals.contains("[preferred]"));
        assert!(portals.contains("default=wlr"));
    }

    #[test]
    fn output_layout_hotplug_add_remove_relayout() {
        let mut layout = OutputLayout::from_configs(&[OutputConfig::new(
            "DP-1",
            Size::from((3840, 2160)),
            60_000,
            2.0,
        )])
        .expect("initial layout");
        assert_eq!(layout.outputs().len(), 1);
        assert_eq!(layout.outputs()[0].logical_position, Point::from((0, 0)));

        // Hotplug HDMI-A-1 and eDP-1 horizontally
        layout
            .add_or_update_output(OutputConfig::new(
                "HDMI-A-1",
                Size::from((1920, 1080)),
                60_000,
                1.0,
            ))
            .expect("hotplug HDMI-A-1");
        layout
            .add_or_update_output(OutputConfig::new(
                "eDP-1",
                Size::from((2560, 1440)),
                60_000,
                1.0,
            ))
            .expect("hotplug eDP-1");

        assert_eq!(layout.outputs().len(), 3);
        assert_eq!(layout.outputs()[1].name, "HDMI-A-1");
        assert_eq!(layout.outputs()[1].logical_position, Point::from((1920, 0)));
        assert_eq!(layout.outputs()[2].name, "eDP-1");
        assert_eq!(layout.outputs()[2].logical_position, Point::from((3840, 0)));

        // Removing HDMI-A-1 shifts eDP-1 left to x=1920
        assert!(layout.remove_output("HDMI-A-1"));
        assert!(!layout.remove_output("NONEXISTENT-1"));
        assert_eq!(layout.outputs().len(), 2);
        assert_eq!(layout.outputs()[1].name, "eDP-1");
        assert_eq!(layout.outputs()[1].logical_position, Point::from((1920, 0)));

        let bounds = layout.total_logical_bounds();
        assert_eq!(bounds.size, Size::from((1920 + 2560, 1440)));
    }

    #[test]
    fn output_layout_sync_to_compositor_state() {
        let display: smithay::reexports::wayland_server::Display<CompositorState> =
            smithay::reexports::wayland_server::Display::new().expect("display");
        let mut state = CompositorState::new(&display.handle());

        let mut layout = OutputLayout::from_configs(&[
            OutputConfig::new("DP-1", Size::from((1920, 1080)), 60_000, 1.0),
            OutputConfig::new("HDMI-A-1", Size::from((1920, 1080)), 60_000, 1.0),
        ])
        .expect("layout");
        layout.sync_to_state(&mut state);
        assert_eq!(state.outputs.len(), 2);

        // Hotplug unplug HDMI-A-1 and sync
        assert!(layout.remove_output("HDMI-A-1"));
        layout.sync_to_state(&mut state);
        assert_eq!(state.outputs.len(), 1);
        assert_eq!(state.outputs[0].name(), "DP-1");
    }

    #[test]
    fn validate_arch_scripts_exist_and_syntax() {
        use std::path::Path;
        use std::process::Command;

        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let repo_root = manifest_dir
            .parent()
            .and_then(Path::parent)
            .expect("repo root");

        for rel in ["scripts/check-arch-deps.sh", "scripts/install-session.sh"] {
            let script = repo_root.join(rel);
            assert!(script.is_file(), "missing script {}", script.display());

            let content = std::fs::read_to_string(&script).expect("read script");
            assert!(
                content.starts_with("#!/usr/bin/env bash"),
                "{rel} must use bash shebang"
            );
            assert!(
                content.contains("set -euo pipefail"),
                "{rel} must enable strict mode"
            );

            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&script)
                    .expect("script metadata")
                    .permissions()
                    .mode();
                assert!(mode & 0o111 != 0, "{rel} must be executable");
            }

            let status = Command::new("bash")
                .arg("-n")
                .arg(&script)
                .status()
                .expect("run bash -n");
            assert!(status.success(), "bash -n failed for {rel}");
        }
    }

    #[cfg(not(feature = "drm-kms"))]
    #[test]
    fn run_drm_without_feature_returns_diagnostic() {
        let err = run_drm(None).expect_err("drm-kms feature is disabled");
        let msg = err.to_string();
        assert!(msg.contains("drm-kms"));
        assert!(msg.contains("libseat"));
    }

    #[test]
    fn output_layout_tracks_vrr_enabled_state() {
        let mut layout = OutputLayout::from_configs(&[
            OutputConfig::new("DP-1", Size::from((2560, 1440)), 144_000, 1.0).with_vrr(true),
            OutputConfig::new("HDMI-A-1", Size::from((1920, 1080)), 60_000, 1.0),
        ])
        .expect("valid layout");

        assert!(layout.is_vrr_enabled("DP-1"));
        assert!(!layout.is_vrr_enabled("HDMI-A-1"));
        assert!(!layout.is_vrr_enabled("UNKNOWN"));

        assert!(layout.set_output_vrr("HDMI-A-1", true));
        assert!(layout.is_vrr_enabled("HDMI-A-1"));
        assert!(!layout.set_output_vrr("MISSING", true));

        let session_cfg = DrmSessionConfig {
            vrr_enabled: true,
            ..DrmSessionConfig::default()
        };
        assert!(session_cfg.vrr_enabled);
    }

    #[test]
    fn dpms_state_and_scanout_plan_damage_tracking() {
        assert_eq!(DpmsState::On.as_drm_value(), 0);
        assert_eq!(DpmsState::Standby.as_drm_value(), 1);
        assert_eq!(DpmsState::Suspend.as_drm_value(), 2);
        assert_eq!(DpmsState::Off.as_drm_value(), 3);
        assert!(DpmsState::On.is_active());
        assert!(!DpmsState::Off.is_active());

        let mut plan = DrmScanoutPlan::new("DP-1", 1920, 1080, 60_000);
        assert_eq!(plan.dpms, DpmsState::On);
        assert_eq!(plan.pending_damage.len(), 1);
        assert_eq!(plan.frames_queued, 0);

        let initial = plan.take_damage();
        assert_eq!(initial.len(), 1);
        assert!(plan.pending_damage.is_empty());

        plan.queue_damage(Rectangle::new((10, 20).into(), (0, 100).into()));
        assert!(plan.pending_damage.is_empty());
        plan.queue_damage(Rectangle::new((10, 20).into(), (200, 100).into()));
        assert_eq!(plan.pending_damage.len(), 1);

        plan.mark_frame_queued();
        assert_eq!(plan.frames_queued, 1);

        assert!(plan.set_dpms(DpmsState::Off));
        assert!(!plan.set_dpms(DpmsState::Off));
        assert_eq!(plan.dpms, DpmsState::Off);
    }

    #[test]
    fn keysym_to_vt_maps_all_twelve_vts_and_ignores_regular_keys() {
        use smithay::input::keyboard::Keysym;
        assert_eq!(keysym_to_vt(Keysym::XF86_Switch_VT_1), Some(1));
        assert_eq!(keysym_to_vt(Keysym::XF86_Switch_VT_2), Some(2));
        assert_eq!(keysym_to_vt(Keysym::XF86_Switch_VT_7), Some(7));
        assert_eq!(keysym_to_vt(Keysym::XF86_Switch_VT_12), Some(12));
        assert_eq!(keysym_to_vt(Keysym::F2), None);
        assert_eq!(keysym_to_vt(Keysym::BackSpace), None);
    }

    #[test]
    fn drm_pointer_bridge_syncs_cursor_and_closes_window_on_ssd_close_click() {
        use smithay::reexports::wayland_server::Display;

        let display: Display<CompositorState> = Display::new().expect("wayland display");
        let dh = display.handle();
        let mut state = CompositorState::new(&dh);
        let layout = OutputLayout::from_configs(&[OutputConfig::new(
            "eDP-1",
            Size::from((1920, 1080)),
            60_000,
            1.0,
        )])
        .expect("valid layout");
        layout.apply_to_state(&mut state);
        let win_id = state.register_headless_window(
            "krate",
            "Krate",
            Rectangle::new(Point::from((120, 100)), Size::from((800, 600))),
        );
        let mut runtime =
            create_drm_runtime(&state, Size::from((1920, 1080)), 1.0).expect("create DRM runtime");
        let mut bridge = LibinputEventBridge::new(layout);

        // Compute the exact physical center of the SSD close button for the window.
        let targets = runtime.collect_ssd_targets(&state);
        let target = targets
            .iter()
            .find(|t| t.window_id == win_id)
            .expect("SSD target for window");
        let close_x = target.frame_origin.0
            + target.geometry.close_button.x
            + (target.geometry.close_button.width as i32 / 2);
        let close_y = target.frame_origin.1
            + target.geometry.close_button.y
            + (target.geometry.close_button.height as i32 / 2);

        bridge.handle_absolute_motion_with_runtime(
            &mut state,
            &mut runtime,
            Point::from((f64::from(close_x), f64::from(close_y))),
            10,
        );
        assert_eq!(runtime.pointer_pos_physical(), (close_x, close_y));

        bridge.handle_pointer_button_with_runtime(
            &mut state,
            &mut runtime,
            0x110,
            ButtonState::Pressed,
            20,
        );
        assert!(
            state.windows.iter().all(|w| w.id != win_id),
            "clicking SSD X on DRM must close the window"
        );
    }
}
