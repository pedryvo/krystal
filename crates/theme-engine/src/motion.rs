//! Motion primitives, physics-based springs, inertial scrolling, tooltips, and focus rings.
//!
//! All spatial metrics and focus ring dimensions respect [`RenderContext::scale_factor`]
//! and derive colors/radii from [`ThemeManifest`] without hardcoded UI constants.

use std::collections::HashMap;

use tiny_skia::Color;

use crate::error::ThemeError;
use crate::manifest::ThemeManifest;
use crate::renderer::RenderContext;
use crate::vector::parse_hex_color;

/// Default hover delay before showing a tooltip, in milliseconds.
pub const TOOLTIP_HOVER_DELAY_MS: f32 = 400.0;

const SPRING_SETTLE_POS_EPSILON: f32 = 1e-3;
const SPRING_SETTLE_VEL_EPSILON: f32 = 1e-3;
const SPRING_MAX_SUBSTEP_SECS: f32 = 1.0 / 240.0;
const SPRING_MAX_FRAME_DT_SECS: f32 = 0.25;

const SCROLL_FRICTION: f32 = 7.5;
const SCROLL_VELOCITY_STOP_EPSILON: f32 = 0.5;
const SCROLL_WHEEL_IMPULSE: f32 = 12.0;
const OVERSCROLL_RESISTANCE: f32 = 0.35;
const OVERSCROLL_MAX_PX: f32 = 64.0;
const OVERSCROLL_SPRING_RATE: f32 = 14.0;
const OVERSCROLL_STOP_EPSILON: f32 = 0.05;

/// Easing curve for time-based [`Tween`] interpolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Curve {
    /// Constant-rate linear interpolation.
    Linear,
    /// Fast start, smooth deceleration (`1 - (1 - t)^3`).
    #[default]
    EaseOutCubic,
    /// Smooth acceleration and deceleration.
    EaseInOutCubic,
    /// Slight overshoot past `1.0` before settling back.
    EaseOutBack,
}

impl Curve {
    /// Samples the curve at normalized progress `t` (clamped to `[0.0, 1.0]`).
    pub fn sample(self, t: f32) -> f32 {
        if !t.is_finite() {
            return 0.0;
        }
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::EaseOutCubic => 1.0 - (1.0 - t).powi(3),
            Self::EaseInOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            Self::EaseOutBack => {
                const C1: f32 = 1.70158;
                const C3: f32 = C1 + 1.0;
                let u = t - 1.0;
                1.0 + C3 * u * u * u + C1 * u * u
            }
        }
    }
}

/// Time-based scalar interpolation between `start` and `end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub start: f32,
    pub end: f32,
    pub duration_ms: f32,
    pub elapsed_ms: f32,
    pub curve: Curve,
}

impl Tween {
    /// Creates a new [`Tween`] starting at `elapsed_ms = 0.0`.
    pub fn new(start: f32, end: f32, duration_ms: f32, curve: Curve) -> Self {
        Self {
            start,
            end,
            duration_ms: duration_ms.max(0.0),
            elapsed_ms: 0.0,
            curve,
        }
    }

    /// Returns `true` when the tween has reached `duration_ms`.
    pub fn is_finished(&self) -> bool {
        self.duration_ms <= 0.0 || self.elapsed_ms >= self.duration_ms
    }

    /// Returns normalized progress in `[0.0, 1.0]`.
    pub fn progress(&self) -> f32 {
        if self.duration_ms <= 0.0 {
            1.0
        } else {
            (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0)
        }
    }

    /// Advances the tween by `dt_ms` milliseconds.
    ///
    /// Returns `true` if the tween advanced during this step (including the final frame
    /// on which it completes), so the caller knows to request a redraw.
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        if self.is_finished() || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        self.elapsed_ms = (self.elapsed_ms + dt_ms).min(self.duration_ms);
        true
    }

    /// Evaluates the current interpolated value.
    pub fn value(&self) -> f32 {
        let eased = self.curve.sample(self.progress());
        self.start + (self.end - self.start) * eased
    }
}

