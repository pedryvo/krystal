use serde::{Deserialize, Serialize};

use crate::error::ThemeError;

/// Classic desktop wallpaper scaling / placement modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WallpaperFitMode {
    /// Fill entire screen preserving aspect ratio (center-cropped).
    #[default]
    Cover,
    /// Fit entire image inside screen preserving aspect ratio.
    Contain,
    /// Stretch image to exact screen width and height.
    Stretch,
    /// Place image at native 1:1 resolution centered on screen.
    Center,
    /// Repeat image seamlessly across the screen.
    Tile,
    /// Slightly zoomed cover crop (1.15x) for dramatic framing.
    Zoom,
}

impl WallpaperFitMode {
    pub const fn all() -> &'static [Self] {
        &[
            Self::Cover,
            Self::Contain,
            Self::Stretch,
            Self::Center,
            Self::Tile,
            Self::Zoom,
        ]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Contain => "contain",
            Self::Stretch => "stretch",
            Self::Center => "center",
            Self::Tile => "tile",
            Self::Zoom => "zoom",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Cover => "Fill / Crop (Cover)",
            Self::Contain => "Fit (Contain)",
            Self::Stretch => "Stretch",
            Self::Center => "Center (1:1)",
            Self::Tile => "Tile",
            Self::Zoom => "Zoom (1.15x)",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Cover => Self::Contain,
            Self::Contain => Self::Stretch,
            Self::Stretch => Self::Center,
            Self::Center => Self::Tile,
            Self::Tile => Self::Zoom,
            Self::Zoom => Self::Cover,
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "contain" | "fit" => Self::Contain,
            "stretch" | "scale" => Self::Stretch,
            "center" | "centered" => Self::Center,
            "tile" | "tiled" | "repeat" => Self::Tile,
            "zoom" | "zoomed" => Self::Zoom,
            _ => Self::Cover,
        }
    }
}

/// Launcher / Start Menu / Dock shell profile selectable in Krystal Control Center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MenuShellStyle {
    /// Classic Krystal / XFCE-style cascading K-Menu + bottom taskbar.
    #[default]
    KrystalKicker,
    /// Windows 95/98 classic compact two-column Start Menu.
    Win95,
    /// Windows XP Luna dual-pane Start Menu.
    WinXp,
    /// Windows Vista/7 Aero frosted-glass Start Menu with embedded search.
    WinVista,
    /// Windows 8 animated Live Tiles Start Screen.
    Win8Start,
    /// macOS Aqua floating vitrified glass Dock with spring magnification.
    MacOsDock,
}

impl MenuShellStyle {
    pub const fn all() -> &'static [Self] {
        &[
            Self::KrystalKicker,
            Self::Win95,
            Self::WinXp,
            Self::WinVista,
            Self::Win8Start,
            Self::MacOsDock,
        ]
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::KrystalKicker => "krystal-kicker",
            Self::Win95 => "win95",
            Self::WinXp => "win-xp",
            Self::WinVista => "win-vista",
            Self::Win8Start => "win8-start",
            Self::MacOsDock => "macos-dock",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::KrystalKicker => "Krystal / XFCE K-Menu",
            Self::Win95 => "Windows 95/98 Start",
            Self::WinXp => "Windows XP Start",
            Self::WinVista => "Windows Vista/7 Aero",
            Self::Win8Start => "Windows 8 Live Tiles",
            Self::MacOsDock => "macOS Aqua Dock",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::KrystalKicker => Self::Win95,
            Self::Win95 => Self::WinXp,
            Self::WinXp => Self::WinVista,
            Self::WinVista => Self::Win8Start,
            Self::Win8Start => Self::MacOsDock,
            Self::MacOsDock => Self::KrystalKicker,
        }
    }
}

/// GPU transition style used when opening/closing the Start Menu or Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MenuAnimationStyle {
    #[default]
    Slide,
    ZoomTiles,
    SpringBounce,
    Instant,
}

impl MenuAnimationStyle {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Slide => "Slide (Classic)",
            Self::ZoomTiles => "Zoom Tiles (Win8)",
            Self::SpringBounce => "Spring Bounce (Dock)",
            Self::Instant => "Instant",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Slide => Self::ZoomTiles,
            Self::ZoomTiles => Self::SpringBounce,
            Self::SpringBounce => Self::Instant,
            Self::Instant => Self::Slide,
        }
    }
}

