use crate::error::ThemeError;
use crate::manifest::ThemeManifest;

/// Physical render target context provided by the compositor or window surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderContext {
    pub scale_factor: f32,
    pub physical_width: u32,
    pub physical_height: u32,
}

impl RenderContext {
    /// Creates a new `RenderContext`, clamping invalid non-positive `scale_factor` to `1.0`.
    pub fn new(scale_factor: f32, physical_width: u32, physical_height: u32) -> Self {
        let sanitized_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        Self {
            scale_factor: sanitized_scale,
            physical_width,
            physical_height,
        }
    }

    /// Converts a logical pixel value into physical pixels using `scale_factor`.
    pub fn scale_px(&self, logical_px: f32) -> f32 {
        logical_px * self.scale_factor
    }

    /// Converts a logical pixel value into rounded non-negative physical pixels.
    pub fn scale_px_rounded(&self, logical_px: f32) -> u32 {
        (logical_px * self.scale_factor).round().max(0.0) as u32
    }

    /// Converts a typographic point size (`pt`) into physical pixels (`96 DPI` baseline * `scale_factor`).
    pub fn scale_pt_to_px(&self, pt: f32) -> f32 {
        pt * (96.0 / 72.0) * self.scale_factor
    }
}

/// Physical pixel metrics derived from `MetricTokens` and `TextConfig` for a given `RenderContext`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaledMetrics {
    pub corner_radius: f32,
    pub border_width: f32,
    pub titlebar_height: f32,
    pub panel_height: f32,
    pub padding: f32,
    pub icon_small: f32,
    pub icon_medium: f32,
    pub icon_large: f32,
    pub base_font_px: f32,
}

impl ScaledMetrics {
    /// Computes physical pixel metrics from a `ThemeManifest` and `RenderContext`.
    pub fn from_manifest(manifest: &ThemeManifest, ctx: &RenderContext) -> Self {
        let m = &manifest.metrics;
        Self {
            corner_radius: ctx.scale_px(m.corner_radius),
            border_width: ctx.scale_px(m.border_width),
            titlebar_height: ctx.scale_px(m.titlebar_height),
            panel_height: ctx.scale_px(m.panel_height),
            padding: ctx.scale_px(m.padding),
            icon_small: ctx.scale_px(m.icon_sizes.small),
            icon_medium: ctx.scale_px(m.icon_sizes.medium),
            icon_large: ctx.scale_px(m.icon_sizes.large),
            base_font_px: ctx.scale_pt_to_px(manifest.text.base_size_pt),
        }
    }
}

/// Axis-aligned bounding rectangle in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RenderRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Semantic surface roles rendered by a `ThemeRenderer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticSurface {
    WindowFrame { active: bool },
    Titlebar { active: bool },
    Panel,
    Card,
    Tooltip,
    Menu,
}

/// Semantic widget roles rendered by a `ThemeRenderer` without hardcoded styles.
#[derive(Debug, Clone, PartialEq)]
pub enum SemanticWidget {
    Button {
        label: String,
        pressed: bool,
        hovered: bool,
        focused: bool,
    },
    ProgressBar {
        progress: f32,
    },
    Label {
        text: String,
        muted: bool,
    },
    Separator,
}

/// Backend-agnostic trait for inspecting a theme manifest, computing HiDPI metrics,
/// and rendering semantic surfaces and widgets.
pub trait ThemeRenderer {
    /// Returns the active `ThemeManifest`.
    fn manifest(&self) -> &ThemeManifest;

    /// Computes physical-pixel `ScaledMetrics` for the given `RenderContext`.
    fn scaled_metrics(&self, ctx: &RenderContext) -> ScaledMetrics {
        ScaledMetrics::from_manifest(self.manifest(), ctx)
    }

    /// Renders a semantic surface into the given physical bounds.
    fn render_surface(
        &self,
        ctx: &RenderContext,
        surface: SemanticSurface,
        bounds: RenderRect,
    ) -> Result<(), ThemeError>;

    /// Renders a semantic widget into the given physical bounds.
    fn render_widget(
        &self,
        ctx: &RenderContext,
        widget: SemanticWidget,
        bounds: RenderRect,
    ) -> Result<(), ThemeError>;
}
