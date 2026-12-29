//! Multi-Monitor Virtual Desktops & Selectable Desktop Switch Animations.
//!
//! Provides:
//! - [`DesktopSwitchAnimation`] (`SlideHorizontal`, `CubeRotate`, `CrossFade`, `ZoomOutIn`, `Instant`)
//! - [`VirtualDesktopManager`] managing `1..=8` virtual desktops (default `4`), where each
//!   desktop tracks its own window group across all connected monitors (`BTreeMap<u32, Vec<DesktopWindowPlacement>>`)
//! - [`DesktopTransitionState`] & [`TransitionFrameTransform`] using [`theme_engine::motion::Curve`]
//!   and `duration_ms` to interpolate per-frame transforms
//! - [`render_transition_preview`] rendering a themed visual preview of the active animation style
//!   via [`VectorThemeRenderer`] and [`TextEngine`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, motion::Curve, vector::parse_hex_color,
};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

/// Minimum number of virtual desktops supported.
pub const MIN_VIRTUAL_DESKTOPS: u32 = 1;
/// Maximum number of virtual desktops supported.
pub const MAX_VIRTUAL_DESKTOPS: u32 = 8;
/// Default number of virtual desktops.
pub const DEFAULT_VIRTUAL_DESKTOPS: u32 = 4;
/// Default desktop switch transition duration in milliseconds.
pub const DEFAULT_TRANSITION_DURATION_MS: f32 = 280.0;

/// Selectable visual transition style when switching between virtual desktops.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopSwitchAnimation {
    #[default]
    SlideHorizontal,
    CubeRotate,
    CrossFade,
    ZoomOutIn,
    Instant,
}

impl DesktopSwitchAnimation {
    /// Returns all supported [`DesktopSwitchAnimation`] variants in cycle order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::SlideHorizontal,
            Self::CubeRotate,
            Self::CrossFade,
            Self::ZoomOutIn,
            Self::Instant,
        ]
    }

    /// Returns a human-readable UI label for this animation style.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SlideHorizontal => "Slide Horizontal",
            Self::CubeRotate => "3D Cube Rotate",
            Self::CrossFade => "Cross Fade",
            Self::ZoomOutIn => "Zoom Out / In",
            Self::Instant => "Instant",
        }
    }

    /// Returns the canonical `snake_case` identifier for IPC and config files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SlideHorizontal => "slide_horizontal",
            Self::CubeRotate => "cube_rotate",
            Self::CrossFade => "cross_fade",
            Self::ZoomOutIn => "zoom_out_in",
            Self::Instant => "instant",
        }
    }

    /// Parses a CLI or IPC animation identifier (accepts short aliases like `slide`, `cube`, `fade`, `zoom`).
    #[must_use]
    pub fn from_cli_str(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "slide" | "slide_horizontal" | "slide-horizontal" => Some(Self::SlideHorizontal),
            "cube" | "cube_rotate" | "cube-rotate" => Some(Self::CubeRotate),
            "fade" | "cross_fade" | "cross-fade" => Some(Self::CrossFade),
            "zoom" | "zoom_out_in" | "zoom-out-in" => Some(Self::ZoomOutIn),
            "instant" | "none" => Some(Self::Instant),
            _ => None,
        }
    }

    /// Cycles to the next [`DesktopSwitchAnimation`] in [`Self::all()`].
    #[must_use]
    pub fn next(self) -> Self {
        let all = Self::all();
        let idx = all.iter().position(|&v| v == self).unwrap_or(0);
        all[(idx + 1) % all.len()]
    }
}

/// Placement of a window on a specific virtual desktop and connected monitor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopWindowPlacement {
    pub window_id: u64,
    pub monitor_name: String,
    pub workspace_rect: (i32, i32, i32, i32),
    #[serde(default)]
    pub title: String,
}

impl DesktopWindowPlacement {
    /// Creates a new [`DesktopWindowPlacement`].
    #[must_use]
    pub fn new(
        window_id: u64,
        monitor_name: impl Into<String>,
        workspace_rect: (i32, i32, i32, i32),
    ) -> Self {
        Self {
            window_id,
            monitor_name: monitor_name.into(),
            workspace_rect,
            title: String::new(),
        }
    }

    /// Attaches an optional window title for UI inspection.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }
}