/// Side of the window titlebar where control buttons (close, maximize, minimize) are placed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowButtonLayout {
    /// Window controls positioned on the left edge (e.g., macOS-style).
    Left,
    /// Window controls positioned on the right edge (classic Krystal Plastik/Keramik default).
    #[default]
    Right,
}

/// Visual style for titlebar window control buttons (close, maximize, minimize).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowButtonStyle {
    /// Classic bevelled square buttons with crisp glyphs.
    #[default]
    PlastikBevel,
    /// Translucent macOS Aqua traffic-light orbs with top specular dome.
    AquaDots,
    /// Connected Windows Vista/7 Aero Glass pills with glowing red close highlight.
    AeroGlass,
    /// Translucent theme-tinted orbs with double specular gloss (Mosfet Liquid).
    LiquidOrb,
    /// Rounded frosted tabs anchored along the upper titlebar chrome (Longhorn Plex/Slate).
    LonghornTabs,
    /// Minimal translucent capsule with crisp geometric strokes.
    MinimalPill,
    /// Sharp 0px rectangular Windows 8 Metro controls with solid red close highlight.
    MetroFlat,
}

impl WindowButtonStyle {
    /// Returns all supported button styles in UI cycle order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::PlastikBevel,
            Self::AquaDots,
            Self::AeroGlass,
            Self::LiquidOrb,
            Self::LonghornTabs,
            Self::MinimalPill,
            Self::MetroFlat,
        ]
    }

    /// Returns the canonical snake_case TOML identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PlastikBevel => "plastik_bevel",
            Self::AquaDots => "aqua_dots",
            Self::AeroGlass => "aero_glass",
            Self::LiquidOrb => "liquid_orb",
            Self::LonghornTabs => "longhorn_tabs",
            Self::MinimalPill => "minimal_pill",
            Self::MetroFlat => "metro_flat",
        }
    }

    /// Returns the human-readable display label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::PlastikBevel => "Plastik Bevel",
            Self::AquaDots => "Aqua Dots",
            Self::AeroGlass => "Aero Glass",
            Self::LiquidOrb => "Liquid Orb",
            Self::LonghornTabs => "Longhorn Tabs",
            Self::MinimalPill => "Minimal Pill",
            Self::MetroFlat => "Metro Flat",
        }
    }

    /// Returns the next style in UI cycle order.
    pub const fn next(self) -> Self {
        match self {
            Self::PlastikBevel => Self::AquaDots,
            Self::AquaDots => Self::AeroGlass,
            Self::AeroGlass => Self::LiquidOrb,
            Self::LiquidOrb => Self::LonghornTabs,
            Self::LonghornTabs => Self::MinimalPill,
            Self::MinimalPill => Self::MetroFlat,
            Self::MetroFlat => Self::PlastikBevel,
        }
    }
}

/// Hinting strategy passed to `cosmic-text` for glyph rasterization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextHintingMode {
    /// Crisp pixel-grid-aligned hinting (classic Krystal look).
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
    #[serde(default = "default_text_on_panel")]
    pub text_on_panel: String,
    #[serde(default = "default_text_on_titlebar")]
    pub text_on_titlebar: String,
    #[serde(default = "default_text_on_accent")]
    pub text_on_accent: String,
    #[serde(default = "default_text_muted")]
    pub text_muted: String,
    #[serde(default = "default_status_success")]
    pub status_success: String,
    #[serde(default = "default_status_warning")]
    pub status_warning: String,
    #[serde(default = "default_status_danger")]
    pub status_danger: String,
    #[serde(default = "default_ambient_shadow")]
    pub ambient_shadow: String,
}

fn default_text_on_panel() -> String {
    "#1A1D21".to_string()
}

fn default_text_on_titlebar() -> String {
    "#FFFFFF".to_string()
}

fn default_text_on_accent() -> String {
    "#FFFFFF".to_string()
}

fn default_text_muted() -> String {
    "#5A6370".to_string()
}

fn default_status_success() -> String {
    "#1F8A4C".to_string()
}

fn default_status_warning() -> String {
    "#B45309".to_string()
}

fn default_status_danger() -> String {
    "#C62828".to_string()
}

fn default_ambient_shadow() -> String {
    "#0000001F".to_string()
}

