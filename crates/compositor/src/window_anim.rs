//! Bezier window animations and floating Scratchpad special workspace state.
//!
//! Provides:
//! - [`BezierCurve`] (`cubic_bezier(x1, y1, x2, y2)` with `EaseOutCubic` and `PopIn` presets)
//! - [`WindowAnimator`] interpolating per-window geometry (`x, y, w, h`), `scale`, and `opacity`
//!   across [`WindowAnimKind`] (`Open`, `Close`, `MoveResize`, `Focus`)
//! - [`ScratchpadState`] managing the toggleable floating Scratchpad overlay workspace (`Super+S`)
//!   that floats above any active virtual desktop (`1..=8`).

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Minimum virtual desktop index supported by [`ScratchpadState`].
pub const MIN_DESKTOP_INDEX: u32 = 1;
/// Maximum virtual desktop index supported by [`ScratchpadState`].
pub const MAX_DESKTOP_INDEX: u32 = 8;

/// Built-in cubic-Bezier easing presets for window animations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BezierPreset {
    EaseOutCubic,
    PopIn,
}

impl BezierPreset {
    /// Converts this preset into its [`BezierCurve`] control points.
    #[must_use]
    pub const fn curve(self) -> BezierCurve {
        match self {
            Self::EaseOutCubic => BezierCurve::EASE_OUT_CUBIC,
            Self::PopIn => BezierCurve::POP_IN,
        }
    }
}

/// Cubic-Bezier timing curve `B(t)` defined by control points `(x1, y1)` and `(x2, y2)`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BezierCurve {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl BezierCurve {
    /// Smooth deceleration curve (`cubic-bezier(0.33, 1.0, 0.68, 1.0)`).
    pub const EASE_OUT_CUBIC: Self = Self::cubic_bezier(0.33, 1.0, 0.68, 1.0);

    /// Snappy pop-in curve with subtle overshoot (`cubic-bezier(0.34, 1.56, 0.64, 1.0)`).
    pub const POP_IN: Self = Self::cubic_bezier(0.34, 1.56, 0.64, 1.0);

    /// Creates a cubic-Bezier timing curve from control points `(x1, y1, x2, y2)`.
    #[must_use]
    pub const fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// Returns the `EaseOutCubic` preset curve.
    #[must_use]
    pub const fn ease_out_cubic() -> Self {
        Self::EASE_OUT_CUBIC
    }

    /// Returns the `PopIn` preset curve.
    #[must_use]
    pub const fn pop_in() -> Self {
        Self::POP_IN
    }

    /// Evaluates the curve's `y` value at normalized time `t` (`0.0..=1.0`).
    ///
    /// Note that curves like [`Self::POP_IN`] intentionally overshoot `1.0` mid-flight
    /// before settling at `1.0`.
    #[must_use]
    pub fn sample(self, t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }

        let u = self.solve_parameter_x(t);
        sample_bezier_axis(u, self.y1, self.y2)
    }

    fn solve_parameter_x(self, target_x: f32) -> f32 {
        let mut u = target_x;
        // Newton-Raphson iterations for fast convergence.
        for _ in 0..8 {
            let x = sample_bezier_axis(u, self.x1, self.x2) - target_x;
            if x.abs() < 1e-6 {
                return u;
            }
            let dx = sample_bezier_derivative(u, self.x1, self.x2);
            if dx.abs() < 1e-6 {
                break;
            }
            let next = u - x / dx;
            if !(0.0..=1.0).contains(&next) {
                break;
            }
            u = next;
        }

        // Bisection fallback guarantees monotonic convergence on [0, 1].
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        u = target_x;
        for _ in 0..20 {
            let x = sample_bezier_axis(u, self.x1, self.x2);
            if (x - target_x).abs() < 1e-6 {
                return u;
            }
            if x < target_x {
                lo = u;
            } else {
                hi = u;
            }
            u = 0.5 * (lo + hi);
        }
        u
    }
}

impl Default for BezierCurve {
    fn default() -> Self {
        Self::EASE_OUT_CUBIC
    }
}

#[inline]
fn sample_bezier_axis(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

#[inline]
fn sample_bezier_derivative(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Kind of window lifecycle or layout animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowAnimKind {
    Open,
    Close,
    MoveResize,
    Focus,
}

/// Floating-point window geometry `(x, y, w, h)` used for smooth animation interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnimGeometry {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl AnimGeometry {
    /// Creates a new [`AnimGeometry`].
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Linearly interpolates between `self` and `target` by `factor`.
    #[must_use]
    pub fn lerp(self, target: Self, factor: f32) -> Self {
        Self {
            x: lerp(self.x, target.x, factor),
            y: lerp(self.y, target.y, factor),
            w: lerp(self.w, target.w, factor),
            h: lerp(self.h, target.h, factor),
        }
    }
}

/// Interpolated per-frame properties for an animated window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowAnimSample {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub scale: f32,
    pub opacity: f32,
    pub progress: f32,
    pub finished: bool,
}