/// Damped harmonic oscillator (`F = -k * x - c * v`) for responsive UI physics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpringSimulation {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
    pub position: f32,
    pub velocity: f32,
    pub target: f32,
}

impl SpringSimulation {
    /// Creates a spring simulation initialized at `initial_position` with zero velocity.
    pub fn new(stiffness: f32, damping: f32, mass: f32, initial_position: f32) -> Self {
        Self {
            stiffness: stiffness.max(0.0),
            damping: damping.max(0.0),
            mass: mass.max(1e-4),
            position: initial_position,
            velocity: 0.0,
            target: initial_position,
        }
    }

    /// Snappy UI spring preset suitable for buttons, toggles, and focus indicators.
    pub fn snappy(initial_position: f32) -> Self {
        Self::new(320.0, 28.0, 1.0, initial_position)
    }

    /// Gentle UI spring preset suitable for panels and drawers.
    pub fn gentle(initial_position: f32) -> Self {
        Self::new(180.0, 22.0, 1.0, initial_position)
    }

    /// Updates the spring's target position.
    pub fn set_target(&mut self, target: f32) {
        if target.is_finite() {
            self.target = target;
        }
    }

    /// Returns `true` when position is at `target` and velocity is near zero.
    pub fn is_settled(&self) -> bool {
        (self.position - self.target).abs() < SPRING_SETTLE_POS_EPSILON
            && self.velocity.abs() < SPRING_SETTLE_VEL_EPSILON
    }

    /// Advances the spring simulation by `dt_secs` seconds using substepped semi-implicit Euler.
    ///
    /// Returns `true` if the spring was active during this step (including the step on which it settles).
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if self.is_settled() || !dt_secs.is_finite() || dt_secs <= 0.0 {
            return false;
        }

        let mut remaining = dt_secs.min(SPRING_MAX_FRAME_DT_SECS);
        let inv_mass = 1.0 / self.mass.max(1e-4);

        while remaining > 0.0 {
            let sub_dt = remaining.min(SPRING_MAX_SUBSTEP_SECS);
            let displacement = self.position - self.target;
            let force = -self.stiffness * displacement - self.damping * self.velocity;
            let accel = force * inv_mass;
            self.velocity += accel * sub_dt;
            self.position += self.velocity * sub_dt;
            remaining -= sub_dt;
        }

        if self.is_settled() {
            self.position = self.target;
            self.velocity = 0.0;
        }

        true
    }
}

/// Manages keyed [`Tween`] and [`SpringSimulation`] animations and reports redraw needs.
#[derive(Debug, Default)]
pub struct AnimationTicker {
    tweens: HashMap<String, Tween>,
    springs: HashMap<String, SpringSimulation>,
}

impl AnimationTicker {
    /// Creates an empty [`AnimationTicker`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or replaces a named [`Tween`].
    pub fn insert_tween(&mut self, id: impl Into<String>, tween: Tween) {
        self.tweens.insert(id.into(), tween);
    }

    /// Registers or replaces a named [`SpringSimulation`].
    pub fn insert_spring(&mut self, id: impl Into<String>, spring: SpringSimulation) {
        self.springs.insert(id.into(), spring);
    }

    /// Returns a reference to a registered tween, if present.
    pub fn tween(&self, id: &str) -> Option<&Tween> {
        self.tweens.get(id)
    }

    /// Returns the current scalar value of a registered tween, if present.
    pub fn tween_value(&self, id: &str) -> Option<f32> {
        self.tweens.get(id).map(Tween::value)
    }

    /// Returns a reference to a registered spring, if present.
    pub fn spring(&self, id: &str) -> Option<&SpringSimulation> {
        self.springs.get(id)
    }

