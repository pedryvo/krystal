use serde::{Deserialize, Serialize};

/// Semantic icon size tier mapped to `theme_engine::IconSizeTokens` at render time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticIconSize {
    Small,
    #[default]
    Medium,
    Large,
}

/// Semantic spacing tier mapped to `theme_engine::MetricTokens::padding` at render time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticSpacing {
    None,
    Compact,
    #[default]
    Normal,
    Relaxed,
}

fn default_true() -> bool {
    true
}

/// Declarative, theme-agnostic UI tree emitted by plugins.
///
/// Contains zero hardcoded colors, radii, shadows, or fonts; `theme-engine`
/// resolves all visual tokens when rendering this tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WidgetNode {
    /// Text label with semantic emphasis flags.
    Label {
        text: String,
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        monospace: bool,
    },
    /// Interactive push button triggering `on_action` with `id`.
    Button {
        id: String,
        label: String,
        #[serde(default = "default_true")]
        enabled: bool,
        #[serde(default)]
        primary: bool,
    },
    /// Determinate progress indicator (`0.0..=1.0`).
    ProgressBar {
        value: f32,
        #[serde(default)]
        label: Option<String>,
    },
    /// Named Crystal/Freedesktop SVG icon rendered via `resvg`.
    Icon {
        name: String,
        #[serde(default)]
        size: SemanticIconSize,
    },
    /// Horizontal layout container.
    Row {
        #[serde(default)]
        spacing: SemanticSpacing,
        #[serde(default)]
        children: Vec<WidgetNode>,
    },
    /// Vertical layout container.
    Column {
        #[serde(default)]
        spacing: SemanticSpacing,
        #[serde(default)]
        children: Vec<WidgetNode>,
    },
    /// Hover tooltip wrapping a single child node.
    Tooltip {
        text: String,
        child: Box<WidgetNode>,
    },
    /// Flexible layout spacer.
    Spacer {
        #[serde(default)]
        flex: u16,
    },
}
