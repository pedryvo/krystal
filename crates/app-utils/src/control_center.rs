//! Classic Krystal KControl (`ControlCenterApp`) for `krystal`.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    CursorMaterial, CursorPreset, IconCache, MenuAnimationStyle, MenuShellStyle, RenderContext,
    RenderRect, ScaledMetrics, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WallpaperFitMode, WindowApp, WindowButtonStyle, WindowKeyEvent,
    WindowKeyState, WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::{Color, Pixmap};

use crate::ui_helpers::{
    KEYSYM_BACKSPACE, KEYSYM_DOWN, KEYSYM_ESCAPE, KEYSYM_KP_ENTER, KEYSYM_RETURN, KEYSYM_UP,
    composite_pixmap, draw_rounded_box, draw_text, parse_rgba_bytes, rect_contains,
    render_themed_button,
};

/// The 8 classic Krystal KControl categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlCategory {
    Appearance,
    Desktops,
    Sound,
    VoiceAi,
    Plugins,
    Input,
    Session,
    System,
}

impl ControlCategory {
    /// Ordered list of all 8 categories.
    pub const ALL: [Self; 8] = [
        Self::Appearance,
        Self::Desktops,
        Self::Sound,
        Self::VoiceAi,
        Self::Plugins,
        Self::Input,
        Self::Session,
        Self::System,
    ];

    /// Human-readable category title shown in the left tree and right header.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance & Themes",
            Self::Desktops => "Desktops & Displays",
            Self::Sound => "Sound & Equalizer",
            Self::VoiceAi => "Voice & AI Hub",
            Self::Plugins => "Plugins & Extensions",
            Self::Input => "Keyboard & Shortcuts",
            Self::Session => "Lock, Power & Session",
            Self::System => "System & About Krystal",
        }
    }

    /// Short description shown under the category header.
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Theme presets, ExternalSyncGenerator, font hinting, and motion",
            Self::Desktops => "Virtual desktops, Compiz window effects, and display layout",
            Self::Sound => "Master volume, mute state, equalizer preset, and audio mixer",
            Self::VoiceAi => "LLM provider, Superwhisper dictation mode, language, and Super+D",
            Self::Plugins => "Enable or disable built-in and installed Krystal extensions",
            Self::Input => "Keyboard layout (ABNT2 / US) and desktop keybinding reference",
            Self::Session => "Idle screen lock timeout, DoNotDisturb, and config snapshots",
            Self::System => "Wayland compositor, host environment, and GPLv3 license info",
        }
    }

    /// Crystal SVG icon ID from `assets/manifest.json`.
    pub const fn icon_id(self) -> &'static str {
        match self {
            Self::Appearance => "app/colors",
            Self::Desktops => "app/display",
            Self::Sound => "app/kcmsound",
            Self::VoiceAi => "app/kmenu",
            Self::Plugins => "app/package_settings",
            Self::Input => "action/configure",
            Self::Session => "app/clock",
            Self::System => "app/utilities-system-monitor",
        }
    }

    /// Searchable keywords for filtering in the left tree.
    const fn keywords(self) -> &'static str {
        match self {
            Self::Appearance => {
                "appearance themes plastik liquid-glass aqua-fruit-2000 frutiger-aero externalsyncgenerator hinting rigidgrid smooth reduce_motion font ui_font mono_font noto inter jetbrains fira hack"
            }
            Self::Desktops => {
                "desktops displays virtual count animation slidehorizontal cuberotate crossfade zoomoutin instant krystal-displays wobbly compiz jelly_bounce magic_lamp zoom_fade burn_dissolve classic_compiz subtle super_jelly effects"
            }
            Self::Sound => {
                "sound audio equalizer eq volume mute flat rock jazz electronic vocal bassboost classical krystal-audio"
            }
            Self::VoiceAi => {
                "voice ai hub llm claude gemini cursor ollama superwhisper offline cloud language auto pt en super+d"
            }
            Self::Plugins => "plugins extensions toggle enable disable modules",
            Self::Input => "input keyboard shortcuts layout br abnt2 us keybindings",
            Self::Session => {
                "session lock power idle timeout donotdisturb notifications snapshot rollback"
            }
            Self::System => "system about krystal wayland os gplv3 version",
        }
    }

    /// Parses a CLI `--section <name>` argument into a [`ControlCategory`].
    pub fn from_section_name(name: &str) -> Option<Self> {
        let normalized = name.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        match normalized.as_str() {
            "appearance" | "themes" | "appearance-themes" => Some(Self::Appearance),
            "desktops" | "displays" | "desktops-displays" => Some(Self::Desktops),
            "sound" | "audio" | "equalizer" | "sound-equalizer" => Some(Self::Sound),
            "voiceai" | "voice-ai" | "ai" | "voice" | "voice-ai-hub" => Some(Self::VoiceAi),
            "plugins" | "extensions" | "plugins-extensions" => Some(Self::Plugins),
            "input" | "keyboard" | "shortcuts" | "keyboard-shortcuts" => Some(Self::Input),
            "session" | "lock" | "power" | "lock-power-session" => Some(Self::Session),
            "system" | "about" | "krystal" | "system-about-krystal" => Some(Self::System),
            _ => None,
        }
    }

    /// Returns `true` if this category matches `query` (case-insensitive).
    pub fn matches_query(self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        self.title().to_ascii_lowercase().contains(&q)
            || self.subtitle().to_ascii_lowercase().contains(&q)
            || self.keywords().contains(&q)
    }
}

/// Available visual theme presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    Plastik,
    LiquidGlass,
    AquaFruit2000,
    #[serde(rename = "frutiger-aero")]
    FrutigerAero,
    #[serde(rename = "dark-aero")]
    DarkAero,
    #[serde(rename = "metro")]
    Metro,
}

impl ThemePreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Plastik => "plastik",
            Self::LiquidGlass => "liquid-glass",
            Self::AquaFruit2000 => "aqua-fruit-2000",
            Self::FrutigerAero => "frutiger-aero",
            Self::DarkAero => "dark-aero",
            Self::Metro => "metro",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Plastik => Self::LiquidGlass,
            Self::LiquidGlass => Self::AquaFruit2000,
            Self::AquaFruit2000 => Self::FrutigerAero,
            Self::FrutigerAero => Self::DarkAero,
            Self::DarkAero => Self::Metro,
            Self::Metro => Self::Plastik,
        }
    }
}

/// Font hinting strategy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FontHintingMode {
    RigidGrid,
    Smooth,
}

impl FontHintingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RigidGrid => "RigidGrid",
            Self::Smooth => "Smooth",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::RigidGrid => Self::Smooth,
            Self::Smooth => Self::RigidGrid,
        }
    }
}

/// Virtual desktop switch animation style.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SwitchAnimation {
    SlideHorizontal,
    CubeRotate,
    CrossFade,
    ZoomOutIn,
    Instant,
}

impl SwitchAnimation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SlideHorizontal => "SlideHorizontal",
            Self::CubeRotate => "CubeRotate",
            Self::CrossFade => "CrossFade",
            Self::ZoomOutIn => "ZoomOutIn",
            Self::Instant => "Instant",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::SlideHorizontal => Self::CubeRotate,
            Self::CubeRotate => Self::CrossFade,
            Self::CrossFade => Self::ZoomOutIn,
            Self::ZoomOutIn => Self::Instant,
            Self::Instant => Self::SlideHorizontal,
        }
    }
}

/// Audio equalizer preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqPreset {
    Flat,
    Rock,
    Jazz,
    Electronic,
    Vocal,
    BassBoost,
    Classical,
}

impl EqPreset {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Rock => "Rock",
            Self::Jazz => "Jazz",
            Self::Electronic => "Electronic",
            Self::Vocal => "Vocal",
            Self::BassBoost => "BassBoost",
            Self::Classical => "Classical",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Flat => Self::Rock,
            Self::Rock => Self::Jazz,
            Self::Jazz => Self::Electronic,
            Self::Electronic => Self::Vocal,
            Self::Vocal => Self::BassBoost,
            Self::BassBoost => Self::Classical,
            Self::Classical => Self::Flat,
        }
    }
}

/// AI Hub LLM provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LlmProvider {
    Claude,
    Gemini,
    Cursor,
    Ollama,
}

impl LlmProvider {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Ollama => "ollama",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Claude => Self::Gemini,
            Self::Gemini => Self::Cursor,
            Self::Cursor => Self::Ollama,
            Self::Ollama => Self::Claude,
        }
    }
}

/// Superwhisper dictation processing mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SuperwhisperMode {
    Offline,
    OfflineLite,
    Cloud,
}

impl SuperwhisperMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::OfflineLite => "offline_lite",
            Self::Cloud => "cloud",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Offline => Self::OfflineLite,
            Self::OfflineLite => Self::Cloud,
            Self::Cloud => Self::Offline,
        }
    }
}

/// Voice dictation language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceLanguage {
    Auto,
    Pt,
    En,
}

impl VoiceLanguage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Pt => "pt",
            Self::En => "en",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Auto => Self::Pt,
            Self::Pt => Self::En,
            Self::En => Self::Auto,
        }
    }
}

/// Keyboard layout selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyboardLayout {
    #[serde(rename = "br/abnt2")]
    BrAbnt2,
    #[serde(rename = "us")]
    Us,
}

impl KeyboardLayout {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BrAbnt2 => "br/abnt2",
            Self::Us => "us",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::BrAbnt2 => Self::Us,
            Self::Us => Self::BrAbnt2,
        }
    }
}

/// Toggleable plugin entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginToggle {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

/// Curated open-source UI font families.
pub const UI_FONTS: [&str; 6] = [
    "Noto Sans",
    "Inter",
    "Liberation Sans",
    "DejaVu Sans",
    "IBM Plex Sans",
    "Ubuntu",
];

/// Curated open-source monospace font families.
pub const MONO_FONTS: [&str; 5] = [
    "JetBrains Mono",
    "Fira Code",
    "Hack",
    "IBM Plex Mono",
    "DejaVu Sans Mono",
];

fn next_font_in_list(current: &str, choices: &[&str]) -> String {
    let pos = choices.iter().position(|f| *f == current);
    match pos {
        Some(idx) => choices[(idx + 1) % choices.len()].to_string(),
        None => choices[0].to_string(),
    }
}

const WINDOW_DRAG_EFFECTS: [&str; 3] = ["wobbly", "jelly_bounce", "none"];
const WINDOW_OPEN_CLOSE_EFFECTS: [&str; 4] = ["magic_lamp", "zoom_fade", "burn_dissolve", "none"];
const WOBBLY_PRESETS: [&str; 3] = ["subtle", "classic_compiz", "super_jelly"];

fn default_wobbly_enabled() -> bool {
    true
}

fn default_window_drag_effect() -> String {
    "wobbly".to_string()
}

fn default_window_open_close_effect() -> String {
    "magic_lamp".to_string()
}

fn default_wobbly_preset() -> String {
    "classic_compiz".to_string()
}

fn default_wobbly_intensity() -> u8 {
    50
}

/// Maps a `0..=100` intensity percentage into `(stiffness, friction, max_offset_px)`.
///
/// Higher intensity lowers spring stiffness & friction while raising max offset, making
/// the wobbly effect looser and more pronounced.
pub fn wobbly_intensity_params(intensity: u8) -> (f32, f32, f32) {
    let t = (intensity.clamp(1, 100) as f32) / 100.0;
    let stiffness = 460.0 - t * 365.0; // 460 (firm) -> 95 (extreme jelly)
    let friction = 22.0 - t * 17.8; // 22.0 (damped) -> 4.2 (bouncy)
    let max_offset = 16.0 + t * 164.0; // 16px (subtle) -> 180px (extreme)
    (stiffness, friction, max_offset)
}

fn wobbly_intensity_label(intensity: u8) -> &'static str {
    match intensity {
        0 => "Off",
        1..=35 => "Light",
        36..=62 => "Classic Compiz",
        63..=87 => "Super Jelly",
        _ => "Extreme",
    }
}

fn preset_to_intensity(preset: &str) -> u8 {
    match preset {
        "subtle" => 25,
        "super_jelly" => 75,
        _ => 50,
    }
}

fn intensity_to_preset(intensity: u8) -> &'static str {
    match intensity {
        0..=35 => "subtle",
        36..=62 => "classic_compiz",
        _ => "super_jelly",
    }
}

fn window_drag_effect_label(value: &str) -> &'static str {
    match value {
        "wobbly" => "Wobbly",
        "jelly_bounce" => "JellyBounce",
        "none" => "None",
        _ => "Wobbly",
    }
}

fn window_open_close_effect_label(value: &str) -> &'static str {
    match value {
        "magic_lamp" => "MagicLamp",
        "zoom_fade" => "ZoomFade",
        "burn_dissolve" => "BurnDissolve",
        "none" => "None",
        _ => "MagicLamp",
    }
}

fn wobbly_preset_label(value: &str) -> &'static str {
    match value {
        "subtle" => "Subtle",
        "classic_compiz" => "Classic Compiz",
        "super_jelly" => "Super Jelly",
        _ => "Classic Compiz",
    }
}