/// Per-frame visual transform for outgoing and incoming desktop layers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionFrameTransform {
    pub progress: f32,
    pub eased_progress: f32,
    pub outgoing_x_offset: f32,
    pub incoming_x_offset: f32,
    pub outgoing_scale: f32,
    pub incoming_scale: f32,
    pub outgoing_alpha: f32,
    pub incoming_alpha: f32,
    pub outgoing_tilt_deg: f32,
    pub incoming_tilt_deg: f32,
}

/// Active transition state interpolating between `from_desktop` and `to_desktop`.
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopTransitionState {
    pub from_desktop: u32,
    pub to_desktop: u32,
    pub animation: DesktopSwitchAnimation,
    pub duration_ms: f32,
    pub elapsed_ms: f32,
    pub progress: f32,
    pub curve: Curve,
}

impl DesktopTransitionState {
    /// Creates a new [`DesktopTransitionState`] using [`Curve::EaseOutCubic`] (or immediate completion for [`DesktopSwitchAnimation::Instant`]).
    #[must_use]
    pub fn new(
        from_desktop: u32,
        to_desktop: u32,
        animation: DesktopSwitchAnimation,
        duration_ms: f32,
    ) -> Self {
        let curve = match animation {
            DesktopSwitchAnimation::CubeRotate => Curve::EaseInOutCubic,
            DesktopSwitchAnimation::ZoomOutIn => Curve::EaseOutBack,
            _ => Curve::EaseOutCubic,
        };
        let clamped_duration = if animation == DesktopSwitchAnimation::Instant {
            0.0
        } else {
            duration_ms.max(0.0)
        };
        let initial_progress = if clamped_duration <= 0.0 { 1.0 } else { 0.0 };
        Self {
            from_desktop,
            to_desktop,
            animation,
            duration_ms: clamped_duration,
            elapsed_ms: 0.0,
            progress: initial_progress,
            curve,
        }
    }

    /// Overrides the easing [`Curve`] used for interpolation.
    #[must_use]
    pub const fn with_curve(mut self, curve: Curve) -> Self {
        self.curve = curve;
        self
    }

    /// Returns `true` if the transition has reached completion (`progress >= 1.0`).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.duration_ms <= 0.0 || self.progress >= 1.0
    }

    /// Advances the transition by `dt_ms` milliseconds and updates `progress` in `[0.0, 1.0]`.
    /// Returns `true` if `progress` advanced during this step.
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        if self.is_finished() || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        self.elapsed_ms = (self.elapsed_ms + dt_ms).min(self.duration_ms);
        self.progress = (self.elapsed_ms / self.duration_ms).clamp(0.0, 1.0);
        true
    }

    /// Sets normalized `progress` directly (clamped to `[0.0, 1.0]`), useful for deterministic preview/testing.
    pub fn set_progress(&mut self, progress: f32) {
        let p = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.progress = p;
        self.elapsed_ms = self.duration_ms * p;
    }

    /// Returns `+1.0` when switching forward (`to >= from`) or `-1.0` when switching backward.
    #[must_use]
    pub fn direction(&self) -> f32 {
        if self.to_desktop >= self.from_desktop {
            1.0
        } else {
            -1.0
        }
    }

    /// Computes the [`TransitionFrameTransform`] at the current `progress` for `viewport_width`.
    #[must_use]
    pub fn frame_transform(&self, viewport_width: f32) -> TransitionFrameTransform {
        let w = viewport_width.max(1.0);
        let dir = self.direction();
        let p = self.progress.clamp(0.0, 1.0);
        let eased = self.curve.sample(p);

        match self.animation {
            DesktopSwitchAnimation::SlideHorizontal => TransitionFrameTransform {
                progress: p,
                eased_progress: eased,
                outgoing_x_offset: -dir * eased * w,
                incoming_x_offset: dir * (1.0 - eased) * w,
                outgoing_scale: 1.0,
                incoming_scale: 1.0,
                outgoing_alpha: 1.0,
                incoming_alpha: 1.0,
                outgoing_tilt_deg: 0.0,
                incoming_tilt_deg: 0.0,
            },
            DesktopSwitchAnimation::CubeRotate => {
                let depth_dip = 0.15 * (eased.clamp(0.0, 1.0) * std::f32::consts::PI).sin();
                TransitionFrameTransform {
                    progress: p,
                    eased_progress: eased,
                    outgoing_x_offset: -dir * eased * w * 0.5,
                    incoming_x_offset: dir * (1.0 - eased) * w * 0.5,
                    outgoing_scale: (1.0 - depth_dip).clamp(0.5, 1.0),
                    incoming_scale: (1.0 - depth_dip).clamp(0.5, 1.0),
                    outgoing_alpha: (1.0 - eased * 0.65).clamp(0.0, 1.0),
                    incoming_alpha: (0.35 + eased * 0.65).clamp(0.0, 1.0),
                    outgoing_tilt_deg: -dir * eased * 90.0,
                    incoming_tilt_deg: dir * (1.0 - eased) * 90.0,
                }
            }
            DesktopSwitchAnimation::CrossFade => TransitionFrameTransform {
                progress: p,
                eased_progress: eased,
                outgoing_x_offset: 0.0,
                incoming_x_offset: 0.0,
                outgoing_scale: 1.0,
                incoming_scale: 1.0,
                outgoing_alpha: (1.0 - eased).clamp(0.0, 1.0),
                incoming_alpha: eased.clamp(0.0, 1.0),
                outgoing_tilt_deg: 0.0,
                incoming_tilt_deg: 0.0,
            },
            DesktopSwitchAnimation::ZoomOutIn => {
                let eased_clamped = eased.clamp(0.0, 1.15);
                TransitionFrameTransform {
                    progress: p,
                    eased_progress: eased,
                    outgoing_x_offset: 0.0,
                    incoming_x_offset: 0.0,
                    outgoing_scale: (1.0 - 0.20 * eased_clamped).max(0.5),
                    incoming_scale: 0.85 + 0.15 * eased,
                    outgoing_alpha: (1.0 - eased).clamp(0.0, 1.0),
                    incoming_alpha: eased.clamp(0.0, 1.0),
                    outgoing_tilt_deg: 0.0,
                    incoming_tilt_deg: 0.0,
                }
            }
            DesktopSwitchAnimation::Instant => TransitionFrameTransform {
                progress: 1.0,
                eased_progress: 1.0,
                outgoing_x_offset: 0.0,
                incoming_x_offset: 0.0,
                outgoing_scale: 1.0,
                incoming_scale: 1.0,
                outgoing_alpha: 0.0,
                incoming_alpha: 1.0,
                outgoing_tilt_deg: 0.0,
                incoming_tilt_deg: 0.0,
            },
        }
    }
}

