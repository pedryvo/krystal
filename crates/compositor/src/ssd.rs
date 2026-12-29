//! Server-Side Decorations (SSD), hit-testing, and fractional HiDPI scaling contract
//! for the `kde35-rs` Wayland compositor.
//!
//! This module is intentionally self-contained so it can be integrated directly into
//! `state.rs` when wiring `xdg-decoration-unstable-v1`, `wp-fractional-scale-v1`,
//! and `wp-viewporter` handlers.
//!
//! All geometry metrics (titlebar height, border width, padding, button sizes, and
//! button layout) are sourced from [`theme_engine::ThemeManifest`] and snapped to
//! physical pixels via [`theme_engine::RenderContext`].

use theme_engine::{RenderContext, RenderRect, ScaledMetrics, ThemeManifest, WindowButtonLayout};

/// Denominator used by `wp-fractional-scale-v1` (`preferred_scale` is in units of `1/120`).
pub const WP_FRACTIONAL_SCALE_DENOMINATOR: u32 = 120;

/// Decoration mode corresponding to `zxdg_toplevel_decoration_v1::mode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecorationMode {
    /// Client draws its own decorations (CSD).
    ClientSide,
    /// Compositor draws server-side decorations (SSD).
    #[default]
    ServerSide,
}

/// Compositor policy for negotiating `xdg-decoration-unstable-v1` modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DecorationPolicy {
    /// Always configure `DecorationMode::ServerSide` regardless of client preference.
    ForceServerSide,
    /// Prefer `DecorationMode::ServerSide` (default for `None` or `ServerSide` requests);
    /// only allow `ClientSide` if explicitly requested by the client.
    #[default]
    PreferServerSide,
}

/// Per-toplevel `xdg-decoration-unstable-v1` negotiation state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DecorationState {
    pub policy: DecorationPolicy,
    pub client_requested: Option<DecorationMode>,
    pub configured_mode: DecorationMode,
    pub fullscreen: bool,
}

impl Default for DecorationState {
    fn default() -> Self {
        Self::new(DecorationPolicy::default())
    }
}

impl DecorationState {
    /// Creates a new decoration state, defaulting to `DecorationMode::ServerSide`.
    pub fn new(policy: DecorationPolicy) -> Self {
        Self {
            policy,
            client_requested: None,
            configured_mode: DecorationMode::ServerSide,
            fullscreen: false,
        }
    }

    /// Negotiates the configured mode for a client `set_mode` / `unset_mode` request.
    pub fn negotiate(&mut self, client_requested: Option<DecorationMode>) -> DecorationMode {
        self.client_requested = client_requested;
        self.configured_mode = match self.policy {
            DecorationPolicy::ForceServerSide => DecorationMode::ServerSide,
            DecorationPolicy::PreferServerSide => match client_requested {
                Some(DecorationMode::ClientSide) => DecorationMode::ClientSide,
                Some(DecorationMode::ServerSide) | None => DecorationMode::ServerSide,
            },
        };
        self.configured_mode
    }

    /// Updates fullscreen state (SSD chrome is suppressed while fullscreen).
    pub fn set_fullscreen(&mut self, fullscreen: bool) {
        self.fullscreen = fullscreen;
    }

    /// Returns `true` when the compositor should render and hit-test SSD chrome.
    pub fn is_ssd_active(&self) -> bool {
        self.configured_mode == DecorationMode::ServerSide && !self.fullscreen
    }
}

/// Fractional HiDPI scale factor following `wp-fractional-scale-v1` (`1/120` increments).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FractionalScale {
    numerator: u32,
}

impl Default for FractionalScale {
    fn default() -> Self {
        Self {
            numerator: WP_FRACTIONAL_SCALE_DENOMINATOR,
        }
    }
}