/// Persisted configuration for `krystal-control` (`~/.config/krystal/control_center.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlCenterConfig {
    // Appearance
    pub theme_preset: ThemePreset,
    #[serde(default)]
    pub window_button_style: WindowButtonStyle,
    #[serde(default)]
    pub menu_shell_style: MenuShellStyle,
    #[serde(default)]
    pub menu_animation_style: MenuAnimationStyle,
    pub icon_theme: String,
    #[serde(default = "default_cursor_theme")]
    pub cursor_theme: String,
    #[serde(default)]
    pub cursor_preset: CursorPreset,
    #[serde(default)]
    pub cursor_material: CursorMaterial,
    #[serde(default)]
    pub cursor_size: u16,
    #[serde(default = "default_wallpaper_path")]
    pub wallpaper_path: String,
    #[serde(default)]
    pub wallpaper_fit: WallpaperFitMode,
    pub external_sync_generator: bool,
    pub hinting: FontHintingMode,
    pub reduce_motion: bool,
    pub ui_font: String,
    pub mono_font: String,
    // Desktops
    pub virtual_desktop_count: u8,
    pub switch_animation: SwitchAnimation,
    // Window Effects (Compiz)
    #[serde(default = "default_wobbly_enabled")]
    pub wobbly_enabled: bool,
    #[serde(default = "default_window_drag_effect")]
    pub window_drag_effect: String,
    #[serde(default = "default_window_open_close_effect")]
    pub window_open_close_effect: String,
    #[serde(default = "default_wobbly_preset")]
    pub wobbly_preset: String,
    #[serde(default = "default_wobbly_intensity")]
    pub wobbly_intensity: u8,
    // Sound
    pub master_volume: u8,
    pub muted: bool,
    pub eq_preset: EqPreset,
    // Voice & AI
    pub llm_provider: LlmProvider,
    pub superwhisper_mode: SuperwhisperMode,
    pub voice_language: VoiceLanguage,
    // Plugins
    pub plugins: Vec<PluginToggle>,
    // Input
    pub keyboard_layout: KeyboardLayout,
    // Session
    pub idle_lock_timeout_secs: u32,
    pub do_not_disturb: bool,
}

impl Default for ControlCenterConfig {
    fn default() -> Self {
        Self {
            theme_preset: ThemePreset::Plastik,
            window_button_style: WindowButtonStyle::PlastikBevel,
            menu_shell_style: MenuShellStyle::KrystalKicker,
            menu_animation_style: MenuAnimationStyle::Slide,
            icon_theme: "Krystal".to_string(),
            cursor_theme: default_cursor_theme(),
            cursor_preset: CursorPreset::KrystalAero,
            cursor_material: CursorMaterial::Vitrified,
            cursor_size: default_cursor_size(),
            wallpaper_path: default_wallpaper_path(),
            wallpaper_fit: WallpaperFitMode::Cover,
            external_sync_generator: true,
            hinting: FontHintingMode::RigidGrid,
            reduce_motion: false,
            ui_font: UI_FONTS[0].to_string(),
            mono_font: MONO_FONTS[0].to_string(),
            virtual_desktop_count: 4,
            switch_animation: SwitchAnimation::SlideHorizontal,
            wobbly_enabled: default_wobbly_enabled(),
            window_drag_effect: default_window_drag_effect(),
            window_open_close_effect: default_window_open_close_effect(),
            wobbly_preset: default_wobbly_preset(),
            wobbly_intensity: default_wobbly_intensity(),
            master_volume: 75,
            muted: false,
            eq_preset: EqPreset::Flat,
            llm_provider: LlmProvider::Claude,
            superwhisper_mode: SuperwhisperMode::Offline,
            voice_language: VoiceLanguage::Auto,
            plugins: vec![
                PluginToggle {
                    id: "org.krystal.calc-convert".to_string(),
                    name: "Calc & Unit Convert".to_string(),
                    enabled: true,
                },
                PluginToggle {
                    id: "org.krystal.lyrics-story".to_string(),
                    name: "Kadenza Lyrics Story".to_string(),
                    enabled: true,
                },
                PluginToggle {
                    id: "org.krystal.ai-summarize-rename".to_string(),
                    name: "Krate AI Summarize & Rename".to_string(),
                    enabled: true,
                },
                PluginToggle {
                    id: "org.krystal.clipboard-history".to_string(),
                    name: "Clipboard History".to_string(),
                    enabled: false,
                },
            ],
            keyboard_layout: KeyboardLayout::BrAbnt2,
            idle_lock_timeout_secs: 300,
            do_not_disturb: false,
        }
    }
}

impl ControlCenterConfig {
    /// Loads configuration from a TOML file.
    pub fn load_from_path(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let mut parsed: Self =
            toml::from_str(&raw).map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
        parsed.virtual_desktop_count = parsed.virtual_desktop_count.clamp(1, 8);
        parsed.master_volume = parsed.master_volume.min(100);
        if !WINDOW_DRAG_EFFECTS.contains(&parsed.window_drag_effect.as_str()) {
            parsed.window_drag_effect = default_window_drag_effect();
        }
        if !WINDOW_OPEN_CLOSE_EFFECTS.contains(&parsed.window_open_close_effect.as_str()) {
            parsed.window_open_close_effect = default_window_open_close_effect();
        }
        if !WOBBLY_PRESETS.contains(&parsed.wobbly_preset.as_str()) {
            parsed.wobbly_preset = default_wobbly_preset();
        }
        Ok(parsed)
    }

    /// Saves configuration to a TOML file, creating parent directories if needed.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| format!("failed to serialize control center config: {e}"))?;
        fs::write(path, serialized).map_err(|e| format!("failed to write {}: {e}", path.display()))
    }
}

/// Returns the default config path (`~/.config/krystal/control_center.toml`).
pub fn default_config_path() -> PathBuf {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from(".config"));
    base.join("krystal").join("control_center.toml")
}

/// Returns the default compositor IPC socket path (`$XDG_RUNTIME_DIR/krystal/compositor.sock`).
pub fn default_compositor_socket_path() -> PathBuf {
    if let Ok(runtime_dir) = env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir)
            .join("krystal")
            .join("compositor.sock")
    } else {
        PathBuf::from("/tmp/krystal-compositor.sock")
    }
}

/// Allowed font file extensions for user font installation via KControl.
pub const ALLOWED_FONT_EXTENSIONS: [&str; 4] = ["ttf", "otf", "ttc", "woff2"];

/// Returns the user font installation directory (`~/.local/share/fonts/krystal`).
pub fn user_fonts_dir() -> PathBuf {
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .unwrap_or_else(std::env::temp_dir);
    data_home.join("fonts").join("krystal")
}

/// Lists installed user font filenames in `dir`.
pub fn list_user_fonts(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut fonts: Vec<String> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if !p.is_file() {
                return None;
            }
            let ext = p.extension()?.to_string_lossy().to_ascii_lowercase();
            ALLOWED_FONT_EXTENSIONS
                .contains(&ext.as_str())
                .then(|| e.file_name().to_string_lossy().into_owned())
        })
        .collect();
    fonts.sort_by_key(|a| a.to_ascii_lowercase());
    fonts
}

/// Validates and installs a font file (`.ttf`/`.otf`/`.ttc`/`.woff2`) into `target_dir`,
/// then runs `fc-cache -f` (best-effort) so fontconfig detects it immediately.
pub fn install_font_file(src: &Path, target_dir: &Path) -> Result<PathBuf, String> {
    if !src.is_file() {
        return Err(format!("font file not found: {}", src.display()));
    }
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !ALLOWED_FONT_EXTENSIONS.contains(&ext.as_str()) {
        return Err(format!(
            "unsupported font extension '.{ext}' (allowed: {})",
            ALLOWED_FONT_EXTENSIONS.join(", ")
        ));
    }
    let file_name = src
        .file_name()
        .ok_or_else(|| "font path has no filename".to_string())?;
    fs::create_dir_all(target_dir)
        .map_err(|e| format!("failed to create {}: {e}", target_dir.display()))?;
    let dest = target_dir.join(file_name);
    fs::copy(src, &dest).map_err(|e| format!("failed to copy font to {}: {e}", dest.display()))?;
    let _ = std::process::Command::new("fc-cache")
        .args(["-f", &target_dir.to_string_lossy()])
        .output();
    Ok(dest)
}

/// Safely removes a user-installed font filename from `target_dir` and refreshes `fc-cache`.
pub fn uninstall_user_font(file_name: &str, target_dir: &Path) -> Result<(), String> {
    if file_name.is_empty()
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
    {
        return Err(format!("invalid font filename '{file_name}'"));
    }
    let target = target_dir.join(file_name);
    if !target.is_file() {
        return Err(format!("font not installed: {file_name}"));
    }
    fs::remove_file(&target).map_err(|e| format!("failed to remove {}: {e}", target.display()))?;
    let _ = std::process::Command::new("fc-cache")
        .args(["-f", &target_dir.to_string_lossy()])
        .output();
    Ok(())
}

fn default_cursor_theme() -> String {
    "default".to_string()
}

fn default_wallpaper_path() -> String {
    "krystal-bliss-aero.png".to_string()
}

/// Discovers installed PNG wallpapers across standard user and system paths.
pub fn discover_wallpapers() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        dirs.push(data_home.join("wallpapers"));
    } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/wallpapers"));
        dirs.push(home.join("Pictures/Wallpapers"));
        dirs.push(home.join("Pictures"));
    }
    dirs.push(PathBuf::from("/usr/share/krystal/wallpapers"));
    dirs.push(PathBuf::from("assets/wallpapers"));

    let mut found = vec!["krystal-bliss-aero.png".to_string()];
    for base in dirs {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase());
            if !matches!(ext.as_deref(), Some("png" | "jpg" | "jpeg" | "webp")) {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !found.iter().any(|existing| existing == name)
            {
                found.push(name.to_string());
            }
        }
    }
    found.sort();
    found
}

const fn default_cursor_size() -> u16 {
    24
}

/// Discovers installed XCursor themes (`<dir>/cursors/`) across standard XDG and system paths.
pub fn discover_cursor_themes() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        dirs.push(data_home.join("icons"));
    } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/icons"));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".icons"));
    }
    dirs.push(PathBuf::from("/usr/share/icons"));

    let mut found = vec!["default".to_string()];
    for base in dirs {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.join("cursors").is_dir() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !found.iter().any(|existing| existing == name)
            {
                found.push(name.to_string());
            }
        }
    }
    found.sort();
    found
}

/// Discovers Freedesktop Icon Theme Specification (`index.theme`) themes
/// installed in standard XDG/system paths plus `assets/icons`.
pub fn discover_icon_themes() -> Vec<String> {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from) {
        dirs.push(data_home.join("icons"));
    } else if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".local/share/icons"));
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        dirs.push(home.join(".icons"));
    }
    dirs.push(PathBuf::from("/usr/share/icons"));
    dirs.push(PathBuf::from("assets/icons"));

    let mut found = vec!["Krystal".to_string()];
    for base in dirs {
        let Ok(entries) = fs::read_dir(&base) else {
            continue;
        };
        for entry in entries.flatten() {
            let index_path = entry.path().join("index.theme");
            if !index_path.is_file() {
                continue;
            }
            let name = fs::read_to_string(&index_path)
                .ok()
                .and_then(|raw| {
                    raw.lines()
                        .find_map(|line| line.strip_prefix("Name=").map(|s| s.trim().to_string()))
                })
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned());
            if !found
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&name))
            {
                found.push(name);
            }
        }
    }
    found.sort_by_key(|a| (a != "Krystal", a.to_ascii_lowercase()));
    found
}

/// Discovers installed font families via `fc-list`, falling back to built-in open-source lists.
pub fn discover_system_fonts(monospace: bool) -> Vec<String> {
    let fallback: Vec<String> = if monospace {
        MONO_FONTS.iter().map(|s| (*s).to_string()).collect()
    } else {
        UI_FONTS.iter().map(|s| (*s).to_string()).collect()
    };

    let mut cmd = std::process::Command::new("fc-list");
    if monospace {
        cmd.arg(":mono");
    }
    cmd.args(["--format", "%{family}\n"]);
    let Ok(output) = cmd.output() else {
        return fallback;
    };
    if !output.status.success() {
        return fallback;
    }

    let mut names = fallback;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let primary = line.split(',').next().unwrap_or("").trim();
        if !primary.is_empty() && !names.iter().any(|n| n.eq_ignore_ascii_case(primary)) {
            names.push(primary.to_string());
        }
    }
    names
}

fn next_owned_in_list(current: &str, choices: &[String]) -> String {
    if choices.is_empty() {
        return current.to_string();
    }
    let idx = choices
        .iter()
        .position(|c| c.eq_ignore_ascii_case(current))
        .map(|i| (i + 1) % choices.len())
        .unwrap_or(0);
    choices[idx].clone()
}