/// Manages `1..=8` virtual desktops across all connected monitors.
#[derive(Debug, Clone)]
pub struct VirtualDesktopManager {
    desktop_count: u32,
    active_desktop: u32,
    switch_animation: DesktopSwitchAnimation,
    desktop_names: BTreeMap<u32, String>,
    placements: BTreeMap<u32, Vec<DesktopWindowPlacement>>,
    transition: Option<DesktopTransitionState>,
    transition_duration_ms: f32,
}

impl Default for VirtualDesktopManager {
    fn default() -> Self {
        Self::new(DEFAULT_VIRTUAL_DESKTOPS, DesktopSwitchAnimation::default())
    }
}

impl VirtualDesktopManager {
    /// Creates a new [`VirtualDesktopManager`] with `desktop_count` clamped to `1..=8`.
    #[must_use]
    pub fn new(desktop_count: u32, switch_animation: DesktopSwitchAnimation) -> Self {
        let count = desktop_count.clamp(MIN_VIRTUAL_DESKTOPS, MAX_VIRTUAL_DESKTOPS);
        let mut desktop_names = BTreeMap::new();
        let mut placements = BTreeMap::new();
        for id in 1..=count {
            desktop_names.insert(id, format!("Desktop {id}"));
            placements.insert(id, Vec::new());
        }
        Self {
            desktop_count: count,
            active_desktop: 1,
            switch_animation,
            desktop_names,
            placements,
            transition: None,
            transition_duration_ms: DEFAULT_TRANSITION_DURATION_MS,
        }
    }

    /// Returns the number of configured virtual desktops (`1..=8`).
    #[must_use]
    pub const fn desktop_count(&self) -> u32 {
        self.desktop_count
    }

    /// Updates the virtual desktop count (`1..=8`), migrating any out-of-range windows onto the last valid desktop.
    pub fn set_desktop_count(&mut self, count: u32) {
        let clamped = count.clamp(MIN_VIRTUAL_DESKTOPS, MAX_VIRTUAL_DESKTOPS);
        self.desktop_count = clamped;
        for id in 1..=clamped {
            self.desktop_names
                .entry(id)
                .or_insert_with(|| format!("Desktop {id}"));
            self.placements.entry(id).or_default();
        }
        let overflow_keys: Vec<u32> = self
            .placements
            .keys()
            .copied()
            .filter(|&id| id > clamped)
            .collect();
        for key in overflow_keys {
            if let Some(windows) = self.placements.remove(&key) {
                self.placements.entry(clamped).or_default().extend(windows);
            }
            self.desktop_names.remove(&key);
        }
        if self.active_desktop > clamped {
            self.active_desktop = clamped;
        }
    }