    /// Returns a mutable reference to a registered spring, if present.
    pub fn spring_mut(&mut self, id: &str) -> Option<&mut SpringSimulation> {
        self.springs.get_mut(id)
    }

    /// Removes a tween by key.
    pub fn remove_tween(&mut self, id: &str) -> Option<Tween> {
        self.tweens.remove(id)
    }

    /// Removes a spring by key.
    pub fn remove_spring(&mut self, id: &str) -> Option<SpringSimulation> {
        self.springs.remove(id)
    }

    /// Removes all finished tweens and settled springs from storage.
    pub fn prune_finished(&mut self) {
        self.tweens.retain(|_, tween| !tween.is_finished());
        self.springs.retain(|_, spring| !spring.is_settled());
    }

    /// Returns `true` if any tween is unfinished or any spring is unsettled.
    pub fn is_active(&self) -> bool {
        self.tweens.values().any(|t| !t.is_finished())
            || self.springs.values().any(|s| !s.is_settled())
    }

    /// Advances all managed tweens and springs by `dt_ms` milliseconds.
    ///
    /// Returns `needs_redraw` (`true` if any animation progressed on this tick).
    pub fn tick(&mut self, dt_ms: f32) -> bool {
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let dt_secs = dt_ms * 0.001;
        let mut needs_redraw = false;

        for tween in self.tweens.values_mut() {
            if tween.advance(dt_ms) {
                needs_redraw = true;
            }
        }
        for spring in self.springs.values_mut() {
            if spring.step(dt_secs) {
                needs_redraw = true;
            }
        }

        needs_redraw
    }
}

/// Momentum scrolling state with exponential friction decay and overscroll bounce/glow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InertialScrollState {
    pub offset: f32,
    pub velocity: f32,
    pub content_height: f32,
    pub viewport_height: f32,
    pub overscroll_offset: f32,
}

impl InertialScrollState {
    /// Creates a scroll state at `offset = 0.0` for the given logical heights.
    pub fn new(content_height: f32, viewport_height: f32) -> Self {
        Self {
            offset: 0.0,
            velocity: 0.0,
            content_height: content_height.max(0.0),
            viewport_height: viewport_height.max(0.0),
            overscroll_offset: 0.0,
        }
    }

    /// Maximum valid scroll offset (`0.0` when content fits within the viewport).
    pub fn max_offset(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    /// Updates content/viewport heights and clamps `offset` to the new bounds.
    pub fn set_dimensions(&mut self, content_height: f32, viewport_height: f32) {
        self.content_height = content_height.max(0.0);
        self.viewport_height = viewport_height.max(0.0);
        self.offset = self.offset.clamp(0.0, self.max_offset());
    }

    /// Applies a scroll wheel/trackpad delta in logical pixels (positive = scroll down).
    pub fn apply_wheel(&mut self, delta: f32) {
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        let max = self.max_offset();
        let at_top_overscroll = self.offset <= 0.0 && delta < 0.0;
        let at_bottom_overscroll = self.offset >= max && delta > 0.0;

        if at_top_overscroll || at_bottom_overscroll {
            self.overscroll_offset = (self.overscroll_offset + delta * OVERSCROLL_RESISTANCE)
                .clamp(-OVERSCROLL_MAX_PX, OVERSCROLL_MAX_PX);
            self.velocity = 0.0;
        } else {
            self.velocity += delta * SCROLL_WHEEL_IMPULSE;
        }
    }

    /// Advances scroll momentum, boundary clamping, and overscroll spring-back by `dt_secs`.
    ///
    /// Returns `true` if any scroll or overscroll state changed (redraw needed).
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !dt_secs.is_finite() || dt_secs <= 0.0 {
            return false;
        }
        let dt = dt_secs.min(SPRING_MAX_FRAME_DT_SECS);
        let max = self.max_offset();
        let mut changed = false;

        if self.velocity.abs() >= SCROLL_VELOCITY_STOP_EPSILON {
            let next_offset = self.offset + self.velocity * dt;
            if next_offset < 0.0 {
                let excess = next_offset;
                self.offset = 0.0;
                self.overscroll_offset = (self.overscroll_offset + excess * OVERSCROLL_RESISTANCE)
                    .clamp(-OVERSCROLL_MAX_PX, OVERSCROLL_MAX_PX);
                self.velocity = 0.0;
            } else if next_offset > max {
                let excess = next_offset - max;
                self.offset = max;
                self.overscroll_offset = (self.overscroll_offset + excess * OVERSCROLL_RESISTANCE)
                    .clamp(-OVERSCROLL_MAX_PX, OVERSCROLL_MAX_PX);
                self.velocity = 0.0;
            } else {
                self.offset = next_offset;
                self.velocity *= (-SCROLL_FRICTION * dt).exp();
                if self.velocity.abs() < SCROLL_VELOCITY_STOP_EPSILON {
                    self.velocity = 0.0;
                }
            }
            changed = true;
        } else if self.velocity != 0.0 {
            self.velocity = 0.0;
            changed = true;
        }

        if self.overscroll_offset.abs() >= OVERSCROLL_STOP_EPSILON {
            self.overscroll_offset *= (-OVERSCROLL_SPRING_RATE * dt).exp();
            if self.overscroll_offset.abs() < OVERSCROLL_STOP_EPSILON {
                self.overscroll_offset = 0.0;
            }
            changed = true;
        } else if self.overscroll_offset != 0.0 {
            self.overscroll_offset = 0.0;
            changed = true;
        }

        changed
    }