/// Sends `theme.reloaded` over JSON-RPC 2.0 to trigger live hot-reload in the compositor/shell.
pub fn send_theme_reloaded_ipc(
    theme_id: &str,
    manifest_path: Option<&Path>,
    socket_path: &Path,
) -> Result<(), String> {
    let mut stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("failed to connect to {}: {e}", socket_path.display()))?;
    let timeout = Some(Duration::from_millis(250));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);

    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "theme.reloaded",
        "params": {
            "theme_id": theme_id,
            "manifest_path": manifest_path.map(|p| p.display().to_string()),
        }
    });
    let encoded = serde_json::to_string(&payload)
        .map_err(|e| format!("failed to serialize theme.reloaded: {e}"))?;
    stream
        .write_all(encoded.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("failed to write to {}: {e}", socket_path.display()))?;

    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    let _ = reader.read_line(&mut response_line);
    Ok(())
}

/// Sends `compositor.effects.set` over JSON-RPC 2.0 to `socket_path`.
pub fn send_effects_ipc(config: &ControlCenterConfig, socket_path: &Path) -> Result<(), String> {
    let mut stream = UnixStream::connect(socket_path)
        .map_err(|e| format!("failed to connect to {}: {e}", socket_path.display()))?;
    let timeout = Some(Duration::from_millis(250));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);

    let (stiffness, friction, max_offset_px) = wobbly_intensity_params(config.wobbly_intensity);
    let effect = if !config.wobbly_enabled || config.wobbly_intensity == 0 {
        "none"
    } else {
        config.window_drag_effect.as_str()
    };
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "compositor.effects.set",
        "params": {
            "effect": effect,
            "preset": "custom",
            "stiffness": stiffness,
            "friction": friction,
            "max_offset_px": max_offset_px,
            "wobbly_enabled": config.wobbly_enabled && config.wobbly_intensity > 0,
            "window_drag_effect": config.window_drag_effect,
            "window_open_close_effect": config.window_open_close_effect,
            "wobbly_preset": config.wobbly_preset,
            "wobbly_intensity": config.wobbly_intensity,
        }
    });
    let encoded = serde_json::to_string(&payload)
        .map_err(|e| format!("failed to serialize compositor.effects.set: {e}"))?;
    stream
        .write_all(encoded.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("failed to write to {}: {e}", socket_path.display()))?;

    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    let _ = reader.read_line(&mut response_line);
    Ok(())
}

/// Interactive actions triggered by clicking UI elements in [`ControlCenterApp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    FocusSearch,
    SelectCategory(ControlCategory),
    CycleThemePreset,
    CycleWindowButtonStyle,
    CycleMenuShellStyle,
    CycleMenuAnimationStyle,
    CycleIconTheme,
    CycleCursorTheme,
    SelectThemePreset(ThemePreset),
    SelectMenuShellStyle(MenuShellStyle),
    SelectWallpaperFit(WallpaperFitMode),
    CycleCursorPreset,
    CycleCursorMaterial,
    CycleCursorSize,
    CycleWallpaper,
    CycleWallpaperFit,
    ToggleExternalSync,
    CycleHinting,
    ToggleReduceMotion,
    CycleUiFont,
    CycleMonoFont,
    CycleDesktopCount,
    CycleSwitchAnimation,
    ToggleWobblyWindows,
    CycleWindowDragEffect,
    CycleWindowOpenCloseEffect,
    CycleWobblyPreset,
    SetWobblyIntensity(u8),
    LaunchDisplays,
    CycleMasterVolume,
    ToggleMute,
    CycleEqPreset,
    LaunchAudio,
    CycleLlmProvider,
    CycleSuperwhisperMode,
    CycleVoiceLanguage,
    TogglePlugin(usize),
    CycleKeyboardLayout,
    CycleIdleLockTimeout,
    ToggleDoNotDisturb,
    TriggerSnapshotRollback,
    Apply,
    Reset,
}

#[derive(Debug, Clone)]
struct Hitbox {
    rect: RenderRect,
    action: ControlAction,
}

/// Classic Krystal KControl window implementing [`WindowApp`].
pub struct ControlCenterApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    icon_cache: IconCache,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    config_path: PathBuf,
    config: ControlCenterConfig,
    selected_category: ControlCategory,
    search_query: String,
    search_focused: bool,
    dirty: bool,
    status_message: String,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    hitboxes: Vec<Hitbox>,
}

impl Default for ControlCenterApp {
    fn default() -> Self {
        Self::new(ThemeManifest::plastik_2026())
    }
}

impl ControlCenterApp {
    /// Creates a `ControlCenterApp` backed by `~/.config/krystal/control_center.toml`.
    pub fn new(manifest: ThemeManifest) -> Self {
        Self::with_config_path(manifest, default_config_path())
    }

    /// Creates a `ControlCenterApp` backed by a custom TOML file path.
    pub fn with_config_path(mut manifest: ThemeManifest, config_path: PathBuf) -> Self {
        let icon_cache = load_workspace_icon_cache();
        let config = if config_path.exists() {
            ControlCenterConfig::load_from_path(&config_path).unwrap_or_default()
        } else {
            ControlCenterConfig::default()
        };
        manifest.text.font_family = config.ui_font.clone();
        manifest.text.mono_family = config.mono_font.clone();
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);