impl FractionalScale {
    /// Creates a `FractionalScale` from a `wp-fractional-scale-v1` `1/120` integer.
    /// Non-positive values are sanitized to `120` (`1.0x`).
    pub fn from_wp_fractional(scale_120: u32) -> Self {
        let numerator = if scale_120 == 0 {
            WP_FRACTIONAL_SCALE_DENOMINATOR
        } else {
            scale_120
        };
        Self { numerator }
    }

    /// Creates a `FractionalScale` from a floating-point scale factor (e.g. `1.0`, `1.5`, `2.0`).
    /// Non-finite or non-positive values are sanitized to `1.0x`.
    pub fn from_f32(scale: f32) -> Self {
        if !scale.is_finite() || scale <= 0.0 {
            return Self::default();
        }
        let numerator = (scale * WP_FRACTIONAL_SCALE_DENOMINATOR as f32)
            .round()
            .max(1.0) as u32;
        Self { numerator }
    }

    /// Returns the raw `wp-fractional-scale-v1` numerator (in `1/120` units).
    pub fn to_wp_fractional(self) -> u32 {
        self.numerator
    }

    /// Returns the floating-point scale factor (`numerator / 120.0`).
    pub fn as_f32(self) -> f32 {
        self.numerator as f32 / WP_FRACTIONAL_SCALE_DENOMINATOR as f32
    }

    /// Converts a logical pixel dimension into a physical pixel dimension, rounded to the
    /// nearest integer (minimum `1` when `logical > 0`).
    pub fn scale_logical_size(self, logical: u32) -> u32 {
        if logical == 0 {
            return 0;
        }
        ((u64::from(logical) * u64::from(self.numerator)
            + u64::from(WP_FRACTIONAL_SCALE_DENOMINATOR / 2))
            / u64::from(WP_FRACTIONAL_SCALE_DENOMINATOR))
        .max(1) as u32
    }

    /// Builds a [`theme_engine::RenderContext`] for the given physical surface dimensions.
    pub fn to_render_context(self, physical_width: u32, physical_height: u32) -> RenderContext {
        RenderContext::new(self.as_f32(), physical_width, physical_height)
    }
}

/// `wp-viewporter` source and destination geometry for a fractionally-scaled surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewportSpec {
    pub src_x: f64,
    pub src_y: f64,
    pub src_width: f64,
    pub src_height: f64,
    pub dst_width: i32,
    pub dst_height: i32,
}

impl ViewportSpec {
    /// Computes the `wp-viewporter` source/destination spec from logical surface dimensions
    /// and a [`FractionalScale`].
    pub fn from_logical_size(logical_width: u32, logical_height: u32, scale: FractionalScale) -> Self {
        let physical_w = scale.scale_logical_size(logical_width);
        let physical_h = scale.scale_logical_size(logical_height);
        Self {
            src_x: 0.0,
            src_y: 0.0,
            src_width: f64::from(physical_w),
            src_height: f64::from(physical_h),
            dst_width: logical_width.min(i32::MAX as u32) as i32,
            dst_height: logical_height.min(i32::MAX as u32) as i32,
        }
    }
}

/// Window resize edge or corner for SSD hit-testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Result of hit-testing a physical point against a decorated window's SSD geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SsdHitTarget {
    Titlebar,
    CloseButton,
    MaximizeButton,
    MinimizeButton,
    ResizeEdge(ResizeEdge),
    ClientArea,
}

/// Physical-pixel geometry for a server-side decorated window.
///
/// All coordinates are in physical pixels relative to the decorated window frame's
/// top-left corner `(0, 0)` (or offset by `frame_rect.x`, `frame_rect.y`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SsdGeometry {
    pub scale: FractionalScale,
    pub button_layout: WindowButtonLayout,
    pub scaled_metrics: ScaledMetrics,
    /// Outer decorated frame bounds in physical pixels.
    pub frame_rect: RenderRect,
    /// Client surface bounds inside the frame in physical pixels.
    pub client_rect: RenderRect,
    /// Titlebar strip bounds in physical pixels.
    pub titlebar_rect: RenderRect,
    /// Remaining title text bounds inside the titlebar (excluding buttons and margins).
    pub title_text_rect: RenderRect,
    /// Close button hitbox in physical pixels.
    pub close_button: RenderRect,
    /// Maximize/restore button hitbox in physical pixels.
    pub maximize_button: RenderRect,
    /// Minimize button hitbox in physical pixels.
    pub minimize_button: RenderRect,
    /// Snapped physical border thickness.
    pub border_width: u32,
    /// Snapped physical resize grab thickness along outer edges.
    pub resize_grab_width: u32,
}