/// Active animation track for a single window.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowAnimTrack {
    pub window_id: u64,
    pub kind: WindowAnimKind,
    pub curve: BezierCurve,
    pub duration_ms: f32,
    pub elapsed_ms: f32,
    pub from_geom: AnimGeometry,
    pub to_geom: AnimGeometry,
    pub from_scale: f32,
    pub to_scale: f32,
    pub from_opacity: f32,
    pub to_opacity: f32,
}

impl WindowAnimTrack {
    /// Evaluates the current interpolated sample for this track.
    #[must_use]
    pub fn sample(&self) -> WindowAnimSample {
        let raw_t = if self.duration_ms <= 0.0 {
            1.0
        } else {
            (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0)
        };
        let eased = self.curve.sample(raw_t);
        let geom = self.from_geom.lerp(self.to_geom, eased);
        let scale = lerp(self.from_scale, self.to_scale, eased);
        let opacity = lerp(self.from_opacity, self.to_opacity, eased).clamp(0.0, 1.0);

        WindowAnimSample {
            x: geom.x,
            y: geom.y,
            w: geom.w,
            h: geom.h,
            scale,
            opacity,
            progress: raw_t,
            finished: raw_t >= 1.0,
        }
    }
}

/// Per-window Bezier animation manager interpolating geometry, scale, and opacity.
#[derive(Debug, Clone, Default)]
pub struct WindowAnimator {
    tracks: HashMap<u64, WindowAnimTrack>,
}

impl WindowAnimator {
    /// Creates an empty [`WindowAnimator`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts (or replaces) an explicit animation track for `window_id`.
    #[allow(clippy::too_many_arguments)]
    pub fn start_track(
        &mut self,
        window_id: u64,
        kind: WindowAnimKind,
        curve: BezierCurve,
        duration_ms: f32,
        from_geom: AnimGeometry,
        to_geom: AnimGeometry,
        from_scale: f32,
        to_scale: f32,
        from_opacity: f32,
        to_opacity: f32,
    ) {
        self.tracks.insert(
            window_id,
            WindowAnimTrack {
                window_id,
                kind,
                curve,
                duration_ms: duration_ms.max(0.0),
                elapsed_ms: 0.0,
                from_geom,
                to_geom,
                from_scale,
                to_scale,
                from_opacity,
                to_opacity,
            },
        );
    }

    /// Starts a window animation using preset defaults for `kind`.
    pub fn start(
        &mut self,
        window_id: u64,
        kind: WindowAnimKind,
        from_geom: AnimGeometry,
        to_geom: AnimGeometry,
    ) {
        match kind {
            WindowAnimKind::Open => self.start_track(
                window_id,
                kind,
                BezierCurve::POP_IN,
                180.0,
                from_geom,
                to_geom,
                0.92,
                1.0,
                0.0,
                1.0,
            ),
            WindowAnimKind::Close => self.start_track(
                window_id,
                kind,
                BezierCurve::EASE_OUT_CUBIC,
                150.0,
                from_geom,
                to_geom,
                1.0,
                0.92,
                1.0,
                0.0,
            ),
            WindowAnimKind::MoveResize => self.start_track(
                window_id,
                kind,
                BezierCurve::EASE_OUT_CUBIC,
                200.0,
                from_geom,
                to_geom,
                1.0,
                1.0,
                1.0,
                1.0,
            ),
            WindowAnimKind::Focus => self.start_track(
                window_id,
                kind,
                BezierCurve::EASE_OUT_CUBIC,
                140.0,
                from_geom,
                to_geom,
                0.985,
                1.0,
                0.88,
                1.0,
            ),
        }
    }

    /// Advances all active window animations by `dt_ms` milliseconds.
    ///
    /// Returns the sampled frame state for every track updated on this tick,
    /// and removes tracks that have reached completion.
    pub fn advance(&mut self, dt_ms: f32) -> Vec<(u64, WindowAnimSample)> {
        let dt = dt_ms.max(0.0);
        let mut out = Vec::with_capacity(self.tracks.len());
        let mut completed = Vec::new();

        for (&window_id, track) in &mut self.tracks {
            track.elapsed_ms = (track.elapsed_ms + dt).min(track.duration_ms);
            let sample = track.sample();
            if sample.finished {
                completed.push(window_id);
            }
            out.push((window_id, sample));
        }

        for id in completed {
            self.tracks.remove(&id);
        }

        out
    }