    /// Returns the currently active 1-based virtual desktop index.
    #[must_use]
    pub const fn active_desktop(&self) -> u32 {
        self.active_desktop
    }

    /// Returns the display name for `desktop` (e.g., `"Desktop 1"`).
    #[must_use]
    pub fn desktop_name(&self, desktop: u32) -> String {
        self.desktop_names
            .get(&desktop)
            .cloned()
            .unwrap_or_else(|| format!("Desktop {desktop}"))
    }

    /// Returns the active [`DesktopSwitchAnimation`].
    #[must_use]
    pub const fn switch_animation(&self) -> DesktopSwitchAnimation {
        self.switch_animation
    }

    /// Updates the active [`DesktopSwitchAnimation`].
    pub fn set_switch_animation(&mut self, animation: DesktopSwitchAnimation) {
        self.switch_animation = animation;
    }

    /// Returns the configured transition duration in milliseconds.
    #[must_use]
    pub const fn transition_duration_ms(&self) -> f32 {
        self.transition_duration_ms
    }

    /// Sets the transition duration in milliseconds.
    pub fn set_transition_duration_ms(&mut self, duration_ms: f32) {
        self.transition_duration_ms = if duration_ms.is_finite() {
            duration_ms.max(0.0)
        } else {
            DEFAULT_TRANSITION_DURATION_MS
        };
    }

    /// Returns the internal map of desktop ID -> window placements across all monitors.
    #[must_use]
    pub const fn placements(&self) -> &BTreeMap<u32, Vec<DesktopWindowPlacement>> {
        &self.placements
    }

    /// Assigns (or updates) a window placement on `desktop` (clamped to `1..=desktop_count`),
    /// removing it from any other desktop so each window belongs to a single virtual desktop group.
    pub fn assign_window(&mut self, desktop: u32, placement: DesktopWindowPlacement) {
        let target = desktop.clamp(MIN_VIRTUAL_DESKTOPS, self.desktop_count);
        let wid = placement.window_id;
        for list in self.placements.values_mut() {
            list.retain(|p| p.window_id != wid);
        }
        self.placements.entry(target).or_default().push(placement);
    }

    /// Removes a window from whichever desktop tracks it. Returns `true` if found.
    pub fn remove_window(&mut self, window_id: u64) -> bool {
        let mut removed = false;
        for list in self.placements.values_mut() {
            let before = list.len();
            list.retain(|p| p.window_id != window_id);
            if list.len() != before {
                removed = true;
            }
        }
        removed
    }

    /// Moves `window_id` to `target_desktop` (preserving its monitor and rect). Returns `true` if found.
    pub fn move_window_to_desktop(&mut self, window_id: u64, target_desktop: u32) -> bool {
        let target = target_desktop.clamp(MIN_VIRTUAL_DESKTOPS, self.desktop_count);
        let mut found: Option<DesktopWindowPlacement> = None;
        for list in self.placements.values_mut() {
            if let Some(pos) = list.iter().position(|p| p.window_id == window_id) {
                found = Some(list.remove(pos));
                break;
            }
        }
        if let Some(placement) = found {
            self.placements.entry(target).or_default().push(placement);
            true
        } else {
            false
        }
    }