impl SsdGeometry {
    /// Computes physical SSD geometry from a [`ThemeManifest`], [`FractionalScale`],
    /// and the client's logical dimensions.
    ///
    /// Titlebar height, border width, padding, and button hitboxes are snapped to
    /// integer physical pixels via [`theme_engine::RenderContext`].
    pub fn from_manifest(
        manifest: &ThemeManifest,
        scale: FractionalScale,
        logical_client_width: u32,
        logical_client_height: u32,
    ) -> Self {
        let client_w = scale.scale_logical_size(logical_client_width.max(1));
        let client_h = scale.scale_logical_size(logical_client_height.max(1));

        // Temporary context to snap theme metrics to physical pixels.
        let metric_ctx = scale.to_render_context(client_w, client_h);
        let scaled_metrics = ScaledMetrics::from_manifest(manifest, &metric_ctx);

        let border_width = metric_ctx
            .scale_px_rounded(manifest.metrics.border_width)
            .max(1);
        let titlebar_height = metric_ctx
            .scale_px_rounded(manifest.metrics.titlebar_height)
            .max(1);
        let padding = metric_ctx.scale_px_rounded(manifest.metrics.padding);
        let resize_grab_width = metric_ctx
            .scale_px_rounded(manifest.metrics.padding * 0.5)
            .max(border_width);

        let frame_w = client_w.saturating_add(border_width.saturating_mul(2));
        let frame_h = client_h
            .saturating_add(titlebar_height)
            .saturating_add(border_width.saturating_mul(2));

        let frame_rect = RenderRect {
            x: 0,
            y: 0,
            width: frame_w,
            height: frame_h,
        };

        let titlebar_rect = RenderRect {
            x: border_width as i32,
            y: border_width as i32,
            width: client_w,
            height: titlebar_height,
        };

        let client_rect = RenderRect {
            x: border_width as i32,
            y: (border_width + titlebar_height) as i32,
            width: client_w,
            height: client_h,
        };

        // Button hitbox dimensions snapped from theme icon_sizes.small and clamped to titlebar.
        let button_size = metric_ctx
            .scale_px_rounded(manifest.metrics.icon_sizes.small)
            .clamp(1, titlebar_height);
        let button_gap = metric_ctx
            .scale_px_rounded(manifest.metrics.padding * 0.5)
            .max(1);
        let outer_margin = padding;
        let button_y = titlebar_rect.y + ((titlebar_height - button_size) / 2) as i32;

        let make_btn = |x: i32| RenderRect {
            x,
            y: button_y,
            width: button_size,
            height: button_size,
        };

        let step = (button_size + button_gap) as i32;
        let (close_button, minimize_button, maximize_button, title_text_rect) =
            match manifest.window_button_layout {
                WindowButtonLayout::Left => {
                    // Aqua traffic lights: Close (red), Minimize (yellow), Maximize (green).
                    let start_x = titlebar_rect.x + outer_margin as i32;
                    let close = make_btn(start_x);
                    let minimize = make_btn(start_x + step);
                    let maximize = make_btn(start_x + step * 2);

                    let text_start_x = maximize.x + button_size as i32 + outer_margin as i32;
                    let text_end_x = titlebar_rect.x + titlebar_rect.width as i32 - outer_margin as i32;
                    let text_rect = RenderRect {
                        x: text_start_x,
                        y: titlebar_rect.y,
                        width: (text_end_x - text_start_x).max(0) as u32,
                        height: titlebar_height,
                    };
                    (close, minimize, maximize, text_rect)
                }
                WindowButtonLayout::Right => {
                    // Classic KDE Plastik / Liquid / Aero: Minimize, Maximize, Close.
                    let right_edge = titlebar_rect.x + titlebar_rect.width as i32 - outer_margin as i32;
                    let close_x = right_edge - button_size as i32;
                    let maximize_x = close_x - step;
                    let minimize_x = maximize_x - step;

                    let minimize = make_btn(minimize_x);
                    let maximize = make_btn(maximize_x);
                    let close = make_btn(close_x);

                    let text_start_x = titlebar_rect.x + outer_margin as i32;
                    let text_end_x = minimize.x - outer_margin as i32;
                    let text_rect = RenderRect {
                        x: text_start_x,
                        y: titlebar_rect.y,
                        width: (text_end_x - text_start_x).max(0) as u32,
                        height: titlebar_height,
                    };
                    (close, minimize, maximize, text_rect)
                }
            };

        Self {
            scale,
            button_layout: manifest.window_button_layout,
            scaled_metrics,
            frame_rect,
            client_rect,
            titlebar_rect,
            title_text_rect,
            close_button,
            maximize_button,
            minimize_button,
            border_width,
            resize_grab_width,
        }
    }