impl Default for ColorTokens {
    fn default() -> Self {
        Self {
            titlebar_active: "#3A6EA5".to_string(),
            titlebar_inactive: "#7A8490".to_string(),
            surface: "#EFEFEF".to_string(),
            panel: "#DFE3E8".to_string(),
            accent: "#2B6CB0".to_string(),
            text: "#1A1D21".to_string(),
            border: "#B8C0CC".to_string(),
            highlight: "#FFFFFF".to_string(),
            shadow: "#00000040".to_string(),
            text_on_panel: default_text_on_panel(),
            text_on_titlebar: default_text_on_titlebar(),
            text_on_accent: default_text_on_accent(),
            text_muted: default_text_muted(),
            status_success: default_status_success(),
            status_warning: default_status_warning(),
            status_danger: default_status_danger(),
            ambient_shadow: default_ambient_shadow(),
        }
    }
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

/// Typographic scale and weight tokens for consistent visual hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TypeScale {
    pub caption_pt: f32,
    pub body_pt: f32,
    pub subtitle_pt: f32,
    pub title_pt: f32,
    pub display_pt: f32,
    pub line_height: f32,
    pub body_weight: u16,
    pub title_weight: u16,
}

impl Default for TypeScale {
    fn default() -> Self {
        Self {
            caption_pt: 8.5,
            body_pt: 9.5,
            subtitle_pt: 11.0,
            title_pt: 13.0,
            display_pt: 18.0,
            line_height: 1.35,
            body_weight: 400,
            title_weight: 600,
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
    #[serde(default)]
    pub type_scale: TypeScale,
}

impl Default for TextConfig {
    fn default() -> Self {
        Self {
            font_family: "Noto Sans".to_string(),
            mono_family: "JetBrains Mono".to_string(),
            base_size_pt: 9.5,
            hinting_mode: TextHintingMode::RigidGrid,
            type_scale: TypeScale::default(),
        }
    }
}

/// Semantic elevation tiers for desktop surfaces and overlays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElevationLevel {
    Panel,
    FloatingWindow,
    PopupMenu,
    ModalDialog,
}

/// Shadow and offset parameters for a single elevation tier (in logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ElevationSpec {
    pub ambient_radius: f32,
    pub key_radius: f32,
    pub key_offset_y: f32,
}

impl Default for ElevationSpec {
    fn default() -> Self {
        Self {
            ambient_radius: 6.0,
            key_radius: 12.0,
            key_offset_y: 4.0,
        }
    }
}

/// Elevation specifications across all semantic desktop tiers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ElevationTokens {
    pub panel: ElevationSpec,
    pub floating_window: ElevationSpec,
    pub popup_menu: ElevationSpec,
    pub modal_dialog: ElevationSpec,
}

impl Default for ElevationTokens {
    fn default() -> Self {
        Self {
            panel: ElevationSpec {
                ambient_radius: 4.0,
                key_radius: 8.0,
                key_offset_y: 2.0,
            },
            floating_window: ElevationSpec {
                ambient_radius: 8.0,
                key_radius: 16.0,
                key_offset_y: 4.0,
            },
            popup_menu: ElevationSpec {
                ambient_radius: 10.0,
                key_radius: 18.0,
                key_offset_y: 6.0,
            },
            modal_dialog: ElevationSpec {
                ambient_radius: 16.0,
                key_radius: 28.0,
                key_offset_y: 10.0,
            },
        }
    }
}

impl ElevationTokens {
    /// Returns the [`ElevationSpec`] for the requested [`ElevationLevel`].
    pub const fn spec_for(&self, level: ElevationLevel) -> ElevationSpec {
        match level {
            ElevationLevel::Panel => self.panel,
            ElevationLevel::FloatingWindow => self.floating_window,
            ElevationLevel::PopupMenu => self.popup_menu,
            ElevationLevel::ModalDialog => self.modal_dialog,
        }
    }
}

/// Animation easing curve for UI transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MotionCurve {
    #[default]
    EaseOutCubic,
    Spring,
    Linear,
}

/// Motion and transition timing tokens (in milliseconds).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionConfig {
    pub hover_ms: u32,
    pub popup_ms: u32,
    pub window_ms: u32,
    pub reduce_motion: bool,
    pub default_curve: MotionCurve,
}