    /// Samples the current state of `window_id` if an animation is active.
    #[must_use]
    pub fn sample(&self, window_id: u64) -> Option<WindowAnimSample> {
        self.tracks.get(&window_id).map(WindowAnimTrack::sample)
    }

    /// Cancels an active animation for `window_id`, returning `true` if one existed.
    pub fn cancel(&mut self, window_id: u64) -> bool {
        self.tracks.remove(&window_id).is_some()
    }

    /// Returns `true` if `window_id` currently has an active animation.
    #[must_use]
    pub fn is_animating(&self, window_id: u64) -> bool {
        self.tracks.contains_key(&window_id)
    }

    /// Returns the number of currently active window animations.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.tracks.len()
    }
}

/// Special floating overlay workspace ("Scratchpad", `Super+S`) that floats above
/// whichever virtual desktop (`1..=8`) is currently active.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScratchpadState {
    visible: bool,
    active_desktop: u32,
    windows: Vec<u64>,
    focused_window: Option<u64>,
}

impl Default for ScratchpadState {
    fn default() -> Self {
        Self::new()
    }
}

impl ScratchpadState {
    /// Creates a hidden [`ScratchpadState`] anchored above desktop `1`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            visible: false,
            active_desktop: MIN_DESKTOP_INDEX,
            windows: Vec::new(),
            focused_window: None,
        }
    }

    /// Toggles the Scratchpad overlay visibility and returns the new visibility state.
    pub fn toggle_scratchpad(&mut self) -> bool {
        self.visible = !self.visible;
        self.visible
    }

    /// Explicitly shows the Scratchpad overlay.
    pub fn show(&mut self) {
        self.visible = true;
    }

    /// Explicitly hides the Scratchpad overlay.
    pub fn hide(&mut self) {
        self.visible = false;
    }

    /// Returns `true` when the Scratchpad overlay is currently visible.
    #[must_use]
    pub const fn is_visible(&self) -> bool {
        self.visible
    }

    /// Updates the active virtual desktop (`1..=8`) that the Scratchpad floats above.
    ///
    /// Scratchpad visibility and tracked windows persist across desktop switches.
    pub fn set_active_desktop(&mut self, desktop: u32) {
        self.active_desktop = desktop.clamp(MIN_DESKTOP_INDEX, MAX_DESKTOP_INDEX);
    }

    /// Returns the active virtual desktop (`1..=8`) beneath the Scratchpad.
    #[must_use]
    pub const fn active_desktop(&self) -> u32 {
        self.active_desktop
    }

    /// Moves `window_id` into the Scratchpad special workspace.
    ///
    /// Returns `true` if `window_id` was newly added, or `false` if it was already tracked.
    pub fn move_window_to_scratchpad(&mut self, window_id: u64) -> bool {
        self.focused_window = Some(window_id);
        if self.windows.contains(&window_id) {
            return false;
        }
        self.windows.push(window_id);
        true
    }

    /// Removes `window_id` from the Scratchpad special workspace.
    pub fn remove_window(&mut self, window_id: u64) -> bool {
        let before = self.windows.len();
        self.windows.retain(|&id| id != window_id);
        if self.focused_window == Some(window_id) {
            self.focused_window = self.windows.last().copied();
        }
        self.windows.len() != before
    }

    /// Returns `true` if `window_id` is currently in the Scratchpad.
    #[must_use]
    pub fn contains(&self, window_id: u64) -> bool {
        self.windows.contains(&window_id)
    }

    /// Returns the ordered slice of window IDs currently in the Scratchpad.
    #[must_use]
    pub fn windows(&self) -> &[u64] {
        &self.windows
    }

    /// Returns the currently focused Scratchpad window ID, if any.
    #[must_use]
    pub const fn focused_window(&self) -> Option<u64> {
        self.focused_window
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_curve_endpoints_and_presets() {
        let ease = BezierCurve::ease_out_cubic();
        assert!((ease.sample(0.0) - 0.0).abs() < 1e-5);
        assert!((ease.sample(1.0) - 1.0).abs() < 1e-5);
        // EaseOutCubic rises faster than linear early on.
        assert!(ease.sample(0.25) > 0.25);
        assert!(ease.sample(0.5) > 0.5);

        let pop = BezierPreset::PopIn.curve();
        assert!((pop.sample(0.0) - 0.0).abs() < 1e-5);
        assert!((pop.sample(1.0) - 1.0).abs() < 1e-5);
        // PopIn overshoots 1.0 mid-flight before settling at 1.0.
        assert!(pop.sample(0.5) > 1.0);
    }

    #[test]
    fn window_animator_interpolates_geometry_scale_and_opacity() {
        let mut anim = WindowAnimator::new();
        let from = AnimGeometry::new(100.0, 200.0, 400.0, 300.0);
        let to = AnimGeometry::new(300.0, 100.0, 800.0, 600.0);

        anim.start_track(
            42,
            WindowAnimKind::MoveResize,
            BezierCurve::EASE_OUT_CUBIC,
            200.0,
            from,
            to,
            0.9,
            1.0,
            0.5,
            1.0,
        );
        assert!(anim.is_animating(42));
        assert_eq!(anim.active_count(), 1);

        let initial = anim.sample(42).unwrap();
        assert!((initial.x - 100.0).abs() < 1e-4);
        assert!((initial.scale - 0.9).abs() < 1e-4);
        assert!((initial.opacity - 0.5).abs() < 1e-4);
        assert!(!initial.finished);

        let mid = anim.advance(100.0);
        assert_eq!(mid.len(), 1);
        let (_, mid_sample) = mid[0];
        assert!(mid_sample.x > 200.0 && mid_sample.x < 300.0);
        assert!(mid_sample.w > 600.0 && mid_sample.w < 800.0);
        assert!(mid_sample.scale > 0.95 && mid_sample.scale < 1.0);
        assert!(mid_sample.opacity > 0.75 && mid_sample.opacity < 1.0);
        assert!(!mid_sample.finished);
        assert!(anim.is_animating(42));

        let end = anim.advance(100.0);
        assert_eq!(end.len(), 1);
        let (_, end_sample) = end[0];
        assert!((end_sample.x - 300.0).abs() < 1e-4);
        assert!((end_sample.y - 100.0).abs() < 1e-4);
        assert!((end_sample.w - 800.0).abs() < 1e-4);
        assert!((end_sample.h - 600.0).abs() < 1e-4);
        assert!((end_sample.scale - 1.0).abs() < 1e-4);
        assert!((end_sample.opacity - 1.0).abs() < 1e-4);
        assert!(end_sample.finished);
        assert!(!anim.is_animating(42));
        assert_eq!(anim.active_count(), 0);
    }

    #[test]
    fn window_animator_open_close_focus_presets() {
        let mut anim = WindowAnimator::new();
        let rect = AnimGeometry::new(0.0, 0.0, 1000.0, 700.0);

        anim.start(1, WindowAnimKind::Open, rect, rect);
        let s_open = anim.sample(1).unwrap();
        assert!((s_open.opacity - 0.0).abs() < 1e-4);
        assert!((s_open.scale - 0.92).abs() < 1e-4);

        anim.start(2, WindowAnimKind::Close, rect, rect);
        let s_close = anim.sample(2).unwrap();
        assert!((s_close.opacity - 1.0).abs() < 1e-4);
        let done = anim.advance(200.0);
        let close_done = done.iter().find(|(id, _)| *id == 2).unwrap().1;
        assert!((close_done.opacity - 0.0).abs() < 1e-4);
        assert!((close_done.scale - 0.92).abs() < 1e-4);

        anim.start(3, WindowAnimKind::Focus, rect, rect);
        let s_focus = anim.sample(3).unwrap();
        assert!((s_focus.opacity - 0.88).abs() < 1e-4);
        assert!((s_focus.scale - 0.985).abs() < 1e-4);
    }

    #[test]
    fn scratchpad_toggle_and_persistence_across_desktops() {
        let mut sp = ScratchpadState::new();
        assert!(!sp.is_visible());
        assert_eq!(sp.active_desktop(), 1);

        assert!(sp.move_window_to_scratchpad(101));
        assert!(!sp.move_window_to_scratchpad(101));
        assert!(sp.move_window_to_scratchpad(202));
        assert_eq!(sp.windows(), &[101, 202]);
        assert_eq!(sp.focused_window(), Some(202));

        assert!(sp.toggle_scratchpad());
        assert!(sp.is_visible());

        // Switching virtual desktops 1 -> 5 keeps scratchpad visible above desktop 5.
        sp.set_active_desktop(5);
        assert_eq!(sp.active_desktop(), 5);
        assert!(sp.is_visible());
        assert!(sp.contains(101));
        assert!(sp.contains(202));

        // Out-of-range desktop index clamps to 1..=8.
        sp.set_active_desktop(99);
        assert_eq!(sp.active_desktop(), 8);

        assert!(!sp.toggle_scratchpad());
        assert!(!sp.is_visible());

        assert!(sp.remove_window(202));
        assert_eq!(sp.focused_window(), Some(101));
        assert_eq!(sp.windows(), &[101]);
    }
}