        Self {
            manifest,
            renderer,
            text_engine,
            icon_cache,
            logical_width: 860,
            logical_height: 560,
            scale_factor: 1.0,
            config_path,
            config,
            selected_category: ControlCategory::Appearance,
            search_query: String::new(),
            search_focused: false,
            dirty: false,
            status_message: "Ready".to_string(),
            hovered_idx: None,
            pressed_idx: None,
            hitboxes: Vec::new(),
        }
    }

    /// Selects a category directly (e.g. from `--section <name>`).
    pub fn select_category(&mut self, category: ControlCategory) {
        self.selected_category = category;
        self.search_focused = false;
    }

    /// Returns the currently selected category.
    pub fn selected_category(&self) -> ControlCategory {
        self.selected_category
    }

    /// Sets the left-pane search query and updates selection if the current category is filtered out.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search_query = query.into();
        self.ensure_visible_selection();
    }

    /// Returns the current search query.
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Returns the categories matching the active search filter.
    pub fn filtered_categories(&self) -> Vec<ControlCategory> {
        ControlCategory::ALL
            .into_iter()
            .filter(|cat| cat.matches_query(&self.search_query))
            .collect()
    }

    /// Returns a reference to the active [`ThemeManifest`].
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns a reference to the current configuration.
    pub fn config(&self) -> &ControlCenterConfig {
        &self.config
    }

    /// Returns a mutable reference to the current configuration.
    pub fn config_mut(&mut self) -> &mut ControlCenterConfig {
        &mut self.config
    }

    /// Returns the backing TOML config path.
    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// Returns whether there are unsaved changes.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Returns the current status bar message.
    pub fn status_message(&self) -> &str {
        &self.status_message
    }

    /// Saves the current configuration to `config_path`, syncs external app configs when enabled,
    /// and notifies the compositor via `compositor.effects.set` + `theme.reloaded` when present.
    pub fn save_config(&mut self) -> Result<(), String> {
        self.apply_fonts_to_manifest();
        self.config.save_to_path(&self.config_path)?;
        self.dirty = false;

        if self.config.external_sync_generator
            && let Some(config_dir) = self.config_path.parent().and_then(Path::parent)
        {
            let sync_gen = theme_engine::ExternalSyncGenerator::new(&self.manifest, config_dir);
            if let Err(err) = sync_gen.sync_all() {
                tracing::warn!(%err, "failed to sync external app configs");
            }
        }

        let sock_path = default_compositor_socket_path();
        if sock_path.exists() {
            if let Err(err) = send_effects_ipc(&self.config, &sock_path) {
                tracing::warn!(%err, "failed to push compositor.effects.set IPC");
            }
            let manifest_candidate =
                PathBuf::from(format!("themes/{}.toml", self.config.theme_preset.as_str()));
            let manifest_opt = manifest_candidate
                .is_file()
                .then_some(manifest_candidate.as_path());
            if let Err(err) =
                send_theme_reloaded_ipc(self.config.theme_preset.as_str(), manifest_opt, &sock_path)
            {
                tracing::warn!(%err, "failed to push theme.reloaded IPC");
            }
        }
        self.status_message = format!("Saved & applied {}", self.config_path.display());
        Ok(())
    }

    /// Resets the configuration to defaults.
    pub fn reset_config(&mut self) {
        self.config = ControlCenterConfig::default();
        self.apply_fonts_to_manifest();
        self.dirty = true;
        self.status_message = "Reset to defaults (click Apply to save)".to_string();
    }

    fn apply_fonts_to_manifest(&mut self) {
        self.manifest.window_button_style = self.config.window_button_style;
        self.manifest.text.font_family = self.config.ui_font.clone();
        self.manifest.text.mono_family = self.config.mono_font.clone();
        self.renderer = VectorThemeRenderer::new(self.manifest.clone());
        self.text_engine = TextEngine::from_manifest(&self.manifest);
    }

    /// Executes an interactive control action.
    pub fn trigger_action(&mut self, action: ControlAction) {
        match action {
            ControlAction::FocusSearch => {
                self.search_focused = true;
            }
            ControlAction::SelectCategory(cat) => {
                self.selected_category = cat;
                self.search_focused = false;
                self.status_message = cat.title().to_string();
            }
            ControlAction::CycleThemePreset => {
                self.config.theme_preset = self.config.theme_preset.next();
                self.mark_modified();
            }
            ControlAction::SelectThemePreset(preset) => {
                self.config.theme_preset = preset;
                self.manifest = ThemeManifest::builtin_preset(preset.as_str());
                self.apply_fonts_to_manifest();
                self.mark_modified();
            }
            ControlAction::SelectMenuShellStyle(style) => {
                self.config.menu_shell_style = style;
                self.mark_modified();
            }
            ControlAction::SelectWallpaperFit(fit) => {
                self.config.wallpaper_fit = fit;
                self.mark_modified();
            }
            ControlAction::CycleWindowButtonStyle => {
                self.config.window_button_style = self.config.window_button_style.next();
                self.apply_fonts_to_manifest();
                self.mark_modified();
            }
            ControlAction::CycleMenuShellStyle => {
                self.config.menu_shell_style = self.config.menu_shell_style.next();
                self.mark_modified();
            }
            ControlAction::CycleMenuAnimationStyle => {
                self.config.menu_animation_style = self.config.menu_animation_style.next();
                self.mark_modified();
            }
            ControlAction::CycleIconTheme => {
                let themes = discover_icon_themes();
                self.config.icon_theme = next_owned_in_list(&self.config.icon_theme, &themes);
                self.mark_modified();
            }
            ControlAction::CycleCursorTheme => {
                let cursors = discover_cursor_themes();
                self.config.cursor_theme = next_owned_in_list(&self.config.cursor_theme, &cursors);
                self.mark_modified();
            }
            ControlAction::CycleCursorPreset => {
                self.config.cursor_preset = self.config.cursor_preset.next();
                self.config.cursor_theme = self.config.cursor_preset.as_str().to_string();
                self.mark_modified();
            }
            ControlAction::CycleCursorMaterial => {
                self.config.cursor_material = self.config.cursor_material.next();
                self.mark_modified();
            }
            ControlAction::CycleCursorSize => {
                self.config.cursor_size = match self.config.cursor_size {
                    16 => 24,
                    24 => 32,
                    32 => 48,
                    _ => 16,
                };
                self.mark_modified();
            }
            ControlAction::CycleWallpaper => {
                let wallpapers = discover_wallpapers();
                self.config.wallpaper_path =
                    next_owned_in_list(&self.config.wallpaper_path, &wallpapers);
                self.mark_modified();
            }
            ControlAction::CycleWallpaperFit => {
                self.config.wallpaper_fit = self.config.wallpaper_fit.next();
                self.mark_modified();
            }
            ControlAction::ToggleExternalSync => {
                self.config.external_sync_generator = !self.config.external_sync_generator;
                self.mark_modified();
            }
            ControlAction::CycleHinting => {
                self.config.hinting = self.config.hinting.next();
                self.mark_modified();
            }
            ControlAction::ToggleReduceMotion => {
                self.config.reduce_motion = !self.config.reduce_motion;
                self.mark_modified();
            }
            ControlAction::CycleUiFont => {
                let fonts = discover_system_fonts(false);
                self.config.ui_font = next_owned_in_list(&self.config.ui_font, &fonts);
                self.apply_fonts_to_manifest();
                self.mark_modified();
            }
            ControlAction::CycleMonoFont => {
                let fonts = discover_system_fonts(true);
                self.config.mono_font = next_owned_in_list(&self.config.mono_font, &fonts);
                self.apply_fonts_to_manifest();
                self.mark_modified();
            }
            ControlAction::CycleDesktopCount => {
                self.config.virtual_desktop_count = (self.config.virtual_desktop_count % 8) + 1;
                self.mark_modified();
            }
            ControlAction::CycleSwitchAnimation => {
                self.config.switch_animation = self.config.switch_animation.next();
                self.mark_modified();
            }
            ControlAction::ToggleWobblyWindows => {
                self.config.wobbly_enabled = !self.config.wobbly_enabled;
                self.mark_modified();
            }
            ControlAction::CycleWindowDragEffect => {
                self.config.window_drag_effect =
                    next_font_in_list(&self.config.window_drag_effect, &WINDOW_DRAG_EFFECTS);
                self.mark_modified();
            }
            ControlAction::CycleWindowOpenCloseEffect => {
                self.config.window_open_close_effect = next_font_in_list(
                    &self.config.window_open_close_effect,
                    &WINDOW_OPEN_CLOSE_EFFECTS,
                );
                self.mark_modified();
            }
            ControlAction::CycleWobblyPreset => {
                self.config.wobbly_preset =
                    next_font_in_list(&self.config.wobbly_preset, &WOBBLY_PRESETS);
                self.config.wobbly_intensity = preset_to_intensity(&self.config.wobbly_preset);
                self.mark_modified();
                let _ = send_effects_ipc(&self.config, &default_compositor_socket_path());
            }
            ControlAction::SetWobblyIntensity(level) => {
                let clamped = level.min(100);
                self.config.wobbly_intensity = clamped;
                self.config.wobbly_enabled = clamped > 0;
                self.config.wobbly_preset = intensity_to_preset(clamped).to_string();
                self.mark_modified();
                let _ = send_effects_ipc(&self.config, &default_compositor_socket_path());
            }
            ControlAction::LaunchDisplays => {
                self.launch_helper_binary("krystal-displays");
            }
            ControlAction::CycleMasterVolume => {
                self.config.master_volume = match self.config.master_volume {
                    0..=24 => 25,
                    25..=49 => 50,
                    50..=74 => 75,
                    75..=99 => 100,
                    _ => 0,
                };
                self.mark_modified();
            }
            ControlAction::ToggleMute => {
                self.config.muted = !self.config.muted;
                self.mark_modified();
            }
            ControlAction::CycleEqPreset => {
                self.config.eq_preset = self.config.eq_preset.next();
                self.mark_modified();
            }
            ControlAction::LaunchAudio => {
                self.launch_helper_binary("krystal-audio");
            }
            ControlAction::CycleLlmProvider => {
                self.config.llm_provider = self.config.llm_provider.next();
                self.mark_modified();
            }
            ControlAction::CycleSuperwhisperMode => {
                self.config.superwhisper_mode = self.config.superwhisper_mode.next();
                self.mark_modified();
            }
            ControlAction::CycleVoiceLanguage => {
                self.config.voice_language = self.config.voice_language.next();
                self.mark_modified();
            }
            ControlAction::TogglePlugin(idx) => {
                if let Some(plugin) = self.config.plugins.get_mut(idx) {
                    plugin.enabled = !plugin.enabled;
                    self.mark_modified();
                }
            }
            ControlAction::CycleKeyboardLayout => {
                self.config.keyboard_layout = self.config.keyboard_layout.next();
                self.mark_modified();
            }
            ControlAction::CycleIdleLockTimeout => {
                self.config.idle_lock_timeout_secs = match self.config.idle_lock_timeout_secs {
                    60 => 180,
                    180 => 300,
                    300 => 600,
                    600 => 900,
                    900 => 1800,
                    1800 => 0,
                    _ => 60,
                };
                self.mark_modified();
            }
            ControlAction::ToggleDoNotDisturb => {
                self.config.do_not_disturb = !self.config.do_not_disturb;
                self.mark_modified();
            }
            ControlAction::TriggerSnapshotRollback => {
                self.status_message = "Snapshot & rollback check queued".to_string();
            }
            ControlAction::Apply => {
                if let Err(err) = self.save_config() {
                    self.status_message = err;
                }
            }
            ControlAction::Reset => {
                self.reset_config();
            }
        }
    }

    fn mark_modified(&mut self) {
        self.dirty = true;
        self.status_message = "Modified (click Apply to save)".to_string();
    }

    fn ensure_visible_selection(&mut self) {
        let visible = self.filtered_categories();
        if !visible.is_empty() && !visible.contains(&self.selected_category) {
            self.selected_category = visible[0];
        }
    }

    fn launch_helper_binary(&mut self, bin_name: &str) {
        match Command::new(bin_name).spawn() {
            Ok(_) => self.status_message = format!("Launched {bin_name}"),
            Err(err) => self.status_message = format!("{bin_name} unavailable: {err}"),
        }
    }

    fn render_left_pane(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        pane_rect: RenderRect,
    ) -> Result<(), ThemeError> {
        let panel_px =
            self.renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Panel, pane_rect)?;
        composite_pixmap(pixmap, &panel_px, pane_rect.x, pane_rect.y);

        let pad = (metrics.padding * 0.75).round().max(4.0) as i32;
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);
        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let accent_col = parse_hex_color(&self.manifest.colors.accent)?;
        let highlight_col = parse_hex_color(&self.manifest.colors.highlight)?;
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;
        let on_accent_rgba = parse_rgba_bytes(&self.manifest.colors.text_on_accent)?;

        let inner_w = (pane_rect.width as i32 - pad * 2).max(1) as u32;
        let search_h = (metrics.base_font_px * 2.1).round().max(24.0) as u32;
        let search_rect = RenderRect {
            x: pane_rect.x + pad,
            y: pane_rect.y + pad,
            width: inner_w,
            height: search_h,
        };
        let search_stroke = if self.search_focused {
            accent_col
        } else {
            border_col
        };
        draw_rounded_box(
            pixmap,
            search_rect,
            radius,
            surface_col,
            Some((search_stroke, border_w)),
        );
        self.hitboxes.push(Hitbox {
            rect: search_rect,
            action: ControlAction::FocusSearch,
        });

        let icon_logical = self.manifest.metrics.icon_sizes.small.round().max(16.0) as u32;
        if let Ok(find_icon) =
            self.icon_cache
                .get_or_load_icon("action/edit-find", icon_logical, ctx.scale_factor)
        {
            let ix = search_rect.x + pad / 2;
            let iy = search_rect.y + ((search_h as i32 - find_icon.height() as i32) / 2).max(0);
            composite_pixmap(pixmap, &find_icon, ix, iy);
        }

        let style = TextStyle::from_manifest(&self.manifest);
        let search_text = if self.search_query.is_empty() {
            "Filter modules..."
        } else {
            self.search_query.as_str()
        };
        let search_rgba = if self.search_query.is_empty() {
            muted_rgba
        } else {
            text_rgba
        };
        let text_offset_x = search_rect.x + pad + (metrics.icon_small.round() as i32);
        let text_y =
            search_rect.y + ((search_h as i32 - metrics.base_font_px.round() as i32) / 2).max(0);
        draw_text(
            pixmap,
            &mut self.text_engine,
            search_text,
            &style,
            ctx.scale_factor,
            search_rgba,
            text_offset_x,
            text_y,
        );

        let visible = self.filtered_categories();
        let row_h = (metrics.base_font_px * 2.35).round().max(28.0) as i32;
        let row_gap = (pad / 2).max(2);
        let mut cur_y = search_rect.y + search_h as i32 + pad;
        let max_y = pane_rect.y + pane_rect.height as i32 - pad;

        if visible.is_empty() {
            draw_text(
                pixmap,
                &mut self.text_engine,
                "No matching modules",
                &style,
                ctx.scale_factor,
                muted_rgba,
                pane_rect.x + pad,
                cur_y,
            );
            return Ok(());
        }

        for cat in visible {
            if cur_y + row_h > max_y {
                break;
            }
            let row_rect = RenderRect {
                x: pane_rect.x + pad,
                y: cur_y,
                width: inner_w,
                height: row_h as u32,
            };
            let hit_idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox {
                rect: row_rect,
                action: ControlAction::SelectCategory(cat),
            });

            let selected = cat == self.selected_category;
            let hovered = self.hovered_idx == Some(hit_idx);
            if selected {
                draw_rounded_box(pixmap, row_rect, radius, accent_col, None);
            } else if hovered {
                let hover_fill = Color::from_rgba(
                    highlight_col.red(),
                    highlight_col.green(),
                    highlight_col.blue(),
                    0.28,
                )
                .unwrap_or(highlight_col);
                draw_rounded_box(
                    pixmap,
                    row_rect,
                    radius,
                    hover_fill,
                    Some((border_col, border_w)),
                );
            }

            let mut label_x = row_rect.x + pad / 2;
            if let Ok(icon_px) =
                self.icon_cache
                    .get_or_load_icon(cat.icon_id(), icon_logical, ctx.scale_factor)
            {
                let iy = row_rect.y + ((row_h - icon_px.height() as i32) / 2).max(0);
                composite_pixmap(pixmap, &icon_px, label_x, iy);
                label_x += icon_px.width() as i32 + pad / 2;
            }

            let label_rgba = if selected { on_accent_rgba } else { text_rgba };
            let ly = row_rect.y + ((row_h - metrics.base_font_px.round() as i32) / 2).max(0);
            draw_text(
                pixmap,
                &mut self.text_engine,
                cat.title(),
                &style,
                ctx.scale_factor,
                label_rgba,
                label_x,
                ly,
            );

            cur_y += row_h + row_gap;
        }

        Ok(())
    }

    fn render_right_pane(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        pane_rect: RenderRect,
    ) -> Result<(), ThemeError> {
        let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
        let is_dark = is_metro || self.manifest.preset.contains("dark");
        let r = if is_metro {
            0.0
        } else {
            10.0 * ctx.scale_factor
        };
        if is_metro {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                pixmap,
                pane_rect.x as f32,
                pane_rect.y as f32,
                pane_rect.width as f32,
                pane_rect.height as f32,
                0.0,
                Color::from_rgba8(32, 32, 32, 252),
                Color::from_rgba8(24, 24, 24, 252),
                Some((Color::from_rgba8(62, 62, 62, 255), 1.0)),
            );
        } else if is_dark {
            theme_engine::aero_kit::draw_aero_frame(
                pixmap,
                pane_rect.x as f32,
                pane_rect.y as f32,
                pane_rect.width as f32,
                pane_rect.height as f32,
                r,
                Color::from_rgba8(18, 40, 66, 242),
                Color::from_rgba8(10, 24, 42, 248),
                ctx.scale_factor,
                40,
            );
        } else {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                pixmap,
                pane_rect.x as f32,
                pane_rect.y as f32,
                pane_rect.width as f32,
                pane_rect.height as f32,
                r,
                Color::from_rgba8(248, 252, 255, 252),
                Color::from_rgba8(232, 243, 252, 252),
                Some((Color::from_rgba8(168, 206, 236, 220), 1.0)),
            );
        }

        let pad = metrics.padding.round().max(8.0) as i32;
        let inner_x = pane_rect.x + pad;
        let inner_w = (pane_rect.width as i32 - pad * 2).max(1) as u32;
        let cat = self.selected_category;

        let icon_med_logical = self
            .manifest
            .metrics
            .icon_sizes
            .medium
            .round()
            .clamp(16.0, 96.0) as u32;
        let mut header_text_x = inner_x;
        let header_y = pane_rect.y + pad;
        if let Ok(cat_icon) =
            self.icon_cache
                .get_or_load_icon(cat.icon_id(), icon_med_logical, ctx.scale_factor)
        {
            composite_pixmap(pixmap, &cat_icon, inner_x, header_y);
            header_text_x += cat_icon.width() as i32 + pad;
        }

        let subtitle_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(
            self.manifest.text.type_scale.subtitle_pt / self.manifest.text.base_size_pt.max(1.0),
        );
        let body_style = TextStyle::from_manifest(&self.manifest);
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;

        draw_text(
            pixmap,
            &mut self.text_engine,
            cat.title(),
            &subtitle_style,
            ctx.scale_factor,
            text_rgba,
            header_text_x,
            header_y,
        );
        draw_text(
            pixmap,
            &mut self.text_engine,
            cat.subtitle(),
            &body_style,
            ctx.scale_factor,
            muted_rgba,
            header_text_x,
            header_y + (metrics.base_font_px * 1.45).round() as i32,
        );

        let footer_h = (metrics.base_font_px * 2.4).round().max(30.0) as i32;
        let footer_y = pane_rect.y + pane_rect.height as i32 - pad - footer_h;
        let mut cur_y =
            header_y + (metrics.icon_medium.max(metrics.base_font_px * 2.8)).round() as i32 + pad;

        // KDS Visual Appearance Gallery: 6 Theme Cards + 6 Menu/Dock Pills + 6 Wallpaper Fit Pills
        if cat == ControlCategory::Appearance {
            cur_y = self.render_appearance_visual_gallery(
                pixmap,
                ctx,
                metrics,
                inner_x,
                cur_y,
                inner_w,
                footer_y - pad,
            )?;
        }

        // Wayflex Wobbly Intensity Slider & 5 Level Pills
        if cat == ControlCategory::Desktops {
            cur_y = self.render_wobbly_intensity_controls(
                pixmap,
                ctx,
                inner_x,
                cur_y,
                inner_w,
                footer_y - pad,
            )?;
        }

        let row_h = (metrics.base_font_px * 2.45).round().max(28.0) as i32;
        let row_gap = (pad / 2).max(4);

        let items = self.build_category_rows(cat);
        for item in items {
            if cat == ControlCategory::Appearance
                && matches!(
                    item.label.as_str(),
                    "Theme Preset" | "Start Menu / Dock Style" | "Wallpaper Fit"
                )
            {
                continue;
            }
            if cur_y + row_h > footer_y - pad / 2 {
                break;
            }
            let row_rect = RenderRect {
                x: inner_x,
                y: cur_y,
                width: inner_w,
                height: row_h as u32,
            };
            self.render_setting_row(pixmap, ctx, metrics, row_rect, &item)?;
            cur_y += row_h + row_gap;
        }

        self.render_footer(
            pixmap,
            ctx,
            metrics,
            inner_x,
            footer_y,
            inner_w,
            footer_h as u32,
        )?;
        Ok(())
    }

    /// Renders the interactive Wobbly Windows intensity slider and 5 level pills (`wayflex`).
    #[allow(clippy::too_many_arguments)]
    fn render_wobbly_intensity_controls(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        x: i32,
        mut y: i32,
        w: u32,
        max_y: i32,
    ) -> Result<i32, ThemeError> {
        let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
        let block_h = ctx.scale_px_rounded(88.0) as i32;
        if y + block_h > max_y {
            return Ok(y);
        }

        let small_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.86);
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;
        let active_level = if self.config.wobbly_enabled {
            self.config.wobbly_intensity.min(100)
        } else {
            0
        };
        let (stiffness, friction, max_offset) = wobbly_intensity_params(active_level);

        let header = format!(
            "Wobbly Intensity: {}% ({})  ·  stiffness {:.0} / friction {:.1} / offset {:.0}px",
            active_level,
            wobbly_intensity_label(active_level),
            stiffness,
            friction,
            max_offset
        );
        draw_text(
            pixmap,
            &mut self.text_engine,
            &header,
            &small_style,
            ctx.scale_factor,
            text_rgba,
            x,
            y,
        );
        y += ctx.scale_px_rounded(22.0) as i32;

        // Visual progress track + draggable-step hitboxes (10 clickable segments 0..100%)
        let track_h = ctx.scale_px_rounded(12.0).max(8) as f32;
        let track_r = if is_metro { 0.0 } else { track_h * 0.5 };
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            pixmap,
            x as f32,
            y as f32,
            w as f32,
            track_h,
            track_r,
            Color::from_rgba8(180, 204, 224, 150),
            Color::from_rgba8(152, 180, 204, 170),
            Some((Color::from_rgba8(120, 154, 186, 200), 1.0)),
        );
        let fill_w = (w as f32 * (active_level as f32 / 100.0)).max(if active_level > 0 {
            track_h
        } else {
            0.0
        });
        if fill_w > 0.5 {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                pixmap,
                x as f32,
                y as f32,
                fill_w,
                track_h,
                track_r,
                Color::from_rgba8(56, 189, 248, 255),
                Color::from_rgba8(0, 110, 201, 255),
                None,
            );
        }
        // Thumb knob
        let thumb_d = ctx.scale_px_rounded(18.0) as f32;
        let thumb_x =
            (x as f32 + fill_w - thumb_d * 0.5).clamp(x as f32, x as f32 + w as f32 - thumb_d);
        let thumb_y = y as f32 + (track_h - thumb_d) * 0.5;
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            pixmap,
            thumb_x,
            thumb_y,
            thumb_d,
            thumb_d,
            if is_metro { 0.0 } else { thumb_d * 0.5 },
            Color::from_rgba8(255, 255, 255, 255),
            Color::from_rgba8(224, 240, 255, 255),
            Some((Color::from_rgba8(0, 110, 201, 235), 1.5)),
        );

        let steps = 10u32;
        let step_w = (w / steps).max(1);
        for i in 0..steps {
            let level = ((i + 1) * 10).min(100) as u8;
            self.hitboxes.push(Hitbox {
                rect: RenderRect {
                    x: x + (i * step_w) as i32,
                    y: y - ctx.scale_px_rounded(4.0) as i32,
                    width: step_w,
                    height: track_h as u32 + ctx.scale_px_rounded(10.0),
                },
                action: ControlAction::SetWobblyIntensity(level),
            });
        }
        y += track_h as i32 + ctx.scale_px_rounded(14.0) as i32;

        // 5 preset intensity pills laid out with `wayflex` pure Flexbox
        use theme_engine::wayflex::prelude as wf;
        let scale = ctx.scale_factor.max(0.5);
        let levels: [(u8, &str); 5] = [
            (0, "Off (0%)"),
            (25, "Light (25%)"),
            (50, "Classic (50%)"),
            (75, "Jelly (75%)"),
            (100, "Extreme (100%)"),
        ];
        let pill_row: wf::Node = wf::row()
            .tw("w-full flex-wrap content-start")
            .gap(6.0)
            .children(levels.iter().map(|(lvl, _)| {
                wf::div()
                    .id(format!("wobbly_lvl_{lvl}"))
                    .tw("flex-1 min-w-[82px]")
                    .h(wf::Dim::Px(28.0))
            }));
        let layout = wf::compute_layout(&pill_row, (w as f32 / scale).max(1.0), 120.0, scale);
        let mut max_bottom = y;

        for (lvl, label) in levels {
            let Some(node) = layout.find_by_id(&format!("wobbly_lvl_{lvl}")) else {
                continue;
            };
            let mut rect =
                theme_engine::wayflex_ui::physical_to_render_rect(layout.physical_rect(node.rect));
            rect.x += x;
            rect.y += y;
            max_bottom = max_bottom.max(rect.y + rect.height as i32);

            let selected = active_level == lvl;
            let hit_idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox {
                rect,
                action: ControlAction::SetWobblyIntensity(lvl),
            });
            let hovered = self.hovered_idx == Some(hit_idx);
            let r = if is_metro {
                0.0
            } else {
                6.0 * ctx.scale_factor
            };
            let (top_c, bot_c, border_c, fg) = if selected {
                (
                    Color::from_rgba8(56, 189, 248, 255),
                    Color::from_rgba8(0, 110, 201, 255),
                    Color::from_rgba8(0, 78, 148, 240),
                    [255, 255, 255, 255],
                )
            } else if hovered {
                (
                    Color::from_rgba8(224, 242, 254, 245),
                    Color::from_rgba8(190, 224, 248, 245),
                    Color::from_rgba8(56, 189, 248, 220),
                    text_rgba,
                )
            } else {
                (
                    Color::from_rgba8(255, 255, 255, 210),
                    Color::from_rgba8(228, 238, 248, 210),
                    Color::from_rgba8(152, 184, 214, 190),
                    muted_rgba,
                )
            };
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                pixmap,
                rect.x as f32,
                rect.y as f32,
                rect.width as f32,
                rect.height as f32,
                r,
                top_c,
                bot_c,
                Some((border_c, 1.0)),
            );
            draw_text(
                pixmap,
                &mut self.text_engine,
                label,
                &small_style,
                ctx.scale_factor,
                fg,
                rect.x + ctx.scale_px_rounded(8.0) as i32,
                rect.y + ctx.scale_px_rounded(6.0) as i32,
            );
        }

        Ok(max_bottom + ctx.scale_px_rounded(12.0) as i32)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_appearance_visual_gallery(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        x: i32,
        mut y: i32,
        w: u32,
        max_y: i32,
    ) -> Result<i32, ThemeError> {
        let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;
        let small_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.84);
        let gap = ctx.scale_px_rounded(8.0) as i32;
        let card_r = if is_metro {
            0.0
        } else {
            7.0 * ctx.scale_factor
        };

        // 1. Theme Preset Cards (6 live cards across full width)
        let card_h = ctx.scale_px_rounded(66.0) as i32;
        if y + card_h + ctx.scale_px_rounded(20.0) as i32 <= max_y {
            draw_text(
                pixmap,
                &mut self.text_engine,
                "Theme Presets (Click to Live Preview)",
                &small_style,
                ctx.scale_factor,
                muted_rgba,
                x,
                y,
            );
            y += ctx.scale_px_rounded(18.0) as i32;

            let themes: [(ThemePreset, &str, Color, Color, Color); 6] = [
                (
                    ThemePreset::FrutigerAero,
                    "Frutiger Aero",
                    Color::from_rgba8(48, 174, 240, 255),
                    Color::from_rgba8(14, 102, 180, 255),
                    Color::from_rgba8(82, 214, 118, 255),
                ),
                (
                    ThemePreset::DarkAero,
                    "Dark Aero",
                    Color::from_rgba8(16, 46, 82, 255),
                    Color::from_rgba8(6, 18, 36, 255),
                    Color::from_rgba8(56, 189, 248, 255),
                ),
                (
                    ThemePreset::LiquidGlass,
                    "Liquid Glass",
                    Color::from_rgba8(152, 206, 248, 255),
                    Color::from_rgba8(66, 134, 208, 255),
                    Color::from_rgba8(232, 246, 255, 255),
                ),
                (
                    ThemePreset::AquaFruit2000,
                    "Aqua 2000",
                    Color::from_rgba8(66, 198, 232, 255),
                    Color::from_rgba8(0, 122, 176, 255),
                    Color::from_rgba8(255, 96, 88, 255),
                ),
                (
                    ThemePreset::Plastik,
                    "Plastik",
                    Color::from_rgba8(98, 152, 212, 255),
                    Color::from_rgba8(58, 102, 156, 255),
                    Color::from_rgba8(236, 240, 246, 255),
                ),
                (
                    ThemePreset::Metro,
                    "Metro",
                    Color::from_rgba8(32, 32, 32, 255),
                    Color::from_rgba8(20, 20, 20, 255),
                    Color::from_rgba8(0, 110, 201, 255),
                ),
            ];
            // Pure-Flexbox wrapping gallery powered by `wayflex` (3×2 or 2×3 automatically,
            // zero CSS Grid and zero squeezed labels).
            use theme_engine::wayflex::prelude as wf;
            let scale = ctx.scale_factor.max(0.5);
            let logical_w = (w as f32 / scale).max(1.0);
            let logical_gap = (gap as f32 / scale).max(6.0);
            let logical_card_h = 56.0_f32;
            let card_row: wf::Node = wf::row()
                .tw("w-full flex-wrap content-start")
                .gap(logical_gap)
                .children(themes.iter().enumerate().map(|(idx, _)| {
                    wf::div()
                        .id(format!("theme_card_{idx}"))
                        .tw("w-[138px] grow")
                        .h(wf::Dim::Px(logical_card_h))
                }));
            let cards_layout = wf::compute_layout(&card_row, logical_w, 400.0, scale);
            let mut max_bottom_y = y;

            for (idx, (preset, label, top_col, bot_col, badge_col)) in
                themes.into_iter().enumerate()
            {
                let Some(card_node) = cards_layout.find_by_id(&format!("theme_card_{idx}")) else {
                    continue;
                };
                let mut rect = theme_engine::wayflex_ui::physical_to_render_rect(
                    cards_layout.physical_rect(card_node.rect),
                );
                rect.x += x;
                rect.y += y;
                max_bottom_y = max_bottom_y.max(rect.y + rect.height as i32);

                let hit_idx = self.hitboxes.len();
                self.hitboxes.push(Hitbox {
                    rect,
                    action: ControlAction::SelectThemePreset(preset),
                });
                let selected = self.config.theme_preset == preset;
                let hovered = self.hovered_idx == Some(hit_idx);
                let r_local = if preset == ThemePreset::Metro {
                    0.0
                } else {
                    card_r
                };
                let border = if selected {
                    Some((Color::from_rgba8(56, 189, 248, 255), 2.5 * ctx.scale_factor))
                } else if hovered {
                    Some((
                        Color::from_rgba8(120, 200, 248, 230),
                        1.5 * ctx.scale_factor,
                    ))
                } else {
                    Some((Color::from_rgba8(140, 174, 204, 180), 1.0))
                };
                theme_engine::aero_kit::fill_vertical_gradient_rect(
                    pixmap,
                    rect.x as f32,
                    rect.y as f32,
                    rect.width as f32,
                    rect.height as f32,
                    r_local,
                    top_col,
                    bot_col,
                    border,
                );
                // Mini accent pill inside preview swatch
                let swatch_h = ctx.scale_px_rounded(8.0) as f32;
                theme_engine::aero_kit::fill_vertical_gradient_rect(
                    pixmap,
                    rect.x as f32 + 8.0 * ctx.scale_factor,
                    rect.y as f32 + 8.0 * ctx.scale_factor,
                    (rect.width as f32 * 0.42).max(16.0),
                    swatch_h,
                    if preset == ThemePreset::Metro {
                        0.0
                    } else {
                        swatch_h * 0.5
                    },
                    badge_col,
                    badge_col,
                    None,
                );
                let title_str = if selected {
                    format!("✓ {label}")
                } else {
                    label.to_string()
                };
                draw_text(
                    pixmap,
                    &mut self.text_engine,
                    &title_str,
                    &small_style,
                    ctx.scale_factor,
                    [255, 255, 255, 255],
                    rect.x + ctx.scale_px_rounded(8.0) as i32,
                    rect.y + rect.height as i32 - ctx.scale_px_rounded(22.0) as i32,
                );
            }
            y = max_bottom_y + ctx.scale_px_rounded(12.0) as i32;
        }

        // 2. Menu / Dock Era Pills
        let pill_h = ctx.scale_px_rounded(28.0) as i32;
        if y + pill_h + ctx.scale_px_rounded(20.0) as i32 <= max_y {
            draw_text(
                pixmap,
                &mut self.text_engine,
                "Start Menu & Dock Era",
                &small_style,
                ctx.scale_factor,
                muted_rgba,
                x,
                y,
            );
            y += ctx.scale_px_rounded(18.0) as i32;

            let styles = [
                (MenuShellStyle::WinVista, "Vista/7"),
                (MenuShellStyle::WinXp, "Win XP"),
                (MenuShellStyle::Win95, "Win 95"),
                (MenuShellStyle::Win8Start, "Win 8"),
                (MenuShellStyle::MacOsDock, "macOS"),
                (MenuShellStyle::KrystalKicker, "Kicker"),
            ];
            let count = styles.len() as i32;
            let pill_w = ((w as i32 - gap * (count - 1)) / count).max(36) as u32;
            for (idx, (style, label)) in styles.into_iter().enumerate() {
                let px = x + (idx as i32) * (pill_w as i32 + gap);
                let rect = RenderRect {
                    x: px,
                    y,
                    width: pill_w,
                    height: pill_h as u32,
                };
                let hit_idx = self.hitboxes.len();
                self.hitboxes.push(Hitbox {
                    rect,
                    action: ControlAction::SelectMenuShellStyle(style),
                });
                let active = self.config.menu_shell_style == style;
                let hovered = self.hovered_idx == Some(hit_idx);
                if active {
                    theme_engine::aero_kit::draw_aero_bevel_button(
                        pixmap,
                        rect.x as f32,
                        rect.y as f32,
                        rect.width as f32,
                        rect.height as f32,
                        card_r,
                        Color::from_rgba8(64, 178, 246, 250),
                        Color::from_rgba8(14, 110, 201, 250),
                        Color::from_rgba8(120, 212, 255, 255),
                        ctx.scale_factor,
                    );
                } else {
                    theme_engine::aero_kit::fill_vertical_gradient_rect(
                        pixmap,
                        rect.x as f32,
                        rect.y as f32,
                        rect.width as f32,
                        rect.height as f32,
                        card_r,
                        if hovered {
                            Color::from_rgba8(190, 224, 250, 220)
                        } else if is_metro {
                            Color::from_rgba8(44, 44, 44, 255)
                        } else {
                            Color::from_rgba8(236, 246, 254, 235)
                        },
                        if is_metro {
                            Color::from_rgba8(38, 38, 38, 255)
                        } else {
                            Color::from_rgba8(216, 234, 248, 235)
                        },
                        Some((Color::from_rgba8(148, 186, 218, 200), 1.0)),
                    );
                }
                draw_text(
                    pixmap,
                    &mut self.text_engine,
                    label,
                    &small_style,
                    ctx.scale_factor,
                    if active {
                        [255, 255, 255, 255]
                    } else {
                        text_rgba
                    },
                    rect.x + ctx.scale_px_rounded(8.0) as i32,
                    rect.y + ((pill_h - metrics.base_font_px.round() as i32) / 2).max(2),
                );
            }
            y += pill_h + ctx.scale_px_rounded(10.0) as i32;
        }

        // 3. Wallpaper Fit Mode Pills
        if y + pill_h + ctx.scale_px_rounded(20.0) as i32 <= max_y {
            draw_text(
                pixmap,
                &mut self.text_engine,
                "Wallpaper Fit Mode",
                &small_style,
                ctx.scale_factor,
                muted_rgba,
                x,
                y,
            );
            y += ctx.scale_px_rounded(18.0) as i32;

            let fits = [
                (WallpaperFitMode::Cover, "Cover"),
                (WallpaperFitMode::Contain, "Contain"),
                (WallpaperFitMode::Stretch, "Stretch"),
                (WallpaperFitMode::Center, "Center"),
                (WallpaperFitMode::Tile, "Tile"),
                (WallpaperFitMode::Zoom, "Zoom"),
            ];
            let count = fits.len() as i32;
            let pill_w = ((w as i32 - gap * (count - 1)) / count).max(36) as u32;
            for (idx, (fit, label)) in fits.into_iter().enumerate() {
                let px = x + (idx as i32) * (pill_w as i32 + gap);
                let rect = RenderRect {
                    x: px,
                    y,
                    width: pill_w,
                    height: pill_h as u32,
                };
                let hit_idx = self.hitboxes.len();
                self.hitboxes.push(Hitbox {
                    rect,
                    action: ControlAction::SelectWallpaperFit(fit),
                });
                let active = self.config.wallpaper_fit == fit;
                let hovered = self.hovered_idx == Some(hit_idx);
                if active {
                    theme_engine::aero_kit::draw_aero_bevel_button(
                        pixmap,
                        rect.x as f32,
                        rect.y as f32,
                        rect.width as f32,
                        rect.height as f32,
                        card_r,
                        Color::from_rgba8(64, 178, 246, 250),
                        Color::from_rgba8(14, 110, 201, 250),
                        Color::from_rgba8(120, 212, 255, 255),
                        ctx.scale_factor,
                    );
                } else {
                    theme_engine::aero_kit::fill_vertical_gradient_rect(
                        pixmap,
                        rect.x as f32,
                        rect.y as f32,
                        rect.width as f32,
                        rect.height as f32,
                        card_r,
                        if hovered {
                            Color::from_rgba8(190, 224, 250, 220)
                        } else if is_metro {
                            Color::from_rgba8(44, 44, 44, 255)
                        } else {
                            Color::from_rgba8(236, 246, 254, 235)
                        },
                        if is_metro {
                            Color::from_rgba8(38, 38, 38, 255)
                        } else {
                            Color::from_rgba8(216, 234, 248, 235)
                        },
                        Some((Color::from_rgba8(148, 186, 218, 200), 1.0)),
                    );
                }
                draw_text(
                    pixmap,
                    &mut self.text_engine,
                    label,
                    &small_style,
                    ctx.scale_factor,
                    if active {
                        [255, 255, 255, 255]
                    } else {
                        text_rgba
                    },
                    rect.x + ctx.scale_px_rounded(8.0) as i32,
                    rect.y + ((pill_h - metrics.base_font_px.round() as i32) / 2).max(2),
                );
            }
            y += pill_h + ctx.scale_px_rounded(10.0) as i32;
        }

        Ok(y)
    }

    fn build_category_rows(&self, cat: ControlCategory) -> Vec<SettingRow> {
        let cfg = &self.config;
        match cat {
            ControlCategory::Appearance => vec![
                SettingRow::interactive(
                    "Theme Preset",
                    cfg.theme_preset.as_str(),
                    ControlAction::CycleThemePreset,
                ),
                SettingRow::interactive(
                    "Wallpaper",
                    &cfg.wallpaper_path,
                    ControlAction::CycleWallpaper,
                ),
                SettingRow::interactive(
                    "Wallpaper Fit",
                    cfg.wallpaper_fit.label(),
                    ControlAction::CycleWallpaperFit,
                ),
                SettingRow::interactive(
                    "Window Button Style",
                    cfg.window_button_style.label(),
                    ControlAction::CycleWindowButtonStyle,
                ),
                SettingRow::interactive(
                    "Start Menu / Dock Style",
                    cfg.menu_shell_style.label(),
                    ControlAction::CycleMenuShellStyle,
                ),
                SettingRow::interactive(
                    "Menu Animation",
                    cfg.menu_animation_style.label(),
                    ControlAction::CycleMenuAnimationStyle,
                ),
                SettingRow::interactive(
                    "Icon Theme (XDG)",
                    &cfg.icon_theme,
                    ControlAction::CycleIconTheme,
                ),
                SettingRow::interactive(
                    "Cursor Style (Built-In)",
                    cfg.cursor_preset.label(),
                    ControlAction::CycleCursorPreset,
                ),
                SettingRow::interactive(
                    "Cursor Finish",
                    cfg.cursor_material.label(),
                    ControlAction::CycleCursorMaterial,
                ),
                SettingRow::interactive(
                    "Cursor Theme (XCursor)",
                    &cfg.cursor_theme,
                    ControlAction::CycleCursorTheme,
                ),
                SettingRow::interactive(
                    "Cursor Size",
                    &format!("{} px", cfg.cursor_size),
                    ControlAction::CycleCursorSize,
                ),
                SettingRow::interactive(
                    "ExternalSyncGenerator",
                    bool_label(cfg.external_sync_generator),
                    ControlAction::ToggleExternalSync,
                ),
                SettingRow::interactive(
                    "Font Hinting",
                    cfg.hinting.as_str(),
                    ControlAction::CycleHinting,
                ),
                SettingRow::interactive("UI Font", &cfg.ui_font, ControlAction::CycleUiFont),
                SettingRow::interactive(
                    "Monospace Font",
                    &cfg.mono_font,
                    ControlAction::CycleMonoFont,
                ),
                SettingRow::info(
                    "User Fonts Folder",
                    &format!(
                        "{} installed ({})",
                        list_user_fonts(&user_fonts_dir()).len(),
                        user_fonts_dir().display()
                    ),
                ),
                SettingRow::interactive(
                    "Reduce Motion",
                    bool_label(cfg.reduce_motion),
                    ControlAction::ToggleReduceMotion,
                ),
            ],
            ControlCategory::Desktops => vec![
                SettingRow::interactive(
                    "Virtual Desktops (1..=8)",
                    &cfg.virtual_desktop_count.to_string(),
                    ControlAction::CycleDesktopCount,
                ),
                SettingRow::interactive(
                    "Switch Animation",
                    cfg.switch_animation.as_str(),
                    ControlAction::CycleSwitchAnimation,
                ),
                SettingRow::interactive(
                    "Wobbly Windows",
                    bool_label(cfg.wobbly_enabled),
                    ControlAction::ToggleWobblyWindows,
                ),
                SettingRow::interactive(
                    "Window Drag Effect",
                    window_drag_effect_label(&cfg.window_drag_effect),
                    ControlAction::CycleWindowDragEffect,
                ),
                SettingRow::interactive(
                    "Open / Close / Minimize Effect",
                    window_open_close_effect_label(&cfg.window_open_close_effect),
                    ControlAction::CycleWindowOpenCloseEffect,
                ),
                SettingRow::interactive(
                    "Wobbly Stiffness",
                    wobbly_preset_label(&cfg.wobbly_preset),
                    ControlAction::CycleWobblyPreset,
                ),
                SettingRow::action_button(
                    "Display Configuration",
                    "Launch krystal-displays",
                    ControlAction::LaunchDisplays,
                ),
            ],
            ControlCategory::Sound => vec![
                SettingRow::interactive(
                    "Master Volume",
                    &format!("{}%", cfg.master_volume),
                    ControlAction::CycleMasterVolume,
                ),
                SettingRow::interactive(
                    "Mute Output",
                    bool_label(cfg.muted),
                    ControlAction::ToggleMute,
                ),
                SettingRow::interactive(
                    "Equalizer Preset",
                    cfg.eq_preset.as_str(),
                    ControlAction::CycleEqPreset,
                ),
                SettingRow::action_button(
                    "Audio Mixer",
                    "Launch krystal-audio",
                    ControlAction::LaunchAudio,
                ),
            ],
            ControlCategory::VoiceAi => vec![
                SettingRow::interactive(
                    "LLM Provider",
                    cfg.llm_provider.as_str(),
                    ControlAction::CycleLlmProvider,
                ),
                SettingRow::interactive(
                    "Superwhisper Mode",
                    cfg.superwhisper_mode.as_str(),
                    ControlAction::CycleSuperwhisperMode,
                ),
                SettingRow::interactive(
                    "Dictation Language",
                    cfg.voice_language.as_str(),
                    ControlAction::CycleVoiceLanguage,
                ),
                SettingRow::info(
                    "Push-to-Talk Shortcut",
                    "Super+D (Global AI Hub & Dictation)",
                ),
            ],
            ControlCategory::Plugins => cfg
                .plugins
                .iter()
                .enumerate()
                .map(|(idx, plugin)| {
                    SettingRow::interactive(
                        &plugin.name,
                        if plugin.enabled {
                            "Enabled"
                        } else {
                            "Disabled"
                        },
                        ControlAction::TogglePlugin(idx),
                    )
                })
                .collect(),
            ControlCategory::Input => vec![
                SettingRow::interactive(
                    "Keyboard Layout",
                    cfg.keyboard_layout.as_str(),
                    ControlAction::CycleKeyboardLayout,
                ),
                SettingRow::info(
                    "Keybindings Config",
                    "~/.config/krystal/bindings.toml / bindings.conf",
                ),
                SettingRow::info(
                    "Terminal & Launcher",
                    "Super+Return Terminal | Alt+F2 / Super+Space KRunner",
                ),
                SettingRow::info(
                    "Window Management",
                    "Super+Q Close | Super+T/F/Arrows Tiling | Alt+Tab Switcher",
                ),
                SettingRow::info(
                    "Virtual Desktops",
                    "Super+1..8 Switch | Ctrl+Alt+Arrows Prev/Next",
                ),
                SettingRow::info(
                    "Session & System",
                    "Super+Alt+Space Power Menu | Super+L Lock | Print Screenshot",
                ),
                SettingRow::info(
                    "Voice & Media",
                    "Super+D Superwhisper | XF86Audio* Volume/Media",
                ),
            ],
            ControlCategory::Session => vec![
                SettingRow::interactive(
                    "Idle Lock Timeout",
                    &format_timeout(cfg.idle_lock_timeout_secs),
                    ControlAction::CycleIdleLockTimeout,
                ),
                SettingRow::interactive(
                    "DoNotDisturb Notifications",
                    bool_label(cfg.do_not_disturb),
                    ControlAction::ToggleDoNotDisturb,
                ),
                SettingRow::action_button(
                    "System State",
                    "Snapshot / Rollback",
                    ControlAction::TriggerSnapshotRollback,
                ),
            ],
            ControlCategory::System => vec![
                SettingRow::info("Desktop Environment", "Krystal / krystal (Wayland)"),
                SettingRow::info("OS / Platform", std::env::consts::OS),
                SettingRow::info("License", "GPL-3.0-only"),
                SettingRow::info("Config File", &self.config_path.display().to_string()),
            ],
        }
    }

    fn render_setting_row(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        row_rect: RenderRect,
        row: &SettingRow,
    ) -> Result<(), ThemeError> {
        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;
        let style = TextStyle::from_manifest(&self.manifest);
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);

        draw_rounded_box(
            pixmap,
            row_rect,
            radius,
            surface_col,
            Some((border_col, border_w)),
        );

        let pad = (metrics.padding * 0.75).round().max(4.0) as i32;
        let label_y = row_rect.y
            + ((row_rect.height as i32 - metrics.base_font_px.round() as i32) / 2).max(0);
        draw_text(
            pixmap,
            &mut self.text_engine,
            &row.label,
            &style,
            ctx.scale_factor,
            text_rgba,
            row_rect.x + pad,
            label_y,
        );

        let btn_w = (row_rect.width as f32 * 0.42).round().max(90.0) as u32;
        let btn_h = (row_rect.height as i32 - (pad / 2).max(2) * 2).max(20) as u32;
        let btn_rect = RenderRect {
            x: row_rect.x + row_rect.width as i32 - btn_w as i32 - pad / 2,
            y: row_rect.y + ((row_rect.height as i32 - btn_h as i32) / 2).max(0),
            width: btn_w,
            height: btn_h,
        };

        if let Some(action) = row.action {
            let hit_idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox {
                rect: row_rect,
                action,
            });
            let hovered = self.hovered_idx == Some(hit_idx);
            let pressed = self.pressed_idx == Some(hit_idx);
            render_themed_button(
                pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                btn_rect,
                &row.value,
                pressed,
                hovered,
                row.is_primary_action,
            )?;
        } else {
            draw_text(
                pixmap,
                &mut self.text_engine,
                &row.value,
                &style,
                ctx.scale_factor,
                muted_rgba,
                btn_rect.x,
                label_y,
            );
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn render_footer(
        &mut self,
        pixmap: &mut Pixmap,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
    ) -> Result<(), ThemeError> {
        let style = TextStyle::from_manifest(&self.manifest);
        let status_rgba = if self.dirty {
            parse_rgba_bytes(&self.manifest.colors.accent)?
        } else {
            parse_rgba_bytes(&self.manifest.colors.text_muted)?
        };
        let status_y = y + ((h as i32 - metrics.base_font_px.round() as i32) / 2).max(0);
        draw_text(
            pixmap,
            &mut self.text_engine,
            &self.status_message,
            &style,
            ctx.scale_factor,
            status_rgba,
            x,
            status_y,
        );

        let btn_w = (metrics.base_font_px * 6.0).round().max(72.0) as u32;
        let gap = (metrics.padding * 0.6).round().max(6.0) as i32;
        let apply_rect = RenderRect {
            x: x + w as i32 - btn_w as i32,
            y,
            width: btn_w,
            height: h,
        };
        let reset_rect = RenderRect {
            x: apply_rect.x - gap - btn_w as i32,
            y,
            width: btn_w,
            height: h,
        };

        let reset_idx = self.hitboxes.len();
        self.hitboxes.push(Hitbox {
            rect: reset_rect,
            action: ControlAction::Reset,
        });
        render_themed_button(
            pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            reset_rect,
            "Reset",
            self.pressed_idx == Some(reset_idx),
            self.hovered_idx == Some(reset_idx),
            false,
        )?;

        let apply_idx = self.hitboxes.len();
        self.hitboxes.push(Hitbox {
            rect: apply_rect,
            action: ControlAction::Apply,
        });
        render_themed_button(
            pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            apply_rect,
            "Apply",
            self.pressed_idx == Some(apply_idx),
            self.hovered_idx == Some(apply_idx),
            true,
        )?;

        Ok(())
    }
}