impl Default for MotionConfig {
    fn default() -> Self {
        Self {
            hover_ms: 90,
            popup_ms: 140,
            window_ms: 200,
            reduce_motion: false,
            default_curve: MotionCurve::EaseOutCubic,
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
/// geometry metrics, typography, blur, elevation, and motion settings from this manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThemeManifest {
    pub id: String,
    pub name: String,
    pub author: String,
    pub preset: String,
    #[serde(default)]
    pub window_button_layout: WindowButtonLayout,
    #[serde(default)]
    pub window_button_style: WindowButtonStyle,
    pub colors: ColorTokens,
    pub metrics: MetricTokens,
    pub text: TextConfig,
    pub blur: BlurConfig,
    #[serde(default)]
    pub elevation: ElevationTokens,
    #[serde(default)]
    pub motion: MotionConfig,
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

    /// Returns the [`ElevationSpec`] for the given [`ElevationLevel`].
    pub const fn elevation_spec(&self, level: ElevationLevel) -> ElevationSpec {
        self.elevation.spec_for(level)
    }

    /// Returns the built-in default Plastik 2026 theme manifest.
    pub fn plastik_2026() -> Self {
        Self {
            id: "plastik-2026".to_string(),
            name: "Plastik 2026".to_string(),
            author: "krystal".to_string(),
            preset: "plastik".to_string(),
            window_button_layout: WindowButtonLayout::Right,
            window_button_style: WindowButtonStyle::PlastikBevel,
            colors: ColorTokens::default(),
            metrics: MetricTokens::default(),
            text: TextConfig::default(),
            blur: BlurConfig::default(),
            elevation: ElevationTokens::default(),
            motion: MotionConfig::default(),
        }
    }

    /// Loads a built-in theme preset by identifier (`frutiger-aero`, `dark-aero`, `metro`,
    /// `liquid-glass`, `aqua-fruit-2000`, `plastik`), falling back to `frutiger-aero`.
    pub fn builtin_preset(preset: &str) -> Self {
        let embedded = match preset.trim().to_ascii_lowercase().as_str() {
            "dark-aero" | "dark_aero" => include_str!("../../../themes/dark-aero.toml"),
            "metro" => include_str!("../../../themes/metro.toml"),
            "liquid-glass" | "liquid_glass" => include_str!("../../../themes/liquid-glass.toml"),
            "aqua-fruit-2000" | "aqua_fruit_2000" | "aqua" => {
                include_str!("../../../themes/aqua-fruit-2000.toml")
            }
            "plastik" | "plastik-2026" => include_str!("../../../themes/plastik.toml"),
            _ => include_str!("../../../themes/frutiger-aero.toml"),
        };
        Self::from_toml_str(embedded).unwrap_or_else(|_| Self::plastik_2026())
    }

    /// Loads the active Krystal theme from `~/.config/krystal/control_center.toml`
    /// (`theme_preset`), defaulting to `frutiger-aero` (KDS v1.1 Rule #5).
    pub fn load_active_or_aero() -> Self {
        let preset = read_active_theme_preset().unwrap_or_else(|| "frutiger-aero".to_string());
        for dir in ["themes", "/usr/share/krystal/themes"] {
            let candidate = std::path::PathBuf::from(dir).join(format!("{preset}.toml"));
            if let Ok(raw) = std::fs::read_to_string(&candidate)
                && let Ok(manifest) = Self::from_toml_str(&raw)
            {
                return manifest;
            }
        }
        Self::builtin_preset(&preset)
    }
}

fn read_active_theme_preset() -> Option<String> {
    let cfg_path = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?
        .join("krystal")
        .join("control_center.toml");
    let raw = std::fs::read_to_string(cfg_path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("theme_preset")
            && let Some((_, val)) = rest.split_once('=')
        {
            let cleaned = val.trim().trim_matches('"').trim_matches('\'');
            if !cleaned.is_empty() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

/// Computes the WCAG 2.1 relative luminance (`0.0..=1.0`) of a `#RRGGBB` or `#RRGGBBAA` hex color.
///
/// Returns `None` if `hex` is not a valid 6- or 8-digit `#`-prefixed hex color.
pub fn relative_luminance(hex: &str) -> Option<f32> {
    let raw = hex.strip_prefix('#')?;
    if !matches!(raw.len(), 6 | 8) || !raw.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;

    let r_lin = linearize_srgb(r);
    let g_lin = linearize_srgb(g);
    let b_lin = linearize_srgb(b);

    Some(0.2126 * r_lin + 0.7152 * g_lin + 0.0722 * b_lin)
}

/// Computes the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two hex colors.
///
/// Returns `0.0` if either color string is invalid.
pub fn contrast_ratio(fg_hex: &str, bg_hex: &str) -> f32 {
    let (Some(l1), Some(l2)) = (relative_luminance(fg_hex), relative_luminance(bg_hex)) else {
        return 0.0;
    };
    let (lighter, darker) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (lighter + 0.05) / (darker + 0.05)
}

fn linearize_srgb(channel: u8) -> f32 {
    let srgb = f32::from(channel) / 255.0;
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}