    /// Returns all window placements tracked on `desktop` across all connected monitors.
    #[must_use]
    pub fn windows_on_desktop(&self, desktop: u32) -> &[DesktopWindowPlacement] {
        self.placements
            .get(&desktop)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Returns window placements on `desktop` filtered to a specific `monitor_name`.
    #[must_use]
    pub fn windows_on_desktop_monitor(
        &self,
        desktop: u32,
        monitor_name: &str,
    ) -> Vec<&DesktopWindowPlacement> {
        self.windows_on_desktop(desktop)
            .iter()
            .filter(|p| p.monitor_name == monitor_name)
            .collect()
    }

    /// Returns all window placements on the currently active desktop.
    #[must_use]
    pub fn active_windows(&self) -> &[DesktopWindowPlacement] {
        self.windows_on_desktop(self.active_desktop)
    }

    /// Returns `true` if `window_id` should be visible (on active desktop, or part of an active transition).
    #[must_use]
    pub fn is_window_visible(&self, window_id: u64) -> bool {
        if self
            .active_windows()
            .iter()
            .any(|p| p.window_id == window_id)
        {
            return true;
        }
        if let Some(ref tr) = self.transition {
            return self
                .windows_on_desktop(tr.from_desktop)
                .iter()
                .any(|p| p.window_id == window_id)
                || self
                    .windows_on_desktop(tr.to_desktop)
                    .iter()
                    .any(|p| p.window_id == window_id);
        }
        false
    }

    /// Switches to `target_desktop` (clamped to `1..=desktop_count`) and initiates a
    /// [`DesktopTransitionState`] using the configured [`DesktopSwitchAnimation`].
    /// Returns `(previous_desktop, current_desktop)`.
    pub fn switch_to(&mut self, target_desktop: u32, duration_ms: Option<f32>) -> (u32, u32) {
        let prev = self.active_desktop;
        let next = target_desktop.clamp(MIN_VIRTUAL_DESKTOPS, self.desktop_count);
        if prev == next {
            return (prev, next);
        }
        self.active_desktop = next;
        let dur = duration_ms.unwrap_or(self.transition_duration_ms);
        if self.switch_animation == DesktopSwitchAnimation::Instant || dur <= 0.0 {
            self.transition = None;
        } else {
            self.transition = Some(DesktopTransitionState::new(
                prev,
                next,
                self.switch_animation,
                dur,
            ));
        }
        (prev, next)
    }

    /// Advances any active desktop transition by `dt_ms` milliseconds.
    /// Clears the transition once finished. Returns `true` if a transition was active.
    pub fn tick_transition(&mut self, dt_ms: f32) -> bool {
        let Some(ref mut tr) = self.transition else {
            return false;
        };
        let advanced = tr.advance(dt_ms);
        if tr.is_finished() {
            self.transition = None;
        }
        advanced
    }

    /// Returns a reference to the active [`DesktopTransitionState`], if any.
    #[must_use]
    pub const fn active_transition(&self) -> Option<&DesktopTransitionState> {
        self.transition.as_ref()
    }

    /// Computes the current [`TransitionFrameTransform`] for `viewport_width`, if transitioning.
    #[must_use]
    pub fn current_frame_transform(&self, viewport_width: f32) -> Option<TransitionFrameTransform> {
        self.transition
            .as_ref()
            .map(|tr| tr.frame_transform(viewport_width))
    }
}

/// Renders a visual preview frame of `animation` at `progress` (`0.0..=1.0`) using
/// [`VectorThemeRenderer`] and [`TextEngine`], strictly respecting `ctx.scale_factor` and `manifest`.
pub fn render_transition_preview(
    manifest: &ThemeManifest,
    text_engine: &mut TextEngine,
    ctx: &RenderContext,
    animation: DesktopSwitchAnimation,
    from_desktop: u32,
    to_desktop: u32,
    progress: f32,
) -> Result<Pixmap, ThemeError> {
    let renderer = VectorThemeRenderer::new(manifest.clone());
    let w = ctx.physical_width.max(1);
    let h = ctx.physical_height.max(1);
    let s = ctx.scale_factor.max(0.5);

    let bg_rect = RenderRect {
        x: 0,
        y: 0,
        width: w,
        height: h,
    };
    let mut canvas = renderer.render_surface_to_pixmap(ctx, SemanticSurface::Panel, bg_rect)?;

    let mut state = DesktopTransitionState::new(from_desktop, to_desktop, animation, 280.0);
    state.set_progress(progress);
    let tf = state.frame_transform(w as f32 * 0.72);

    let accent = parse_hex_color(&manifest.colors.accent)?;
    let border = parse_hex_color(&manifest.colors.border)?;
    let text_rgba = hex_to_rgba_bytes(&manifest.colors.text)?;
    let muted_rgba = hex_to_rgba_bytes(&manifest.colors.text_muted)?;

    let card_base_w = (w as f32 * 0.44).max(32.0);
    let card_base_h = (h as f32 * 0.56).max(24.0);
    let center_x = w as f32 * 0.5;
    let center_y = h as f32 * 0.52;

    let label_style = TextStyle::from_manifest(manifest).with_size_multiplier(0.85);
    let title_style = TextStyle::from_manifest(manifest).with_size_multiplier(0.9);

    // Header label showing animation name & progress
    let header_text = format!("{} ({:.0}%)", animation.label(), tf.progress * 100.0);
    let header_raster =
        text_engine.rasterize_text_with_style(&header_text, &title_style, s, text_rgba);
    blit_rgba_clipped(
        &mut canvas,
        &header_raster.pixels,
        header_raster.width,
        header_raster.height,
        (8.0 * s).round() as i32,
        (4.0 * s).round() as i32,
    );

    // Draw outgoing desktop card
    if tf.outgoing_alpha > 0.02 {
        let ow =
            (card_base_w * tf.outgoing_scale * (1.0 - (tf.outgoing_tilt_deg.abs() / 180.0) * 0.35))
                .max(12.0);
        let oh = (card_base_h * tf.outgoing_scale).max(12.0);
        let ox = center_x + tf.outgoing_x_offset * 0.45 - ow * 0.5;
        let oy = center_y - oh * 0.5 + (6.0 * s);
        draw_preview_card(
            &mut canvas,
            &renderer,
            ctx,
            ox,
            oy,
            ow,
            oh,
            border,
            tf.outgoing_alpha,
            s,
        )?;
        let out_lbl = format!("D{from_desktop}");
        let out_r = text_engine.rasterize_text_with_style(&out_lbl, &label_style, s, muted_rgba);
        blit_rgba_clipped(
            &mut canvas,
            &out_r.pixels,
            out_r.width,
            out_r.height,
            (ox + (ow - out_r.width as f32) * 0.5).round() as i32,
            (oy + (oh - out_r.height as f32) * 0.5).round() as i32,
        );
    }

    // Draw incoming desktop card
    if tf.incoming_alpha > 0.02 {
        let iw =
            (card_base_w * tf.incoming_scale * (1.0 - (tf.incoming_tilt_deg.abs() / 180.0) * 0.35))
                .max(12.0);
        let ih = (card_base_h * tf.incoming_scale).max(12.0);
        let ix = center_x + tf.incoming_x_offset * 0.45 - iw * 0.5;
        let iy = center_y - ih * 0.5 + (6.0 * s);
        draw_preview_card(
            &mut canvas,
            &renderer,
            ctx,
            ix,
            iy,
            iw,
            ih,
            accent,
            tf.incoming_alpha,
            s,
        )?;
        let in_lbl = format!("D{to_desktop}");
        let in_r = text_engine.rasterize_text_with_style(&in_lbl, &label_style, s, text_rgba);
        blit_rgba_clipped(
            &mut canvas,
            &in_r.pixels,
            in_r.width,
            in_r.height,
            (ix + (iw - in_r.width as f32) * 0.5).round() as i32,
            (iy + (ih - in_r.height as f32) * 0.5).round() as i32,
        );
    }

    Ok(canvas)
}

#[allow(clippy::too_many_arguments)]
fn draw_preview_card(
    canvas: &mut Pixmap,
    renderer: &VectorThemeRenderer,
    ctx: &RenderContext,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    outline: Color,
    alpha: f32,
    scale_factor: f32,
) -> Result<(), ThemeError> {
    let rect = RenderRect {
        x: x.round() as i32,
        y: y.round() as i32,
        width: w.round().max(1.0) as u32,
        height: h.round().max(1.0) as u32,
    };
    let card_px = renderer.render_surface_to_pixmap(ctx, SemanticSurface::Card, rect)?;
    let paint = PixmapPaint {
        opacity: alpha.clamp(0.0, 1.0),
        ..PixmapPaint::default()
    };
    canvas.draw_pixmap(
        rect.x,
        rect.y,
        card_px.as_ref(),
        &paint,
        Transform::identity(),
        None,
    );

    if let Some(sk_rect) = Rect::from_xywh(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    ) {
        let mut pb = PathBuilder::new();
        pb.push_rect(sk_rect);
        if let Some(path) = pb.finish() {
            let mut stroke_paint = Paint::default();
            let c = Color::from_rgba(
                outline.red(),
                outline.green(),
                outline.blue(),
                (outline.alpha() * alpha).clamp(0.0, 1.0),
            )
            .unwrap_or(outline);
            stroke_paint.set_color(c);
            stroke_paint.anti_alias = true;
            let stroke = Stroke {
                width: (1.5 * scale_factor).max(1.0),
                ..Stroke::default()
            };
            canvas.stroke_path(&path, &stroke_paint, &stroke, Transform::identity(), None);
        }
    }
    Ok(())
}

fn hex_to_rgba_bytes(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round() as u8,
        (c.green() * 255.0).round() as u8,
        (c.blue() * 255.0).round() as u8,
        (c.alpha() * 255.0).round() as u8,
    ])
}

