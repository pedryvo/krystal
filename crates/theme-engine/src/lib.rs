//! Theme engine for krystal: manifests, vector rendering, cosmic-text HiDPI, and external sync.

pub mod aero_kit;
pub mod aero_material;
pub mod cursors;
pub mod error;
pub mod gpu_renderer;
pub mod i18n;
pub mod loader;
pub mod manifest;
pub mod motion;
pub mod renderer;
pub mod sync;
pub mod text;
pub mod vector;
pub mod wayflex_ui;
pub mod window_kit;

pub use wayflex;

pub use aero_material::{
    ElevationSurface, WallpaperGenerator, draw_aero_double_rim, draw_classic_scrollbar,
    draw_cursor_tracking_glow, draw_multi_layer_shadow, draw_text_halo,
};
pub use cursors::{
    CursorMaterial, CursorPreset, CursorSprite, render_cursor_sprite,
    render_cursor_sprite_with_material,
};
pub use error::ThemeError;
pub use gpu_renderer::{
    AtlasRegion, AtlasStats, GpuBackendKind, GpuFrameBatch, GpuQuadInstance, MaterialShadeMode,
    TextureAtlas, UI_SDF_FRAG, UI_SDF_VERT,
};
pub use i18n::{A11yBounds, A11yNode, A11yRole, I18nCatalog, Locale, MsgKey};
pub use loader::{ThemeLoader, ThemeReloadEvent, ThemeWatcher};
pub use manifest::{
    BlurConfig, ColorTokens, ElevationLevel, ElevationSpec, ElevationTokens, IconSizeTokens,
    MenuAnimationStyle, MenuShellStyle, MetricTokens, MotionConfig, MotionCurve, TextConfig,
    TextHintingMode, ThemeManifest, TypeScale, WallpaperFitMode, WindowButtonLayout,
    WindowButtonStyle, contrast_ratio, relative_luminance,
};
pub use motion::{
    AnimationTicker, Curve, FocusRingSpec, InertialScrollState, SpringSimulation,
    TOOLTIP_HOVER_DELAY_MS, TooltipState, Tween,
};
pub use renderer::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget, ThemeRenderer,
};
pub use sync::{ExternalSyncGenerator, SyncReport};
pub use text::{RasterizedText, TextEngine, TextMetrics, TextStyle};
pub use vector::{
    IconCache, VectorThemeRenderer, draw_aero_glass_highlight, draw_aqua_pill, draw_plastik_bevel,
    draw_window_buttons,
};
pub use window_kit::{
    WindowApp, WindowHost, WindowKeyEvent, WindowKeyState, WindowModifiers, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind,
};

#[cfg(test)]
mod tests {
    use super::*;

    struct TestRenderer {
        manifest: ThemeManifest,
    }

    impl ThemeRenderer for TestRenderer {
        fn manifest(&self) -> &ThemeManifest {
            &self.manifest
        }

        fn render_surface(
            &self,
            ctx: &RenderContext,
            _surface: SemanticSurface,
            bounds: RenderRect,
        ) -> Result<(), ThemeError> {
            if ctx.scale_factor <= 0.0 || bounds.width == 0 || bounds.height == 0 {
                return Err(ThemeError::InvalidContext(
                    "surface bounds and scale factor must be positive".to_string(),
                ));
            }
            Ok(())
        }

        fn render_widget(
            &self,
            ctx: &RenderContext,
            _widget: SemanticWidget,
            bounds: RenderRect,
        ) -> Result<(), ThemeError> {
            if ctx.scale_factor <= 0.0 || bounds.width == 0 || bounds.height == 0 {
                return Err(ThemeError::InvalidContext(
                    "widget bounds and scale factor must be positive".to_string(),
                ));
            }
            Ok(())
        }
    }

    #[test]
    fn theme_manifest_toml_round_trip() {
        let original = ThemeManifest::plastik_2026();
        let toml_str = original.to_toml_string().expect("serialize theme to TOML");
        let parsed = ThemeManifest::from_toml_str(&toml_str).expect("parse theme from TOML");
        assert_eq!(original, parsed);
    }

    #[test]
    fn window_button_layout_left_and_right_toml() {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.window_button_layout = WindowButtonLayout::Left;
        let toml_left = manifest.to_toml_string().expect("serialize left layout");
        assert!(toml_left.contains("window_button_layout = \"left\""));
        let parsed_left = ThemeManifest::from_toml_str(&toml_left).expect("parse left layout");
        assert_eq!(parsed_left.window_button_layout, WindowButtonLayout::Left);

        manifest.window_button_layout = WindowButtonLayout::Right;
        let toml_right = manifest.to_toml_string().expect("serialize right layout");
        assert!(toml_right.contains("window_button_layout = \"right\""));
        let parsed_right = ThemeManifest::from_toml_str(&toml_right).expect("parse right layout");
        assert_eq!(parsed_right.window_button_layout, WindowButtonLayout::Right);
    }

    #[test]
    fn scale_factor_metric_scaling() {
        let manifest = ThemeManifest::plastik_2026();
        let renderer = TestRenderer {
            manifest: manifest.clone(),
        };

        let ctx_1x = RenderContext::new(1.0, 1920, 1080);
        let m1 = renderer.scaled_metrics(&ctx_1x);
        assert!((m1.corner_radius - manifest.metrics.corner_radius).abs() < f32::EPSILON);
        assert!((m1.titlebar_height - manifest.metrics.titlebar_height).abs() < f32::EPSILON);
        assert!((m1.icon_small - 16.0).abs() < f32::EPSILON);

        let ctx_2x = RenderContext::new(2.0, 3840, 2160);
        let m2 = renderer.scaled_metrics(&ctx_2x);
        assert!((m2.corner_radius - manifest.metrics.corner_radius * 2.0).abs() < f32::EPSILON);
        assert!((m2.border_width - manifest.metrics.border_width * 2.0).abs() < f32::EPSILON);
        assert!((m2.titlebar_height - manifest.metrics.titlebar_height * 2.0).abs() < f32::EPSILON);
        assert!((m2.panel_height - manifest.metrics.panel_height * 2.0).abs() < f32::EPSILON);
        assert!((m2.padding - manifest.metrics.padding * 2.0).abs() < f32::EPSILON);
        assert!((m2.icon_small - 32.0).abs() < f32::EPSILON);
        assert!((m2.icon_medium - 44.0).abs() < f32::EPSILON);
        assert!((m2.icon_large - 64.0).abs() < f32::EPSILON);
        assert!((m2.base_font_px - m1.base_font_px * 2.0).abs() < 1e-4);

        let ctx_15x = RenderContext::new(1.5, 2880, 1620);
        assert_eq!(ctx_15x.scale_px_rounded(22.0), 33);
    }

    #[test]
    fn invalid_scale_factor_sanitized_to_one() {
        let ctx_zero = RenderContext::new(0.0, 800, 600);
        assert!((ctx_zero.scale_factor - 1.0).abs() < f32::EPSILON);

        let ctx_neg = RenderContext::new(-2.0, 800, 600);
        assert!((ctx_neg.scale_factor - 1.0).abs() < f32::EPSILON);
    }
}
