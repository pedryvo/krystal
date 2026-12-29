use serde::{Deserialize, Serialize};

use crate::error::ThemeError;

/// Side of the window titlebar where control buttons (close, maximize, minimize) are placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowButtonLayout {
    /// Window controls positioned on the left edge (e.g., macOS-style).
    Left,
    /// Window controls positioned on the right edge (classic KDE 3.5 Plastik/Keramik default).
    #[default]
    Right,
}

/// Hinting strategy passed to `cosmic-text` for glyph rasterization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextHintingMode {
    /// Crisp pixel-grid-aligned hinting (classic KDE 3.5 look).
    #[default]
    RigidGrid,
    /// Subpixel/smooth hinting optimized for high-DPI displays.
    Smooth,
}

/// Semantic color tokens for surfaces, chrome, text, and elevation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorTokens {
    pub titlebar_active: String,
    pub titlebar_inactive: String,
    pub surface: String,
    pub panel: String,
    pub accent: String,
    pub text: String,
    pub border: String,
    pub highlight: String,
    pub shadow: String,
}

/// Logical icon size tiers (in logical pixels, scaled by `RenderContext::scale_factor`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct IconSizeTokens {
    pub small: f32,
    pub medium: f32,
    pub large: f32,
}

impl Default for IconSizeTokens {
    fn default() -> Self {
        Self {
            small: 16.0,
            medium: 22.0,
            large: 32.0,
        }
    }
}

/// Logical layout and geometry metrics (in logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricTokens {
    pub corner_radius: f32,
    pub border_width: f32,
    pub titlebar_height: f32,
    pub panel_height: f32,
    pub padding: f32,
    pub icon_sizes: IconSizeTokens,
}

impl Default for MetricTokens {
    fn default() -> Self {
        Self {
            corner_radius: 4.0,
            border_width: 1.0,
            titlebar_height: 28.0,
            panel_height: 36.0,
            padding: 8.0,
            icon_sizes: IconSizeTokens::default(),
        }
    }
}

/// Typography configuration for UI and monospace text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextConfig {
    pub font_family: String,
    pub mono_family: String,
    pub base_size_pt: f32,
    pub hinting_mode: TextHintingMode,
}

impl Default for TextConfig {
    fn default() -> Self {
        Self {
            font_family: "Noto Sans".to_string(),
            mono_family: "JetBrains Mono".to_string(),
            base_size_pt: 9.5,
            hinting_mode: TextHintingMode::RigidGrid,
        }
    }
}

/// Dual-kawase / surface blur parameters for translucent panels and menus.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BlurConfig {
    pub enabled: bool,
    pub passes: u32,
    pub offset: f32,
    pub opacity: f32,
}

impl Default for BlurConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            passes: 2,
            offset: 3.0,
            opacity: 0.88,
        }
    }
}

/// Complete declarative theme manifest (`theme.toml`).
///
/// All UI components, compositor decorations, and plugins MUST source colors,
/// geometry metrics, typography, and blur settings from this manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeManifest {
    pub id: String,
    pub name: String,
    pub author: String,
    pub preset: String,
    #[serde(default)]
    pub window_button_layout: WindowButtonLayout,
    pub colors: ColorTokens,
    pub metrics: MetricTokens,
    pub text: TextConfig,
    pub blur: BlurConfig,
}

impl ThemeManifest {
    /// Parses a `ThemeManifest` from a TOML string.
    pub fn from_toml_str(input: &str) -> Result<Self, ThemeError> {
        Ok(toml::from_str(input)?)
    }

    /// Serializes this `ThemeManifest` to a pretty-formatted TOML string.
    pub fn to_toml_string(&self) -> Result<String, ThemeError> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// Returns the built-in default Plastik 2026 theme manifest.
    pub fn plastik_2026() -> Self {
        Self {
            id: "plastik-2026".to_string(),
            name: "Plastik 2026".to_string(),
            author: "kde35-rs".to_string(),
            preset: "plastik".to_string(),
            window_button_layout: WindowButtonLayout::Right,
            colors: ColorTokens {
                titlebar_active: "#3A6EA5".to_string(),
                titlebar_inactive: "#7A8490".to_string(),
                surface: "#EFEFEF".to_string(),
                panel: "#DFE3E8".to_string(),
                accent: "#2B6CB0".to_string(),
                text: "#1A1D21".to_string(),
                border: "#B8C0CC".to_string(),
                highlight: "#FFFFFF".to_string(),
                shadow: "#00000040".to_string(),
            },
            metrics: MetricTokens::default(),
            text: TextConfig::default(),
            blur: BlurConfig::default(),
        }
    }
}