    /// Returns the normalized scrollbar thumb height ratio in `[0.0, 1.0]`.
    pub fn scrollbar_thumb_ratio(&self) -> f32 {
        if self.content_height <= 0.0
            || self.viewport_height <= 0.0
            || self.content_height <= self.viewport_height
        {
            1.0
        } else {
            (self.viewport_height / self.content_height).clamp(0.0, 1.0)
        }
    }

    /// Returns a normalized `[0.0, 1.0]` intensity for overscroll edge glow rendering.
    pub fn overscroll_glow_alpha(&self) -> f32 {
        (self.overscroll_offset.abs() / OVERSCROLL_MAX_PX).clamp(0.0, 1.0)
    }
}

/// Hover tooltip state machine enforcing a 400ms hover delay before display.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TooltipState {
    target_id: Option<String>,
    text: Option<String>,
    anchor_x: f32,
    anchor_y: f32,
    elapsed_ms: f32,
    visible: bool,
}

impl TooltipState {
    /// Creates an idle [`TooltipState`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates the hovered target on pointer movement.
    ///
    /// Moving onto a new `target_id` resets the 400ms hover timer; passing `None` clears the tooltip.
    pub fn on_pointer_move(
        &mut self,
        x: f32,
        y: f32,
        target_id: Option<&str>,
        text: Option<&str>,
    ) {
        self.anchor_x = x;
        self.anchor_y = y;

        match (target_id, text) {
            (Some(id), Some(label)) => {
                let changed = self.target_id.as_deref() != Some(id)
                    || self.text.as_deref() != Some(label);
                if changed {
                    self.target_id = Some(id.to_string());
                    self.text = Some(label.to_string());
                    self.elapsed_ms = 0.0;
                    self.visible = false;
                }
            }
            _ => {
                self.hide();
            }
        }
    }

    /// Advances the hover timer by `dt_ms` milliseconds and returns the tooltip text once visible.
    pub fn tick(&mut self, dt_ms: f32) -> Option<&str> {
        if self.target_id.is_none() || self.text.is_none() {
            return None;
        }
        if dt_ms.is_finite() && dt_ms > 0.0 && !self.visible {
            self.elapsed_ms += dt_ms;
            if self.elapsed_ms >= TOOLTIP_HOVER_DELAY_MS {
                self.visible = true;
            }
        }
        if self.visible {
            self.text.as_deref()
        } else {
            None
        }
    }

