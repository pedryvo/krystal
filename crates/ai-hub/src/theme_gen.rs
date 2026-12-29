//! Natural-language to `theme-engine` TOML theme generator (`ThemeTomlAssistant`).

use serde::{Deserialize, Serialize};
use theme_engine::{
    BlurConfig, ColorTokens, IconSizeTokens, MetricTokens, TextConfig, TextHintingMode, ThemeError,
    ThemeManifest, WindowButtonLayout,
};
use thiserror::Error;

use crate::providers::{LlmProvider, LlmRequest, ProviderError};

/// Errors produced while generating or validating `theme.toml` manifests.
#[derive(Debug, Error)]
pub enum ThemeGenError {
    #[error("description cannot be empty")]
    EmptyDescription,

    #[error("theme manifest validation failed: {0}")]
    Validation(String),

    #[error("theme-engine error: {0}")]
    ThemeEngine(#[from] ThemeError),

    #[error("LLM provider error: {0}")]
    Provider(#[from] ProviderError),
}

/// Result of generating a `kde35-rs` theme manifest and its canonical TOML text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratedTheme {
    pub manifest: ThemeManifest,
    pub toml: String,
}

/// Generates and validates `theme_engine::ThemeManifest` `.toml` files from mood/color descriptions.
#[derive(Debug, Clone, Default)]
pub struct ThemeTomlAssistant {
    author: String,
}

impl ThemeTomlAssistant {
    /// Creates a new [`ThemeTomlAssistant`] with default author `"ai-hub"`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            author: "ai-hub".to_owned(),
        }
    }

    /// Sets the author string embedded in generated manifests.
    #[must_use]
    pub fn with_author(mut self, author: impl Into<String>) -> Self {
        self.author = author.into();
        self
    }

    /// Synthesizes a valid `ThemeManifest` and `.toml` deterministically from a natural-language
    /// mood/color description (offline, zero external calls).
    pub fn generate_from_description(
        &self,
        description: &str,
    ) -> Result<GeneratedTheme, ThemeGenError> {
        let trimmed = description.trim();
        if trimmed.is_empty() {
            return Err(ThemeGenError::EmptyDescription);
        }

        let lower = trimmed.to_ascii_lowercase();
        let slug = slugify_description(trimmed);
        let id = if slug.is_empty() {
            "ai-custom-theme".to_owned()
        } else {
            slug
        };
        let name = title_case_description(trimmed);

        let palette = select_palette(&lower);
        let preset = select_preset(&lower);
        let is_dark = is_dark_mood(&lower);
        let glossy = lower.contains("aero")
            || lower.contains("glass")
            || lower.contains("aqua")
            || lower.contains("gloss")
            || lower.contains("frutiger");

        let window_button_layout = if lower.contains("mac") || lower.contains("aqua") {
            WindowButtonLayout::Left
        } else {
            WindowButtonLayout::Right
        };

        let colors = ColorTokens {
            titlebar_active: palette.titlebar_active.to_owned(),
            titlebar_inactive: palette.titlebar_inactive.to_owned(),
            surface: palette.surface.to_owned(),
            panel: palette.panel.to_owned(),
            accent: palette.accent.to_owned(),
            text: palette.text.to_owned(),
            border: palette.border.to_owned(),
            highlight: palette.highlight.to_owned(),
            shadow: if is_dark {
                "#00000080".to_owned()
            } else {
                "#00000040".to_owned()
            },
            ..ColorTokens::default()
        };

        let metrics = MetricTokens {
            corner_radius: if glossy { 8.0 } else { 4.0 },
            border_width: 1.0,
            titlebar_height: 28.0,
            panel_height: 36.0,
            padding: 8.0,
            icon_sizes: IconSizeTokens::default(),
        };

        let text = TextConfig {
            font_family: "Noto Sans".to_owned(),
            mono_family: "JetBrains Mono".to_owned(),
            base_size_pt: 9.5,
            hinting_mode: if glossy {
                TextHintingMode::Smooth
            } else {
                TextHintingMode::RigidGrid
            },
            ..TextConfig::default()
        };

        let blur = BlurConfig {
            enabled: glossy || is_dark,
            passes: if glossy { 3 } else { 2 },
            offset: if glossy { 4.0 } else { 2.5 },
            opacity: if glossy { 0.82 } else { 0.92 },
        };

        let manifest = ThemeManifest {
            id,
            name,
            author: self.author.clone(),
            preset: preset.to_owned(),
            window_button_layout,
            colors,
            metrics,
            text,
            blur,
            ..ThemeManifest::plastik_2026()
        };

        let toml = manifest.to_toml_string()?;
        let validated = validate_theme_toml(&toml)?;
        Ok(GeneratedTheme {
            manifest: validated,
            toml,
        })
    }

    /// Uses an [`LlmProvider`] to draft a `ThemeManifest` TOML from a natural-language
    /// description, validating the output strictly against [`ThemeManifest::from_toml_str`].
    pub async fn generate_with_llm(
        &self,
        provider: &dyn LlmProvider,
        description: &str,
    ) -> Result<GeneratedTheme, ThemeGenError> {
        let trimmed = description.trim();
        if trimmed.is_empty() {
            return Err(ThemeGenError::EmptyDescription);
        }

        let system = "You are a kde35-rs theme generator. Output ONLY valid TOML matching ThemeManifest (fields: id, name, author, preset, window_button_layout, [colors], [metrics], [metrics.icon_sizes], [text], [blur]). All colors must be #RRGGBB or #RRGGBBAA hex.";
        let prompt =
            format!("Generate a kde35-rs theme.toml for this mood/color description: {trimmed}");
        let req = LlmRequest::new(prompt).with_system(system);

        let resp = provider.complete(&req).await?;
        let cleaned = strip_toml_fences(&resp.content);
        let manifest = validate_theme_toml(&cleaned)?;
        let toml = manifest.to_toml_string()?;
        Ok(GeneratedTheme { manifest, toml })
    }
}