struct SettingRow {
    label: String,
    value: String,
    action: Option<ControlAction>,
    is_primary_action: bool,
}

impl SettingRow {
    fn interactive(label: &str, value: &str, action: ControlAction) -> Self {
        Self {
            label: label.to_string(),
            value: value.to_string(),
            action: Some(action),
            is_primary_action: false,
        }
    }

    fn action_button(label: &str, button_label: &str, action: ControlAction) -> Self {
        Self {
            label: label.to_string(),
            value: button_label.to_string(),
            action: Some(action),
            is_primary_action: true,
        }
    }

    fn info(label: &str, value: &str) -> Self {
        Self {
            label: label.to_string(),
            value: value.to_string(),
            action: None,
            is_primary_action: false,
        }
    }
}

fn bool_label(v: bool) -> &'static str {
    if v { "Enabled" } else { "Disabled" }
}

fn format_timeout(secs: u32) -> String {
    if secs == 0 {
        "Disabled".to_string()
    } else if secs < 60 {
        format!("{secs}s")
    } else {
        format!("{}m ({secs}s)", secs / 60)
    }
}

fn load_workspace_icon_cache() -> IconCache {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Some(root) = manifest_dir.parent().and_then(Path::parent)
        && root.join("assets").join("manifest.json").exists()
        && let Ok(cache) = IconCache::from_workspace_root(root)
    {
        return cache;
    }
    if let Ok(cwd) = env::current_dir()
        && cwd.join("assets").join("manifest.json").exists()
        && let Ok(cache) = IconCache::from_workspace_root(&cwd)
    {
        return cache;
    }
    IconCache::new()
}