    /// Hit-tests a physical-pixel coordinate `(px, py)` relative to `frame_rect`'s origin.
    ///
    /// Priority order:
    /// 1. Bounds check against `frame_rect` (returns `None` if outside).
    /// 2. Titlebar control buttons (`CloseButton`, `MaximizeButton`, `MinimizeButton`).
    /// 3. Outer resize edges/corners (`ResizeEdge`).
    /// 4. `Titlebar`.
    /// 5. `ClientArea`.
    pub fn hit_test(&self, px: i32, py: i32) -> Option<SsdHitTarget> {
        if !rect_contains(&self.frame_rect, px, py) {
            return None;
        }

        // 1. Control buttons always take priority over titlebar and resize edges.
        if rect_contains(&self.close_button, px, py) {
            return Some(SsdHitTarget::CloseButton);
        }
        if rect_contains(&self.maximize_button, px, py) {
            return Some(SsdHitTarget::MaximizeButton);
        }
        if rect_contains(&self.minimize_button, px, py) {
            return Some(SsdHitTarget::MinimizeButton);
        }

        // 2. Outer resize corners and edges.
        if let Some(edge) = self.hit_test_resize_edge(px, py) {
            return Some(SsdHitTarget::ResizeEdge(edge));
        }

        // 3. Titlebar drag region.
        if rect_contains(&self.titlebar_rect, px, py) {
            return Some(SsdHitTarget::Titlebar);
        }

        // 4. Client surface.
        if rect_contains(&self.client_rect, px, py) {
            return Some(SsdHitTarget::ClientArea);
        }

        None
    }

    fn hit_test_resize_edge(&self, px: i32, py: i32) -> Option<ResizeEdge> {
        let grab = self.resize_grab_width as i32;
        let left = self.frame_rect.x;
        let top = self.frame_rect.y;
        let right = self.frame_rect.x + self.frame_rect.width as i32;
        let bottom = self.frame_rect.y + self.frame_rect.height as i32;

        let on_left = px < left + grab;
        let on_right = px >= right - grab;
        let on_top = py < top + grab;
        let on_bottom = py >= bottom - grab;

        match (on_left, on_right, on_top, on_bottom) {
            (true, _, true, _) => Some(ResizeEdge::TopLeft),
            (_, true, true, _) => Some(ResizeEdge::TopRight),
            (true, _, _, true) => Some(ResizeEdge::BottomLeft),
            (_, true, _, true) => Some(ResizeEdge::BottomRight),
            (_, _, true, _) => Some(ResizeEdge::Top),
            (_, _, _, true) => Some(ResizeEdge::Bottom),
            (true, _, _, _) => Some(ResizeEdge::Left),
            (_, true, _, _) => Some(ResizeEdge::Right),
            _ => None,
        }
    }
}