/// Validates a TOML string against [`ThemeManifest`] and checks color/metric invariants.
pub fn validate_theme_toml(toml_str: &str) -> Result<ThemeManifest, ThemeGenError> {
    let manifest = ThemeManifest::from_toml_str(toml_str)?;
    if manifest.id.trim().is_empty() {
        return Err(ThemeGenError::Validation(
            "theme id must not be empty".into(),
        ));
    }
    if manifest.name.trim().is_empty() {
        return Err(ThemeGenError::Validation(
            "theme name must not be empty".into(),
        ));
    }
    if manifest.preset.trim().is_empty() {
        return Err(ThemeGenError::Validation(
            "theme preset must not be empty".into(),
        ));
    }

    let color_fields = [
        ("titlebar_active", &manifest.colors.titlebar_active),
        ("titlebar_inactive", &manifest.colors.titlebar_inactive),
        ("surface", &manifest.colors.surface),
        ("panel", &manifest.colors.panel),
        ("accent", &manifest.colors.accent),
        ("text", &manifest.colors.text),
        ("border", &manifest.colors.border),
        ("highlight", &manifest.colors.highlight),
        ("shadow", &manifest.colors.shadow),
    ];

    for (field, value) in color_fields {
        if !is_valid_hex_color(value) {
            return Err(ThemeGenError::Validation(format!(
                "color '{field}' has invalid hex value '{value}'"
            )));
        }
    }

    if manifest.metrics.titlebar_height <= 0.0 || manifest.metrics.panel_height <= 0.0 {
        return Err(ThemeGenError::Validation(
            "titlebar_height and panel_height must be positive".into(),
        ));
    }
    if manifest.text.base_size_pt <= 0.0 {
        return Err(ThemeGenError::Validation(
            "text.base_size_pt must be positive".into(),
        ));
    }

    Ok(manifest)
}