impl WindowApp for ControlCenterApp {
    fn title(&self) -> &str {
        "Krystal Control Center"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let mut pixmap = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| ThemeError::Render("failed to allocate control center pixmap".into()))?;
        self.hitboxes.clear();

        // KDS v1.1 Zero-Double-Titlebar rule: compositor draws the real SSD titlebar & buttons.
        // Paint a full-bleed KDS Aero/Metro surface across 100% of the viewport.
        let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
        let w = ctx.physical_width as f32;
        let h = ctx.physical_height as f32;
        if is_metro {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut pixmap,
                0.0,
                0.0,
                w,
                h,
                0.0,
                tiny_skia::Color::from_rgba8(29, 29, 29, 255),
                tiny_skia::Color::from_rgba8(22, 22, 22, 255),
                None,
            );
        } else {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                &mut pixmap,
                0.0,
                0.0,
                w,
                h,
                0.0,
                tiny_skia::Color::from_rgba8(240, 248, 255, 255),
                tiny_skia::Color::from_rgba8(222, 237, 250, 255),
                None,
            );
        }

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let pad_logical = (metrics.padding / ctx.scale_factor.max(0.5)).max(8.0);
        let scale = ctx.scale_factor.max(0.5);
        let logical_w = (ctx.physical_width as f32 / scale).max(1.0);
        let logical_h = (ctx.physical_height as f32 / scale).max(1.0);

        // Pure-Flexbox 2-column layout powered by `wayflex` (zero manual pixel math).
        use theme_engine::wayflex::prelude as wf;
        let cc_tree: wf::Node = wf::row()
            .tw("w-full h-full")
            .p(pad_logical)
            .gap(pad_logical)
            .children([
                wf::col()
                    .id("cc.left")
                    .tw("w-[27%] min-w-[200px] max-w-[270px] shrink-0 h-full"),
                wf::col().id("cc.right").tw("flex-1 min-w-0 h-full"),
            ]);
        let cc_layout = wf::compute_layout(&cc_tree, logical_w, logical_h, scale);
        let left_rect = theme_engine::wayflex_ui::physical_to_render_rect(
            cc_layout.physical_rect(cc_layout.find_by_id("cc.left").expect("cc.left").rect),
        );
        let right_rect = theme_engine::wayflex_ui::physical_to_render_rect(
            cc_layout.physical_rect(cc_layout.find_by_id("cc.right").expect("cc.right").rect),
        );

        self.render_left_pane(&mut pixmap, ctx, &metrics, left_rect)?;
        self.render_right_pane(&mut pixmap, ctx, &metrics, right_rect)?;
        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let px = (event.x as f32 * self.scale_factor).round() as i32;
        let py = (event.y as f32 * self.scale_factor).round() as i32;
        let hit = self
            .hitboxes
            .iter()
            .position(|hb| rect_contains(hb.rect, px, py));

        match event.kind {
            WindowPointerKind::Motion => {
                if self.hovered_idx != hit {
                    self.hovered_idx = hit;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                if self.hovered_idx.is_some() || self.pressed_idx.is_some() {
                    self.hovered_idx = None;
                    self.pressed_idx = None;
                    return true;
                }
                false
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                self.pressed_idx = hit;
                hit.is_some()
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let was_pressed = self.pressed_idx.take();
                if let Some(idx) = hit
                    && was_pressed == Some(idx)
                    && let Some(hb) = self.hitboxes.get(idx).cloned()
                {
                    self.trigger_action(hb.action);
                    return true;
                }
                was_pressed.is_some()
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }

        match event.keysym {
            KEYSYM_ESCAPE => {
                if !self.search_query.is_empty() {
                    self.search_query.clear();
                    self.ensure_visible_selection();
                    return true;
                }
                false
            }
            KEYSYM_BACKSPACE => {
                if !self.search_query.is_empty() {
                    self.search_query.pop();
                    self.ensure_visible_selection();
                    return true;
                }
                false
            }
            KEYSYM_UP => {
                let visible = self.filtered_categories();
                if let Some(pos) = visible.iter().position(|c| *c == self.selected_category)
                    && pos > 0
                {
                    self.selected_category = visible[pos - 1];
                    return true;
                }
                false
            }
            KEYSYM_DOWN => {
                let visible = self.filtered_categories();
                if let Some(pos) = visible.iter().position(|c| *c == self.selected_category)
                    && pos + 1 < visible.len()
                {
                    self.selected_category = visible[pos + 1];
                    return true;
                }
                false
            }
            KEYSYM_RETURN | KEYSYM_KP_ENTER => {
                self.search_focused = false;
                true
            }
            _ => {
                if let Some(utf8) = event.utf8.as_deref()
                    && !event.modifiers.ctrl
                    && !event.modifiers.alt
                    && !event.modifiers.logo
                    && utf8.chars().all(|c| !c.is_control())
                {
                    self.search_focused = true;
                    self.search_query.push_str(utf8);
                    self.ensure_visible_selection();
                    return true;
                }
                false
            }
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    fn temp_config_path(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("krystal_control_{name}_{nanos}.toml"))
    }

    fn workspace_theme(file: &str) -> ThemeManifest {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("themes")
            .join(file);
        let raw = fs::read_to_string(&path).expect("read theme preset");
        ThemeManifest::from_toml_str(&raw).expect("parse theme preset")
    }

    #[test]
    fn category_switching_and_section_lookup() {
        let mut app = ControlCenterApp::with_config_path(
            ThemeManifest::plastik_2026(),
            temp_config_path("cat_switch"),
        );
        assert_eq!(app.selected_category(), ControlCategory::Appearance);

        for cat in ControlCategory::ALL {
            app.select_category(cat);
            assert_eq!(app.selected_category(), cat);
        }

        assert_eq!(
            ControlCategory::from_section_name("voice-ai"),
            Some(ControlCategory::VoiceAi)
        );
        assert_eq!(
            ControlCategory::from_section_name("Sound"),
            Some(ControlCategory::Sound)
        );
        assert_eq!(ControlCategory::from_section_name("nonexistent"), None);
    }

    #[test]
    fn search_filtering_updates_visible_categories_and_selection() {
        let mut app = ControlCenterApp::with_config_path(
            ThemeManifest::plastik_2026(),
            temp_config_path("search"),
        );
        assert_eq!(app.filtered_categories().len(), 8);

        app.set_search_query("equalizer");
        assert_eq!(app.filtered_categories(), vec![ControlCategory::Sound]);
        assert_eq!(app.selected_category(), ControlCategory::Sound);

        app.set_search_query("superwhisper");
        assert_eq!(app.filtered_categories(), vec![ControlCategory::VoiceAi]);
        assert_eq!(app.selected_category(), ControlCategory::VoiceAi);

        app.set_search_query("zzzz_no_match");
        assert!(app.filtered_categories().is_empty());

        app.set_search_query("");
        assert_eq!(app.filtered_categories().len(), 8);
    }

    #[test]
    fn config_toml_save_and_load_round_trip() {
        let path = temp_config_path("roundtrip");
        let mut cfg = ControlCenterConfig::default();
        cfg.theme_preset = ThemePreset::FrutigerAero;
        cfg.external_sync_generator = false;
        cfg.hinting = FontHintingMode::Smooth;
        cfg.reduce_motion = true;
        cfg.virtual_desktop_count = 6;
        cfg.switch_animation = SwitchAnimation::CubeRotate;
        cfg.master_volume = 50;
        cfg.muted = true;
        cfg.eq_preset = EqPreset::Electronic;
        cfg.llm_provider = LlmProvider::Ollama;
        cfg.superwhisper_mode = SuperwhisperMode::Cloud;
        cfg.voice_language = VoiceLanguage::Pt;
        cfg.keyboard_layout = KeyboardLayout::Us;
        cfg.idle_lock_timeout_secs = 900;
        cfg.do_not_disturb = true;
        cfg.plugins[0].enabled = false;

        cfg.save_to_path(&path).expect("save config TOML");
        let loaded = ControlCenterConfig::load_from_path(&path).expect("load config TOML");
        assert_eq!(loaded, cfg);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn interactive_value_toggling_and_apply_reset() {
        let path = temp_config_path("toggle");
        let mut app =
            ControlCenterApp::with_config_path(ThemeManifest::plastik_2026(), path.clone());

        app.trigger_action(ControlAction::CycleThemePreset);
        assert_eq!(app.config().theme_preset, ThemePreset::LiquidGlass);
        assert!(app.is_dirty());

        app.trigger_action(ControlAction::ToggleExternalSync);
        assert!(!app.config().external_sync_generator);

        app.trigger_action(ControlAction::CycleDesktopCount);
        assert_eq!(app.config().virtual_desktop_count, 5);

        app.trigger_action(ControlAction::CycleLlmProvider);
        assert_eq!(app.config().llm_provider, LlmProvider::Gemini);

        app.trigger_action(ControlAction::TogglePlugin(0));
        assert!(!app.config().plugins[0].enabled);

        app.trigger_action(ControlAction::ToggleDoNotDisturb);
        assert!(app.config().do_not_disturb);

        app.trigger_action(ControlAction::Apply);
        assert!(!app.is_dirty());
        let reloaded = ControlCenterConfig::load_from_path(&path).expect("reload saved TOML");
        assert_eq!(reloaded, *app.config());

        app.trigger_action(ControlAction::Reset);
        assert_eq!(*app.config(), ControlCenterConfig::default());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn ui_and_mono_font_cycling_and_persistence() {
        let path = temp_config_path("fonts");
        let mut app =
            ControlCenterApp::with_config_path(ThemeManifest::plastik_2026(), path.clone());

        assert_eq!(app.config().ui_font, "Noto Sans");
        assert_eq!(app.config().mono_font, "JetBrains Mono");
        assert_eq!(app.manifest().text.font_family, "Noto Sans");
        assert_eq!(app.manifest().text.mono_family, "JetBrains Mono");

        // Cycle UI font through the curated list.
        app.trigger_action(ControlAction::CycleUiFont);
        assert_eq!(app.config().ui_font, "Inter");
        assert_eq!(app.manifest().text.font_family, "Inter");

        app.trigger_action(ControlAction::CycleUiFont);
        assert_eq!(app.config().ui_font, "Liberation Sans");

        // Cycle Monospace font.
        app.trigger_action(ControlAction::CycleMonoFont);
        assert_eq!(app.config().mono_font, "Fira Code");
        assert_eq!(app.manifest().text.mono_family, "Fira Code");

        // Apply and reload from disk to verify persistence & manifest application.
        app.trigger_action(ControlAction::Apply);
        let reloaded =
            ControlCenterApp::with_config_path(ThemeManifest::plastik_2026(), path.clone());
        assert_eq!(reloaded.config().ui_font, "Liberation Sans");
        assert_eq!(reloaded.config().mono_font, "Fira Code");
        assert_eq!(reloaded.manifest().text.font_family, "Liberation Sans");
        assert_eq!(reloaded.manifest().text.mono_family, "Fira Code");

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn headless_render_across_all_themes_and_scales() {
        let presets = [
            "plastik.toml",
            "liquid-glass.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
        ];
        let scales = [1.0_f32, 1.5_f32];

        for preset in presets {
            let manifest = workspace_theme(preset);
            for scale in scales {
                let mut app = ControlCenterApp::with_config_path(
                    manifest.clone(),
                    temp_config_path("headless"),
                );
                for cat in ControlCategory::ALL {
                    app.select_category(cat);
                    let pixmap = WindowHost::render_once_headless(&mut app, 860, 560, scale)
                        .expect("headless render");
                    assert_eq!(pixmap.width(), (860.0 * scale).round() as u32);
                    assert_eq!(pixmap.height(), (560.0 * scale).round() as u32);
                }
            }
        }
    }

    #[test]
    fn input_category_displays_keybindings_path_and_summary() {
        let path = temp_config_path("input-keybinds");
        let app = ControlCenterApp::with_config_path(ThemeManifest::plastik_2026(), path.clone());
        let rows = app.build_category_rows(ControlCategory::Input);
        let summary: String = rows
            .iter()
            .map(|r| format!("{}: {}", r.label, r.value))
            .collect::<Vec<_>>()
            .join("\n");

        for expected in [
            "~/.config/krystal/bindings.toml",
            "bindings.conf",
            "Super+Return",
            "Super+Q",
            "Super+1..8",
            "Super+T/F/Arrows",
            "Alt+Tab",
            "Alt+F2",
            "Super+Space",
            "Super+Alt+Space",
            "Super+D",
            "Super+L",
            "Print",
            "XF86Audio*",
        ] {
            assert!(
                summary.contains(expected),
                "Input category missing '{expected}' in:\n{summary}"
            );
        }

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn compiz_window_effects_toggling_cycling_and_persistence() {
        let path = temp_config_path("compiz-effects");
        let mut app =
            ControlCenterApp::with_config_path(ThemeManifest::plastik_2026(), path.clone());

        assert!(app.config().wobbly_enabled);
        assert_eq!(app.config().window_drag_effect, "wobbly");
        assert_eq!(app.config().window_open_close_effect, "magic_lamp");
        assert_eq!(app.config().wobbly_preset, "classic_compiz");

        app.trigger_action(ControlAction::ToggleWobblyWindows);
        assert!(!app.config().wobbly_enabled);
        assert!(app.is_dirty());

        app.trigger_action(ControlAction::CycleWindowDragEffect);
        assert_eq!(app.config().window_drag_effect, "jelly_bounce");
        app.trigger_action(ControlAction::CycleWindowDragEffect);
        assert_eq!(app.config().window_drag_effect, "none");
        app.trigger_action(ControlAction::CycleWindowDragEffect);
        assert_eq!(app.config().window_drag_effect, "wobbly");

        app.trigger_action(ControlAction::CycleWindowOpenCloseEffect);
        assert_eq!(app.config().window_open_close_effect, "zoom_fade");
        app.trigger_action(ControlAction::CycleWindowOpenCloseEffect);
        assert_eq!(app.config().window_open_close_effect, "burn_dissolve");
        app.trigger_action(ControlAction::CycleWindowOpenCloseEffect);
        assert_eq!(app.config().window_open_close_effect, "none");
        app.trigger_action(ControlAction::CycleWindowOpenCloseEffect);
        assert_eq!(app.config().window_open_close_effect, "magic_lamp");

        app.trigger_action(ControlAction::CycleWobblyPreset);
        assert_eq!(app.config().wobbly_preset, "super_jelly");
        app.trigger_action(ControlAction::CycleWobblyPreset);
        assert_eq!(app.config().wobbly_preset, "subtle");
        app.trigger_action(ControlAction::CycleWobblyPreset);
        assert_eq!(app.config().wobbly_preset, "classic_compiz");
        assert_eq!(app.config().wobbly_intensity, 50);

        // Set non-default values, Apply, and verify TOML round-trip.
        app.trigger_action(ControlAction::CycleWindowDragEffect);
        app.trigger_action(ControlAction::CycleWindowOpenCloseEffect);
        app.trigger_action(ControlAction::CycleWobblyPreset);
        app.trigger_action(ControlAction::Apply);
        assert!(!app.is_dirty());

        let reloaded = ControlCenterConfig::load_from_path(&path).expect("reload effects TOML");
        assert!(!reloaded.wobbly_enabled);
        assert_eq!(reloaded.window_drag_effect, "jelly_bounce");
        assert_eq!(reloaded.window_open_close_effect, "zoom_fade");
        assert_eq!(reloaded.wobbly_preset, "super_jelly");

        // Intensity slider levels update enabled flag, preset, and physics monotonically.
        app.trigger_action(ControlAction::SetWobblyIntensity(0));
        assert!(!app.config().wobbly_enabled);
        assert_eq!(app.config().wobbly_intensity, 0);

        app.trigger_action(ControlAction::SetWobblyIntensity(100));
        assert!(app.config().wobbly_enabled);
        assert_eq!(app.config().wobbly_intensity, 100);
        let (stiff_low, fric_low, off_low) = wobbly_intensity_params(25);
        let (stiff_high, fric_high, off_high) = wobbly_intensity_params(100);
        assert!(stiff_high < stiff_low);
        assert!(fric_high < fric_low);
        assert!(off_high > off_low);

        // Backwards-compatibility: older TOML without effect fields uses defaults.
        let legacy_path = temp_config_path("compiz-legacy");
        fs::write(
            &legacy_path,
            "theme_preset = \"plastik\"\nvirtual_desktop_count = 4\n",
        )
        .expect("write legacy TOML");
        let legacy = ControlCenterConfig::load_from_path(&legacy_path).expect("load legacy TOML");
        assert!(legacy.wobbly_enabled);
        assert_eq!(legacy.window_drag_effect, "wobbly");
        assert_eq!(legacy.window_open_close_effect, "magic_lamp");
        assert_eq!(legacy.wobbly_preset, "classic_compiz");

        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&legacy_path);
    }

    #[test]
    fn compiz_effects_ipc_sends_json_rpc_payload() {
        use std::os::unix::net::UnixListener;

        let sock_path = env::temp_dir().join(format!(
            "krystal-control-effects-ipc-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind mock compositor.sock");

        let server_handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept IPC client");
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read JSON-RPC line");
            let _ = stream.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"ok\":true}}\n");
            line
        });

        let mut cfg = ControlCenterConfig::default();
        cfg.wobbly_enabled = false;
        cfg.window_drag_effect = "jelly_bounce".to_string();
        cfg.window_open_close_effect = "burn_dissolve".to_string();
        cfg.wobbly_preset = "super_jelly".to_string();

        send_effects_ipc(&cfg, &sock_path).expect("send compositor.effects.set");
        let raw_req = server_handle.join().expect("join mock IPC server");
        let parsed: serde_json::Value =
            serde_json::from_str(raw_req.trim()).expect("parse JSON-RPC request");

        assert_eq!(parsed["jsonrpc"], "2.0");
        assert_eq!(parsed["method"], "compositor.effects.set");
        assert_eq!(parsed["params"]["wobbly_enabled"], false);
        assert_eq!(parsed["params"]["window_drag_effect"], "jelly_bounce");
        assert_eq!(
            parsed["params"]["window_open_close_effect"],
            "burn_dissolve"
        );
        assert_eq!(parsed["params"]["wobbly_preset"], "super_jelly");

        let _ = fs::remove_file(&sock_path);
    }

    #[test]
    fn user_font_install_list_reject_and_uninstall() {
        let base = std::env::temp_dir().join(format!("krystal-fonts-test-{}", std::process::id()));
        let fonts_dir = base.join("installed");
        let src_dir = base.join("src");
        let _ = fs::create_dir_all(&src_dir);

        let valid_font = src_dir.join("DemoSans.ttf");
        fs::write(&valid_font, b"fake-ttf-bytes").expect("write valid font");
        let bad_file = src_dir.join("notes.txt");
        fs::write(&bad_file, b"not a font").expect("write invalid file");

        assert!(install_font_file(&bad_file, &fonts_dir).is_err());
        let installed = install_font_file(&valid_font, &fonts_dir).expect("install font");
        assert!(installed.is_file());
        assert_eq!(
            list_user_fonts(&fonts_dir),
            vec!["DemoSans.ttf".to_string()]
        );

        assert!(uninstall_user_font("../evil.ttf", &fonts_dir).is_err());
        uninstall_user_font("DemoSans.ttf", &fonts_dir).expect("uninstall font");
        assert!(list_user_fonts(&fonts_dir).is_empty());

        let _ = fs::remove_dir_all(&base);
    }
}