fn blit_rgba_clipped(
    canvas: &mut Pixmap,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    if src_w == 0 || src_h == 0 || src.len() < (src_w * src_h * 4) as usize {
        return;
    }
    let cw_u32 = canvas.width();
    let cw = cw_u32 as i32;
    let ch = canvas.height() as i32;
    let dst = canvas.data_mut();

    for sy in 0..src_h as i32 {
        let dy = dst_y + sy;
        if dy < 0 || dy >= ch {
            continue;
        }
        for sx in 0..src_w as i32 {
            let dx = dst_x + sx;
            if dx < 0 || dx >= cw {
                continue;
            }
            let si = ((sy as u32 * src_w + sx as u32) * 4) as usize;
            let sa = src[si + 3] as f32 / 255.0;
            if sa <= 0.0 {
                continue;
            }
            let di = ((dy as u32 * cw_u32 + dx as u32) * 4) as usize;
            let inv = 1.0 - sa;
            dst[di] = (src[si] as f32 * sa + dst[di] as f32 * inv).round() as u8;
            dst[di + 1] = (src[si + 1] as f32 * sa + dst[di + 1] as f32 * inv).round() as u8;
            dst[di + 2] = (src[si + 2] as f32 * sa + dst[di + 2] as f32 * inv).round() as u8;
            dst[di + 3] = (sa * 255.0 + dst[di + 3] as f32 * inv).min(255.0).round() as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn per_desktop_window_groups_across_multiple_monitors() {
        let mut mgr = VirtualDesktopManager::new(4, DesktopSwitchAnimation::SlideHorizontal);
        assert_eq!(mgr.desktop_count(), 4);
        assert_eq!(mgr.active_desktop(), 1);
        assert_eq!(mgr.desktop_name(1), "Desktop 1");
        assert_eq!(mgr.desktop_name(4), "Desktop 4");

        // Desktop 1: window 101 on eDP-1, window 102 on DP-1
        mgr.assign_window(
            1,
            DesktopWindowPlacement::new(101, "eDP-1", (0, 0, 960, 1080)).with_title("Konsole"),
        );
        mgr.assign_window(
            1,
            DesktopWindowPlacement::new(102, "DP-1", (1920, 0, 1280, 1440)).with_title("Kate"),
        );

        // Desktop 2: window 201 on eDP-1, window 202 on DP-1
        mgr.assign_window(
            2,
            DesktopWindowPlacement::new(201, "eDP-1", (0, 0, 1920, 1080)).with_title("KWrite"),
        );
        mgr.assign_window(
            2,
            DesktopWindowPlacement::new(202, "DP-1", (1920, 0, 2560, 1440)).with_title("Amarok"),
        );

        assert_eq!(mgr.windows_on_desktop(1).len(), 2);
        assert_eq!(mgr.windows_on_desktop_monitor(1, "eDP-1").len(), 1);
        assert_eq!(mgr.windows_on_desktop_monitor(1, "DP-1").len(), 1);

        assert!(mgr.is_window_visible(101));
        assert!(mgr.is_window_visible(102));
        assert!(!mgr.is_window_visible(201));
        assert!(!mgr.is_window_visible(202));

        // Switch Desktop 1 -> Desktop 2 with Instant so transition is complete
        mgr.set_switch_animation(DesktopSwitchAnimation::Instant);
        let (prev, curr) = mgr.switch_to(2, None);
        assert_eq!((prev, curr), (1, 2));
        assert_eq!(mgr.active_desktop(), 2);

        // Desktop 1 windows are isolated from Desktop 2 across all monitors
        assert!(!mgr.is_window_visible(101));
        assert!(!mgr.is_window_visible(102));
        assert!(mgr.is_window_visible(201));
        assert!(mgr.is_window_visible(202));
        assert_eq!(mgr.windows_on_desktop_monitor(2, "DP-1")[0].window_id, 202);

        // Moving window 201 to Desktop 3 removes it from Desktop 2
        assert!(mgr.move_window_to_desktop(201, 3));
        assert_eq!(mgr.windows_on_desktop(2).len(), 1);
        assert_eq!(mgr.windows_on_desktop(3).len(), 1);
    }

    #[test]
    fn all_five_animation_math_curves_at_0_05_1() {
        let viewport_w = 1920.0;

        for &anim in DesktopSwitchAnimation::all() {
            let mut tr = DesktopTransitionState::new(1, 2, anim, 300.0);

            // t = 0.0
            tr.set_progress(0.0);
            let f0 = tr.frame_transform(viewport_w);
            // t = 0.5
            tr.set_progress(0.5);
            let f_mid = tr.frame_transform(viewport_w);
            // t = 1.0
            tr.set_progress(1.0);
            let f1 = tr.frame_transform(viewport_w);

            match anim {
                DesktopSwitchAnimation::SlideHorizontal => {
                    assert!((f0.outgoing_x_offset - 0.0).abs() < 1e-3);
                    assert!((f0.incoming_x_offset - viewport_w).abs() < 1e-3);
                    assert!(f_mid.outgoing_x_offset < 0.0 && f_mid.outgoing_x_offset > -viewport_w);
                    assert!(f_mid.incoming_x_offset > 0.0 && f_mid.incoming_x_offset < viewport_w);
                    assert!((f1.outgoing_x_offset + viewport_w).abs() < 1e-3);
                    assert!((f1.incoming_x_offset - 0.0).abs() < 1e-3);
                }
                DesktopSwitchAnimation::CubeRotate => {
                    assert!((f0.outgoing_tilt_deg - 0.0).abs() < 1e-3);
                    assert!((f0.incoming_tilt_deg - 90.0).abs() < 1e-3);
                    assert!(f_mid.outgoing_tilt_deg < 0.0 && f_mid.outgoing_tilt_deg > -90.0);
                    assert!(f_mid.incoming_tilt_deg > 0.0 && f_mid.incoming_tilt_deg < 90.0);
                    assert!(f_mid.outgoing_scale < 1.0);
                    assert!((f1.outgoing_tilt_deg + 90.0).abs() < 1e-3);
                    assert!((f1.incoming_tilt_deg - 0.0).abs() < 1e-3);
                }
                DesktopSwitchAnimation::CrossFade => {
                    assert!((f0.outgoing_alpha - 1.0).abs() < 1e-3);
                    assert!((f0.incoming_alpha - 0.0).abs() < 1e-3);
                    assert!(f_mid.outgoing_alpha > 0.0 && f_mid.outgoing_alpha < 1.0);
                    assert!(f_mid.incoming_alpha > 0.0 && f_mid.incoming_alpha < 1.0);
                    assert!((f1.outgoing_alpha - 0.0).abs() < 1e-3);
                    assert!((f1.incoming_alpha - 1.0).abs() < 1e-3);
                }
                DesktopSwitchAnimation::ZoomOutIn => {
                    assert!((f0.outgoing_scale - 1.0).abs() < 1e-3);
                    assert!((f0.incoming_scale - 0.85).abs() < 1e-3);
                    assert!(f_mid.outgoing_scale < 1.0);
                    assert!(f_mid.incoming_scale > 0.85);
                    assert!(f1.outgoing_scale < 0.85);
                    assert!((f1.incoming_scale - 1.0).abs() < 1e-3);
                }
                DesktopSwitchAnimation::Instant => {
                    assert!((f0.incoming_alpha - 1.0).abs() < 1e-3);
                    assert!((f_mid.incoming_alpha - 1.0).abs() < 1e-3);
                    assert!((f1.incoming_alpha - 1.0).abs() < 1e-3);
                    assert!((f1.outgoing_alpha - 0.0).abs() < 1e-3);
                }
            }
        }
    }

    #[test]
    fn transition_ticks_and_completes() {
        let mut mgr = VirtualDesktopManager::new(4, DesktopSwitchAnimation::CubeRotate);
        let (prev, curr) = mgr.switch_to(3, Some(200.0));
        assert_eq!((prev, curr), (1, 3));
        assert!(mgr.active_transition().is_some());

        assert!(mgr.tick_transition(100.0));
        let mid = mgr.current_frame_transform(1920.0).unwrap();
        assert!((mid.progress - 0.5).abs() < 1e-3);

        assert!(mgr.tick_transition(100.0));
        assert!(mgr.active_transition().is_none());
    }

    #[test]
    fn render_transition_preview_at_1x_and_15x() {
        let manifest = ThemeManifest::plastik_2026();
        let mut text_engine = TextEngine::from_manifest(&manifest);

        for &scale in &[1.0_f32, 1.5_f32] {
            let ctx = RenderContext {
                physical_width: (260.0 * scale).round() as u32,
                physical_height: (110.0 * scale).round() as u32,
                scale_factor: scale,
            };
            for &anim in DesktopSwitchAnimation::all() {
                let px =
                    render_transition_preview(&manifest, &mut text_engine, &ctx, anim, 1, 2, 0.5)
                        .expect("render transition preview");
                assert_eq!(px.width(), ctx.physical_width);
                assert_eq!(px.height(), ctx.physical_height);
            }
        }
    }
}