fn rect_contains(rect: &RenderRect, px: i32, py: i32) -> bool {
    let x2 = rect.x.saturating_add(rect.width as i32);
    let y2 = rect.y.saturating_add(rect.height as i32);
    px >= rect.x && px < x2 && py >= rect.y && py < y2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect_center(rect: &RenderRect) -> (i32, i32) {
        (
            rect.x + (rect.width / 2) as i32,
            rect.y + (rect.height / 2) as i32,
        )
    }

    #[test]
    fn xdg_decoration_prefers_server_side() {
        let mut state = DecorationState::default();
        assert_eq!(state.configured_mode, DecorationMode::ServerSide);
        assert!(state.is_ssd_active());

        // Client with no preference receives ServerSide.
        assert_eq!(state.negotiate(None), DecorationMode::ServerSide);
        assert!(state.is_ssd_active());

        // Client requesting ServerSide receives ServerSide.
        assert_eq!(
            state.negotiate(Some(DecorationMode::ServerSide)),
            DecorationMode::ServerSide
        );

        // Fullscreen suppresses SSD chrome without losing ServerSide mode.
        state.set_fullscreen(true);
        assert!(!state.is_ssd_active());
        state.set_fullscreen(false);
        assert!(state.is_ssd_active());

        // ForceServerSide overrides ClientSide requests.
        let mut forced = DecorationState::new(DecorationPolicy::ForceServerSide);
        assert_eq!(
            forced.negotiate(Some(DecorationMode::ClientSide)),
            DecorationMode::ServerSide
        );
    }

    #[test]
    fn fractional_scale_and_viewporter_contract() {
        let s1 = FractionalScale::from_f32(1.0);
        assert_eq!(s1.to_wp_fractional(), 120);
        assert_eq!(s1.scale_logical_size(800), 800);

        let s15 = FractionalScale::from_wp_fractional(180);
        assert!((s15.as_f32() - 1.5).abs() < f32::EPSILON);
        assert_eq!(s15.scale_logical_size(800), 1200);

        let s2 = FractionalScale::from_f32(2.0);
        assert_eq!(s2.to_wp_fractional(), 240);
        assert_eq!(s2.scale_logical_size(800), 1600);

        let vp = ViewportSpec::from_logical_size(800, 600, s15);
        assert_eq!(vp.src_width, 1200.0);
        assert_eq!(vp.src_height, 900.0);
        assert_eq!(vp.dst_width, 800);
        assert_eq!(vp.dst_height, 600);

        // Invalid scales sanitize to 1.0x.
        assert_eq!(FractionalScale::from_wp_fractional(0).to_wp_fractional(), 120);
        assert_eq!(FractionalScale::from_f32(-1.5).to_wp_fractional(), 120);
    }

    #[test]
    fn hit_testing_right_layout_across_scales() {
        let manifest = ThemeManifest::plastik_2026();
        assert_eq!(manifest.window_button_layout, WindowButtonLayout::Right);

        for (scale_f32, expected_titlebar_h, expected_btn_size) in
            [(1.0_f32, 28_u32, 16_u32), (1.5, 42, 24), (2.0, 56, 32)]
        {
            let scale = FractionalScale::from_f32(scale_f32);
            let geom = SsdGeometry::from_manifest(&manifest, scale, 800, 600);

            assert_eq!(geom.titlebar_rect.height, expected_titlebar_h);
            assert_eq!(geom.close_button.width, expected_btn_size);
            assert_eq!(geom.close_button.height, expected_btn_size);

            // Right layout order: Minimize < Maximize < Close from left to right.
            assert!(geom.minimize_button.x < geom.maximize_button.x);
            assert!(geom.maximize_button.x < geom.close_button.x);

            // Hit-test each button center.
            let (cx, cy) = rect_center(&geom.close_button);
            assert_eq!(geom.hit_test(cx, cy), Some(SsdHitTarget::CloseButton));

            let (mx, my) = rect_center(&geom.maximize_button);
            assert_eq!(geom.hit_test(mx, my), Some(SsdHitTarget::MaximizeButton));

            let (nx, ny) = rect_center(&geom.minimize_button);
            assert_eq!(geom.hit_test(nx, ny), Some(SsdHitTarget::MinimizeButton));

            // Hit-test titlebar text area.
            let (tx, ty) = rect_center(&geom.title_text_rect);
            assert_eq!(geom.hit_test(tx, ty), Some(SsdHitTarget::Titlebar));

            // Hit-test client area.
            let (kx, ky) = rect_center(&geom.client_rect);
            assert_eq!(geom.hit_test(kx, ky), Some(SsdHitTarget::ClientArea));

            // Hit-test resize edges and corners.
            assert_eq!(
                geom.hit_test(0, 0),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::TopLeft))
            );
            assert_eq!(
                geom.hit_test(geom.frame_rect.width as i32 - 1, 0),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::TopRight))
            );
            assert_eq!(
                geom.hit_test(0, geom.frame_rect.height as i32 - 1),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::BottomLeft))
            );
            assert_eq!(
                geom.hit_test(
                    geom.frame_rect.width as i32 - 1,
                    geom.frame_rect.height as i32 - 1
                ),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::BottomRight))
            );
            assert_eq!(
                geom.hit_test(geom.frame_rect.width as i32 / 2, 0),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::Top))
            );
            assert_eq!(
                geom.hit_test(
                    geom.frame_rect.width as i32 / 2,
                    geom.frame_rect.height as i32 - 1
                ),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::Bottom))
            );
            assert_eq!(
                geom.hit_test(0, geom.frame_rect.height as i32 / 2),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::Left))
            );
            assert_eq!(
                geom.hit_test(
                    geom.frame_rect.width as i32 - 1,
                    geom.frame_rect.height as i32 / 2
                ),
                Some(SsdHitTarget::ResizeEdge(ResizeEdge::Right))
            );

            // Outside bounds returns None.
            assert_eq!(geom.hit_test(-1, 10), None);
            assert_eq!(geom.hit_test(geom.frame_rect.width as i32, 10), None);
        }
    }

    #[test]
    fn hit_testing_left_layout_across_scales() {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.window_button_layout = WindowButtonLayout::Left;

        for (scale_f32, expected_titlebar_h, expected_btn_size) in
            [(1.0_f32, 28_u32, 16_u32), (1.5, 42, 24), (2.0, 56, 32)]
        {
            let scale = FractionalScale::from_f32(scale_f32);
            let geom = SsdGeometry::from_manifest(&manifest, scale, 800, 600);

            assert_eq!(geom.titlebar_rect.height, expected_titlebar_h);
            assert_eq!(geom.close_button.width, expected_btn_size);

            // Left layout (Aqua traffic lights): Close < Minimize < Maximize from left to right.
            assert!(geom.close_button.x < geom.minimize_button.x);
            assert!(geom.minimize_button.x < geom.maximize_button.x);
            assert!(geom.maximize_button.x + geom.maximize_button.width as i32 <= geom.title_text_rect.x);

            let (cx, cy) = rect_center(&geom.close_button);
            assert_eq!(geom.hit_test(cx, cy), Some(SsdHitTarget::CloseButton));

            let (nx, ny) = rect_center(&geom.minimize_button);
            assert_eq!(geom.hit_test(nx, ny), Some(SsdHitTarget::MinimizeButton));

            let (mx, my) = rect_center(&geom.maximize_button);
            assert_eq!(geom.hit_test(mx, my), Some(SsdHitTarget::MaximizeButton));

            let (tx, ty) = rect_center(&geom.title_text_rect);
            assert_eq!(geom.hit_test(tx, ty), Some(SsdHitTarget::Titlebar));

            let (kx, ky) = rect_center(&geom.client_rect);
            assert_eq!(geom.hit_test(kx, ky), Some(SsdHitTarget::ClientArea));
        }
    }
}