fn is_valid_hex_color(s: &str) -> bool {
    let Some(hex) = s.strip_prefix('#') else {
        return false;
    };
    (hex.len() == 6 || hex.len() == 8) && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

fn strip_toml_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```toml")
        && let Some(inner) = rest.strip_suffix("```")
    {
        return inner.trim().to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix("```")
        && let Some(inner) = rest.strip_suffix("```")
    {
        return inner.trim().to_owned();
    }
    trimmed.to_owned()
}

struct PaletteSpec {
    titlebar_active: &'static str,
    titlebar_inactive: &'static str,
    surface: &'static str,
    panel: &'static str,
    accent: &'static str,
    text: &'static str,
    border: &'static str,
    highlight: &'static str,
}

fn is_dark_mood(lower: &str) -> bool {
    lower.contains("dark")
        || lower.contains("night")
        || lower.contains("cyber")
        || lower.contains("neon")
        || lower.contains("noir")
        || lower.contains("obsidian")
        || lower.contains("midnight")
}

fn select_preset(lower: &str) -> &'static str {
    if lower.contains("aero") || lower.contains("frutiger") {
        "frutiger-aero"
    } else if lower.contains("glass") {
        "liquid-glass"
    } else if lower.contains("aqua") || lower.contains("fruit") {
        "aqua-fruit-2000"
    } else {
        "plastik"
    }
}

fn select_palette(lower: &str) -> PaletteSpec {
    if lower.contains("cyber") || lower.contains("neon") || lower.contains("purple") {
        PaletteSpec {
            titlebar_active: "#6D28D9",
            titlebar_inactive: "#312E4A",
            surface: "#141320",
            panel: "#1E1B2E",
            accent: "#EC4899",
            text: "#F3F4F6",
            border: "#4C1D95",
            highlight: "#A855F7",
        }
    } else if lower.contains("forest") || lower.contains("emerald") || lower.contains("green") {
        if is_dark_mood(lower) {
            PaletteSpec {
                titlebar_active: "#047857",
                titlebar_inactive: "#1F3A30",
                surface: "#0F1D18",
                panel: "#162922",
                accent: "#10B981",
                text: "#ECFDF5",
                border: "#065F46",
                highlight: "#34D399",
            }
        } else {
            PaletteSpec {
                titlebar_active: "#059669",
                titlebar_inactive: "#6EE7B7",
                surface: "#ECFDF5",
                panel: "#D1FAE5",
                accent: "#047857",
                text: "#064E3B",
                border: "#A7F3D0",
                highlight: "#FFFFFF",
            }
        }
    } else if lower.contains("sunset")
        || lower.contains("amber")
        || lower.contains("warm")
        || lower.contains("orange")
    {
        if is_dark_mood(lower) {
            PaletteSpec {
                titlebar_active: "#C2410C",
                titlebar_inactive: "#432818",
                surface: "#1C120C",
                panel: "#291A12",
                accent: "#F59E0B",
                text: "#FEF3C7",
                border: "#7C2D12",
                highlight: "#FBBF24",
            }
        } else {
            PaletteSpec {
                titlebar_active: "#EA580C",
                titlebar_inactive: "#9CA3AF",
                surface: "#FFFBEB",
                panel: "#FEF3C7",
                accent: "#D97706",
                text: "#292524",
                border: "#FCD34D",
                highlight: "#FFFFFF",
            }
        }
    } else if lower.contains("aero")
        || lower.contains("frutiger")
        || lower.contains("aqua")
        || lower.contains("sky")
    {
        PaletteSpec {
            titlebar_active: "#0284C7",
            titlebar_inactive: "#7DD3FC",
            surface: "#F0F9FF",
            panel: "#E0F2FE",
            accent: "#0EA5E9",
            text: "#0C4A6E",
            border: "#7DD3FC",
            highlight: "#FFFFFF",
        }
    } else if is_dark_mood(lower) {
        PaletteSpec {
            titlebar_active: "#2563EB",
            titlebar_inactive: "#374151",
            surface: "#111827",
            panel: "#1F2937",
            accent: "#3B82F6",
            text: "#F9FAFB",
            border: "#374151",
            highlight: "#60A5FA",
        }
    } else {
        PaletteSpec {
            titlebar_active: "#3A6EA5",
            titlebar_inactive: "#7A8490",
            surface: "#EFEFEF",
            panel: "#DFE3E8",
            accent: "#2B6CB0",
            text: "#1A1D21",
            border: "#B8C0CC",
            highlight: "#FFFFFF",
        }
    }
}

fn slugify_description(desc: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in desc.chars().take(40) {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn title_case_description(desc: &str) -> String {
    desc.split_whitespace()
        .take(5)
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => {
                    let mut s = first.to_uppercase().to_string();
                    s.push_str(chars.as_str());
                    s
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}