    /// Immediately hides and clears the active tooltip.
    pub fn hide(&mut self) {
        self.target_id = None;
        self.text = None;
        self.elapsed_ms = 0.0;
        self.visible = false;
    }

    /// Returns `true` if the tooltip delay has elapsed and it is currently visible.
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Returns the last pointer anchor `(x, y)` in logical coordinates.
    pub fn anchor(&self) -> (f32, f32) {
        (self.anchor_x, self.anchor_y)
    }
}

/// Physical-pixel keyboard focus ring specification derived from theme tokens and scale factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FocusRingSpec {
    pub color: Color,
    pub stroke_width: f32,
    pub corner_radius: f32,
    pub outset: f32,
}

impl FocusRingSpec {
    /// Computes a [`FocusRingSpec`] from `manifest.colors.accent`, `manifest.metrics.corner_radius`,
    /// and `ctx.scale_factor`.
    pub fn from_manifest(manifest: &ThemeManifest, ctx: &RenderContext) -> Result<Self, ThemeError> {
        let color = parse_hex_color(&manifest.colors.accent)?;
        let stroke_width = ctx.scale_px(2.0).max(1.0);
        let corner_radius = ctx.scale_px(manifest.metrics.corner_radius + 1.0);
        let outset = ctx.scale_px(2.0);
        Ok(Self {
            color,
            stroke_width,
            corner_radius,
            outset,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_hit_endpoints_and_expected_shapes() {
        for curve in [
            Curve::Linear,
            Curve::EaseOutCubic,
            Curve::EaseInOutCubic,
            Curve::EaseOutBack,
        ] {
            assert!((curve.sample(0.0) - 0.0).abs() < 1e-5);
            assert!((curve.sample(1.0) - 1.0).abs() < 1e-5);
            assert!((curve.sample(-0.5) - 0.0).abs() < 1e-5);
            assert!((curve.sample(1.5) - 1.0).abs() < 1e-5);
        }

        assert!((Curve::Linear.sample(0.5) - 0.5).abs() < 1e-5);
        assert!(Curve::EaseOutCubic.sample(0.5) > 0.5);
        assert!((Curve::EaseInOutCubic.sample(0.5) - 0.5).abs() < 1e-5);
        assert!(Curve::EaseInOutCubic.sample(0.25) < 0.25);
        assert!(Curve::EaseOutBack.sample(0.6) > 1.0);
    }

    #[test]
    fn tween_advances_and_completes() {
        let mut tween = Tween::new(10.0, 110.0, 200.0, Curve::Linear);
        assert!(!tween.is_finished());
        assert!((tween.value() - 10.0).abs() < 1e-4);

        assert!(tween.advance(100.0));
        assert!((tween.value() - 60.0).abs() < 1e-4);
        assert!(!tween.is_finished());

        assert!(tween.advance(150.0));
        assert!((tween.value() - 110.0).abs() < 1e-4);
        assert!(tween.is_finished());

        // Already finished: no redraw needed.
        assert!(!tween.advance(16.0));
    }

    #[test]
    fn spring_simulation_settles_at_target() {
        let mut spring = SpringSimulation::snappy(0.0);
        spring.set_target(100.0);
        assert!(!spring.is_settled());

        let mut steps = 0;
        while spring.step(1.0 / 60.0) {
            steps += 1;
            assert!(steps < 600, "spring failed to settle within 10s");
        }

        assert!(spring.is_settled());
        assert!((spring.position - 100.0).abs() < 1e-3);
        assert!(spring.velocity.abs() < 1e-3);
    }

    #[test]
    fn animation_ticker_tracks_redraw_needs() {
        let mut ticker = AnimationTicker::new();
        assert!(!ticker.is_active());
        assert!(!ticker.tick(16.0));

        ticker.insert_tween("opacity", Tween::new(0.0, 1.0, 100.0, Curve::EaseOutCubic));
        let mut spring = SpringSimulation::gentle(0.0);
        spring.set_target(50.0);
        ticker.insert_spring("slide", spring);

        assert!(ticker.is_active());
        assert!(ticker.tick(50.0));
        assert!(ticker.tween_value("opacity").unwrap() > 0.5);

        // Advance until all animations finish.
        for _ in 0..300 {
            ticker.tick(16.0);
        }
        assert!(!ticker.is_active());
        assert!(!ticker.tick(16.0));
    }

    #[test]
    fn inertial_scroll_momentum_and_overscroll_bounce() {
        let mut scroll = InertialScrollState::new(1000.0, 250.0);
        assert!((scroll.scrollbar_thumb_ratio() - 0.25).abs() < 1e-5);

        // Apply downward momentum and step until settled.
        scroll.apply_wheel(20.0);
        assert!(scroll.velocity > 0.0);
        for _ in 0..120 {
            scroll.step(1.0 / 60.0);
        }
        assert!(scroll.offset > 0.0);
        assert!(scroll.offset <= scroll.max_offset());
        assert!((scroll.velocity - 0.0).abs() < 1e-4);

        // Overscroll at top boundary.
        scroll.offset = 0.0;
        scroll.velocity = 0.0;
        scroll.apply_wheel(-80.0);
        assert!(scroll.overscroll_offset < 0.0);
        assert!(scroll.overscroll_glow_alpha() > 0.0);

        for _ in 0..120 {
            scroll.step(1.0 / 60.0);
        }
        assert!((scroll.overscroll_offset - 0.0).abs() < 1e-4);
        assert!((scroll.overscroll_glow_alpha() - 0.0).abs() < 1e-4);
    }

    #[test]
    fn tooltip_respects_400ms_hover_delay() {
        let mut tooltip = TooltipState::new();
        tooltip.on_pointer_move(10.0, 20.0, Some("save_btn"), Some("Save file"));

        assert_eq!(tooltip.tick(200.0), None);
        assert!(!tooltip.is_visible());

        assert_eq!(tooltip.tick(199.0), None);
        assert!(!tooltip.is_visible());

        assert_eq!(tooltip.tick(1.0), Some("Save file"));
        assert!(tooltip.is_visible());

        // Moving to a new target resets the 400ms timer.
        tooltip.on_pointer_move(40.0, 20.0, Some("open_btn"), Some("Open file"));
        assert!(!tooltip.is_visible());
        assert_eq!(tooltip.tick(350.0), None);
        assert_eq!(tooltip.tick(50.0), Some("Open file"));

        // Leaving target hides tooltip.
        tooltip.on_pointer_move(0.0, 0.0, None, None);
        assert!(!tooltip.is_visible());
        assert_eq!(tooltip.tick(500.0), None);
    }

    #[test]
    fn focus_ring_spec_scales_with_hi_dpi_and_uses_manifest_accent() {
        let manifest = ThemeManifest::plastik_2026();
        let ctx_1x = RenderContext::new(1.0, 1920, 1080);
        let ctx_2x = RenderContext::new(2.0, 3840, 2160);

        let spec_1x = FocusRingSpec::from_manifest(&manifest, &ctx_1x).unwrap();
        let spec_2x = FocusRingSpec::from_manifest(&manifest, &ctx_2x).unwrap();

        assert_eq!(spec_1x.color, spec_2x.color);
        assert_eq!(
            spec_1x.color,
            parse_hex_color(&manifest.colors.accent).unwrap()
        );
        assert!((spec_2x.stroke_width - spec_1x.stroke_width * 2.0).abs() < 1e-5);
        assert!((spec_2x.corner_radius - spec_1x.corner_radius * 2.0).abs() < 1e-5);
        assert!((spec_2x.outset - spec_1x.outset * 2.0).abs() < 1e-5);
    }
}
