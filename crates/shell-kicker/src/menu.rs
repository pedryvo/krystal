//! K-Button Cascade Menu and Omarchy-inspired Power User Menu (`Super+Alt+Space`).
//!
//! This module is intentionally self-contained so it can be wired into `panel.rs`
//! and the Wayland shell surface layer without tight coupling.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use freedesktop_desktop_entry::{DesktopEntry, Iter as DesktopIter, default_paths};
use serde::{Deserialize, Serialize};

/// Standard Freedesktop menu categories used by the K-Button cascade menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MenuCategory {
    Internet,
    Multimedia,
    Office,
    Development,
    System,
    Utilities,
    Other,
}

impl MenuCategory {
    /// Ordered list of the six primary cascade categories.
    pub const PRIMARY: [MenuCategory; 6] = [
        MenuCategory::Internet,
        MenuCategory::Multimedia,
        MenuCategory::Office,
        MenuCategory::Development,
        MenuCategory::System,
        MenuCategory::Utilities,
    ];

    /// Display label for the category in the cascade menu.
    pub fn label(self) -> &'static str {
        match self {
            Self::Internet => "Internet",
            Self::Multimedia => "Multimedia",
            Self::Office => "Office",
            Self::Development => "Development",
            Self::System => "System",
            Self::Utilities => "Utilities",
            Self::Other => "Other",
        }
    }

    /// Default Crystal SVG icon ID for this category.
    pub fn crystal_icon_id(self) -> &'static str {
        match self {
            Self::Internet => "category/applications-internet",
            Self::Multimedia => "category/applications-multimedia",
            Self::Office => "category/applications-office",
            Self::Development => "category/applications-development",
            Self::System => "category/preferences-system",
            Self::Utilities => "category/applications-utilities",
            Self::Other => "app/kmenu",
        }
    }

    /// Maps a list of Freedesktop `Categories=` tokens to a [`MenuCategory`].
    pub fn from_freedesktop_categories<'a>(
        categories: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut fallback = None;

        for raw in categories {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            match token {
                // Internet
                "Network" | "Internet" | "WebBrowser" | "Email" | "InstantMessaging"
                | "FileTransfer" | "P2P" | "RemoteAccess" | "IRCClient" | "Feed" => {
                    return Self::Internet;
                }
                // Multimedia
                "AudioVideo" | "Multimedia" | "Audio" | "Video" | "Music" | "Player"
                | "Recorder" | "Mixer" | "Sequencer" | "Tuner" | "DiscBurning" => {
                    return Self::Multimedia;
                }
                // Office
                "Office" | "WordProcessor" | "Spreadsheet" | "Presentation" | "Calendar"
                | "ContactManagement" | "Publishing" | "ProjectManagement" | "Finance"
                | "Chart" => {
                    return Self::Office;
                }
                // Development
                "Development" | "IDE" | "Debugger" | "RevisionControl" | "Building"
                | "GUIDesigner" | "Profiling" | "WebDevelopment" | "Translation" => {
                    return Self::Development;
                }
                // System
                "System" | "Settings" | "PackageManager" | "Monitor" | "Filesystem"
                | "Security" | "HardwareSettings" | "DesktopSettings" | "Emulator" => {
                    return Self::System;
                }
                // Utilities
                "Utility" | "Utilities" | "Accessories" | "TextEditor" | "Archiving"
                | "Compression" | "Calculator" | "Clock" | "FileManager" | "Accessibility"
                | "TerminalEmulator" => {
                    fallback.get_or_insert(Self::Utilities);
                }
                // Graphics/Science/Education/Games fall back gracefully if no primary matched
                "Graphics" | "2DGraphics" | "3DGraphics" | "Photography" => {
                    fallback.get_or_insert(Self::Multimedia);
                }
                _ => {}
            }
        }

        fallback.unwrap_or(Self::Other)
    }
}

/// Resolved icon reference pointing to a Crystal SVG ID and/or manifest asset path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedIcon {
    /// Original icon name from the `.desktop` entry or menu item.
    pub requested_name: String,
    /// Canonical Crystal SVG icon ID (e.g. `"app/kmenu"` or `"category/applications-internet"`).
    pub crystal_id: String,
    /// Relative asset path from `assets/manifest.json`, if present.
    pub asset_path: Option<String>,
    /// Whether the resolved asset is scalable (`svg` / `svgz`).
    pub is_scalable: bool,
}

#[derive(Debug, Deserialize)]
struct AssetManifestRoot {
    crystal_svg: Option<CrystalSvgManifest>,
}

#[derive(Debug, Deserialize)]
struct CrystalSvgManifest {
    #[serde(default)]
    essential_aliases: HashMap<String, ManifestAliasEntry>,
    #[serde(default)]
    inventory: HashMap<String, HashMap<String, ManifestIconEntry>>,
}

#[derive(Debug, Deserialize)]
struct ManifestAliasEntry {
    icon_id: String,
    #[serde(default)]
    paths: HashMap<String, Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct ManifestIconEntry {
    #[serde(default)]
    paths: HashMap<String, Vec<String>>,
}

/// Resolves Freedesktop icon names and aliases against `assets/manifest.json` Crystal SVG IDs.
#[derive(Debug, Clone, Default)]
pub struct IconResolver {
    aliases: HashMap<String, (String, HashMap<String, Vec<String>>)>,
    /// Maps `"category/name"` -> paths map.
    by_id: HashMap<String, HashMap<String, Vec<String>>>,
    /// Maps bare `"name"` -> canonical `"category/name"` in priority order.
    by_bare_name: HashMap<String, String>,
}

impl IconResolver {
    /// Loads icon metadata from an `assets/manifest.json` file on disk.
    pub fn from_manifest_file(path: impl AsRef<Path>) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path.as_ref())
            .map_err(|err| format!("failed to read {}: {err}", path.as_ref().display()))?;
        Self::from_manifest_json(&raw)
    }

    /// Parses icon metadata from a `manifest.json` string.
    pub fn from_manifest_json(json: &str) -> Result<Self, String> {
        let parsed: AssetManifestRoot =
            serde_json::from_str(json).map_err(|err| format!("invalid manifest JSON: {err}"))?;
        let Some(crystal) = parsed.crystal_svg else {
            return Ok(Self::default());
        };

        let mut resolver = Self::default();

        for (alias, entry) in crystal.essential_aliases {
            resolver
                .aliases
                .insert(alias.to_ascii_lowercase(), (entry.icon_id, entry.paths));
        }

        // Priority order when resolving bare names without a category prefix.
        let category_priority = [
            "app",
            "category",
            "filesys",
            "device",
            "action",
            "actions",
            "system",
            "mime",
        ];

        for category in category_priority {
            if let Some(items) = crystal.inventory.get(category) {
                for (name, entry) in items {
                    let full_id = format!("{category}/{name}");
                    resolver
                        .by_bare_name
                        .entry(name.to_ascii_lowercase())
                        .or_insert_with(|| full_id.clone());
                    resolver.by_id.insert(full_id, entry.paths.clone());
                }
            }
        }

        // Include any extra categories not in the fixed priority list.
        for (category, items) in crystal.inventory {
            for (name, entry) in items {
                let full_id = format!("{category}/{name}");
                resolver
                    .by_bare_name
                    .entry(name.to_ascii_lowercase())
                    .or_insert_with(|| full_id.clone());
                resolver.by_id.entry(full_id).or_insert(entry.paths);
            }
        }

        Ok(resolver)
    }

    /// Resolves a Freedesktop icon name (or Crystal SVG ID) to a [`ResolvedIcon`].
    ///
    /// Prefers scalable (`sc`) assets when available, otherwise picks the closest size
    /// to `preferred_size`.
    pub fn resolve(&self, icon_name: &str, preferred_size: u32) -> Option<ResolvedIcon> {
        let trimmed = icon_name.trim();
        if trimmed.is_empty() {
            return None;
        }

        let normalized = Self::normalize_icon_key(trimmed);

        // 1. Direct Crystal SVG ID (e.g. "app/kmenu", "category/applications-internet").
        if let Some(paths) = self.by_id.get(&normalized) {
            return Some(Self::build_resolved(trimmed, normalized, paths, preferred_size));
        }

        // 2. Essential alias match.
        if let Some((icon_id, paths)) = self.aliases.get(&normalized) {
            return Some(Self::build_resolved(
                trimmed,
                icon_id.clone(),
                paths,
                preferred_size,
            ));
        }

        // 3. Common Freedesktop icon name -> Crystal SVG alias mapping.
        if let Some(mapped) = Self::freedesktop_alias(&normalized) {
            if let Some(paths) = self.by_id.get(mapped) {
                return Some(Self::build_resolved(
                    trimmed,
                    mapped.to_string(),
                    paths,
                    preferred_size,
                ));
            }
            if let Some((icon_id, paths)) = self.aliases.get(mapped) {
                return Some(Self::build_resolved(
                    trimmed,
                    icon_id.clone(),
                    paths,
                    preferred_size,
                ));
            }
            if let Some(full_id) = self.by_bare_name.get(mapped)
                && let Some(paths) = self.by_id.get(full_id)
            {
                return Some(Self::build_resolved(
                    trimmed,
                    full_id.clone(),
                    paths,
                    preferred_size,
                ));
            }
        }

        // 4. Bare name lookup in inventory.
        if let Some(full_id) = self.by_bare_name.get(&normalized)
            && let Some(paths) = self.by_id.get(full_id)
        {
            return Some(Self::build_resolved(
                trimmed,
                full_id.clone(),
                paths,
                preferred_size,
            ));
        }

        None
    }

    fn normalize_icon_key(raw: &str) -> String {
        let lower = raw.to_ascii_lowercase();
        let without_ext = lower
            .strip_suffix(".svgz")
            .or_else(|| lower.strip_suffix(".svg"))
            .or_else(|| lower.strip_suffix(".png"))
            .unwrap_or(&lower);
        without_ext.to_string()
    }

    fn freedesktop_alias(name: &str) -> Option<&'static str> {
        match name {
            "internet-web-browser" | "web-browser" | "firefox" | "chromium" => Some("browser"),
            "utilities-terminal" | "terminal" | "konsole" | "xterm" => Some("terminal"),
            "system-file-manager" | "file-manager" | "dolphin" | "konqueror" => {
                Some("file_manager")
            }
            "preferences-system" | "system-settings" | "kcontrol" => Some("control_center"),
            "multimedia-player" | "audio-player" | "amarok" => Some("audio"),
            "system-run" => Some("system/run"),
            "start-here" | "start-here-kde" => Some("kmenu"),
            _ => None,
        }
    }

    fn build_resolved(
        requested_name: &str,
        crystal_id: String,
        paths: &HashMap<String, Vec<String>>,
        preferred_size: u32,
    ) -> ResolvedIcon {
        if let Some(sc_path) = paths.get("sc").and_then(|list| list.first()) {
            return ResolvedIcon {
                requested_name: requested_name.to_string(),
                crystal_id,
                asset_path: Some(sc_path.clone()),
                is_scalable: true,
            };
        }

        let best_path = paths
            .iter()
            .filter_map(|(size_key, list)| {
                let size = size_key.parse::<u32>().ok()?;
                let path = list.first()?;
                Some((size.abs_diff(preferred_size), size, path))
            })
            .min_by_key(|(diff, size, _)| (*diff, std::cmp::Reverse(*size)))
            .map(|(_, _, path)| path.clone());

        let is_scalable = best_path
            .as_deref()
            .is_some_and(|p| p.ends_with(".svg") || p.ends_with(".svgz"));

        ResolvedIcon {
            requested_name: requested_name.to_string(),
            crystal_id,
            asset_path: best_path,
            is_scalable,
        }
    }
}

/// Parsed application entry displayed in the K-Button cascade menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppEntry {
    pub id: String,
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    pub exec: String,
    pub icon_name: Option<String>,
    pub resolved_icon: Option<ResolvedIcon>,
    pub category: MenuCategory,
    pub raw_categories: Vec<String>,
    pub keywords: Vec<String>,
    pub terminal: bool,
    pub desktop_path: PathBuf,
}

impl DesktopAppEntry {
    /// Returns a search score if `query` matches this entry (higher is a stronger match).
    pub fn match_score(&self, query: &str) -> Option<u8> {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Some(1);
        }

        let name_lower = self.name.to_ascii_lowercase();
        if name_lower == q {
            return Some(100);
        }
        if name_lower.starts_with(&q) {
            return Some(90);
        }
        if name_lower.contains(&q) {
            return Some(75);
        }
        if self
            .generic_name
            .as_deref()
            .is_some_and(|g| g.to_ascii_lowercase().contains(&q))
        {
            return Some(60);
        }
        if self
            .keywords
            .iter()
            .any(|kw| kw.to_ascii_lowercase().contains(&q))
        {
            return Some(50);
        }
        if self
            .comment
            .as_deref()
            .is_some_and(|c| c.to_ascii_lowercase().contains(&q))
        {
            return Some(40);
        }
        if self.exec.to_ascii_lowercase().contains(&q)
            || self
                .raw_categories
                .iter()
                .any(|c| c.to_ascii_lowercase().contains(&q))
        {
            return Some(25);
        }

        None
    }
}

/// K-Button cascade menu model containing categorized `.desktop` entries and search state.
#[derive(Debug, Clone, Default)]
pub struct CascadeMenu {
    entries: Vec<DesktopAppEntry>,
    grouped: BTreeMap<MenuCategory, Vec<DesktopAppEntry>>,
    search_query: String,
    is_open: bool,
    active_category: Option<MenuCategory>,
}

impl CascadeMenu {
    /// Scans the standard XDG application directories for `.desktop` entries.
    pub fn load_default(locales: &[String], icons: &IconResolver) -> Self {
        Self::load_from_paths(default_paths(), locales, icons)
    }

    /// Scans the provided directories for `.desktop` entries.
    pub fn load_from_dirs(
        dirs: impl IntoIterator<Item = PathBuf>,
        locales: &[String],
        icons: &IconResolver,
    ) -> Self {
        Self::load_from_paths(dirs, locales, icons)
    }

    fn load_from_paths(
        paths: impl IntoIterator<Item = PathBuf>,
        locales: &[String],
        icons: &IconResolver,
    ) -> Self {
        let mut entries = Vec::new();
        let mut seen_ids = HashMap::<String, usize>::new();

        for path in DesktopIter::new(paths.into_iter()) {
            let Ok(de) = DesktopEntry::from_path(path, Some(locales)) else {
                continue;
            };

            if de.no_display() || de.hidden() {
                continue;
            }
            if de.type_().is_some_and(|t| t != "Application") {
                continue;
            }

            let Some(name) = de.name(locales).map(|n| n.trim().to_string()) else {
                continue;
            };
            if name.is_empty() {
                continue;
            }

            let Some(exec) = de.exec().map(|e| e.trim().to_string()) else {
                continue;
            };
            if exec.is_empty() {
                continue;
            }

            let raw_categories: Vec<String> = de
                .categories()
                .unwrap_or_default()
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let category = MenuCategory::from_freedesktop_categories(
                raw_categories.iter().map(String::as_str),
            );

            let icon_name = de.icon().map(|i| i.trim().to_string());
            let resolved_icon = icon_name
                .as_deref()
                .and_then(|name| icons.resolve(name, 32))
                .or_else(|| icons.resolve(category.crystal_icon_id(), 32));

            let keywords = de
                .keywords(locales)
                .unwrap_or_default()
                .into_iter()
                .map(|k| k.into_owned())
                .collect();

            let app = DesktopAppEntry {
                id: de.id().to_string(),
                name,
                generic_name: de.generic_name(locales).map(|s| s.into_owned()),
                comment: de.comment(locales).map(|s| s.into_owned()),
                exec,
                icon_name,
                resolved_icon,
                category,
                raw_categories,
                keywords,
                terminal: de.terminal(),
                desktop_path: de.path,
            };

            if let Some(&idx) = seen_ids.get(&app.id) {
                entries[idx] = app;
            } else {
                seen_ids.insert(app.id.clone(), entries.len());
                entries.push(app);
            }
        }

        entries.sort_by_key(|a| a.name.to_ascii_lowercase());

        let mut grouped: BTreeMap<MenuCategory, Vec<DesktopAppEntry>> = BTreeMap::new();
        for entry in &entries {
            grouped
                .entry(entry.category)
                .or_default()
                .push(entry.clone());
        }

        Self {
            entries,
            grouped,
            search_query: String::new(),
            is_open: false,
            active_category: None,
        }
    }

    /// Opens or closes the K-Button cascade menu.
    pub fn set_open(&mut self, open: bool) {
        self.is_open = open;
        if !open {
            self.search_query.clear();
            self.active_category = None;
        }
    }

    /// Returns whether the cascade menu is currently open.
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Sets the currently hovered/selected cascade category.
    pub fn set_active_category(&mut self, category: Option<MenuCategory>) {
        self.active_category = category;
    }

    /// Returns the currently active category.
    pub fn active_category(&self) -> Option<MenuCategory> {
        self.active_category
    }

    /// Updates the live search query.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        self.search_query = query.into();
    }

    /// Returns the current search query.
    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Returns all parsed entries.
    pub fn all_entries(&self) -> &[DesktopAppEntry] {
        &self.entries
    }

    /// Returns non-empty categories in standard display order.
    pub fn categories(&self) -> Vec<MenuCategory> {
        let mut cats: Vec<MenuCategory> = MenuCategory::PRIMARY
            .into_iter()
            .filter(|c| self.grouped.contains_key(c))
            .collect();
        if self.grouped.contains_key(&MenuCategory::Other) {
            cats.push(MenuCategory::Other);
        }
        cats
    }

    /// Returns entries belonging to a specific category.
    pub fn entries_in_category(&self, category: MenuCategory) -> &[DesktopAppEntry] {
        self.grouped
            .get(&category)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Filters entries using `search_query` when non-empty, or `active_category` when empty.
    pub fn filtered_entries(&self) -> Vec<&DesktopAppEntry> {
        if self.search_query.trim().is_empty()
            && let Some(cat) = self.active_category
        {
            return self.entries_in_category(cat).iter().collect();
        }
        self.search(&self.search_query)
    }

    /// Filters entries against an arbitrary query string, ordered by relevance then name.
    pub fn search(&self, query: &str) -> Vec<&DesktopAppEntry> {
        let mut scored: Vec<(u8, &DesktopAppEntry)> = self
            .entries
            .iter()
            .filter_map(|entry| entry.match_score(query).map(|score| (score, entry)))
            .collect();

        scored.sort_by(|(score_a, a), (score_b, b)| {
            score_b
                .cmp(score_a)
                .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
        });

        scored.into_iter().map(|(_, entry)| entry).collect()
    }
}

/// Top-level sections of the Omarchy-inspired Power User Menu (`Super+Alt+Space`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PowerSection {
    InstallRemove,
    StyleTheme,
    Setup,
}

impl PowerSection {
    pub const ALL: [PowerSection; 3] = [
        PowerSection::InstallRemove,
        PowerSection::StyleTheme,
        PowerSection::Setup,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::InstallRemove => "Install / Remove",
            Self::StyleTheme => "Style / Theme Switcher",
            Self::Setup => "Setup",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::InstallRemove => "Apps, language runtimes, and desktop plugins",
            Self::StyleTheme => "Switch Plastik, Liquid Glass, Aqua, and Aero themes",
            Self::Setup => "Audio, Bluetooth, Wi-Fi, monitors/DPI, and power",
        }
    }
}

/// Category of software managed under *Install / Remove*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PackageKind {
    App,
    Runtime,
    DesktopPlugin,
}

/// Hardware or system subsystem configured under *Setup*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SetupTarget {
    Audio,
    Bluetooth,
    Wifi,
    MonitorsDpi,
    Power,
}

/// Action emitted when a leaf item in the Power User Menu is triggered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerMenuAction {
    InstallPackage { id: String, kind: PackageKind },
    RemovePackage { id: String, kind: PackageKind },
    SwitchTheme { theme_id: String },
    OpenSetup { target: SetupTarget },
}

/// Single item within a Power User Menu level (either a submenu or an executable leaf).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerMenuItem {
    pub id: String,
    pub label: String,
    pub subtitle: String,
    pub icon_id: String,
    pub children: Vec<PowerMenuItem>,
    pub action: Option<PowerMenuAction>,
}

impl PowerMenuItem {
    fn group(
        id: impl Into<String>,
        label: impl Into<String>,
        subtitle: impl Into<String>,
        icon_id: impl Into<String>,
        children: Vec<PowerMenuItem>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            subtitle: subtitle.into(),
            icon_id: icon_id.into(),
            children,
            action: None,
        }
    }

    fn leaf(
        id: impl Into<String>,
        label: impl Into<String>,
        subtitle: impl Into<String>,
        icon_id: impl Into<String>,
        action: PowerMenuAction,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            subtitle: subtitle.into(),
            icon_id: icon_id.into(),
            children: Vec::new(),
            action: Some(action),
        }
    }
}

/// Navigation state for the Omarchy-inspired Power User Menu (`Super+Alt+Space`).
#[derive(Debug, Clone)]
pub struct PowerUserMenu {
    root_items: Vec<PowerMenuItem>,
    /// Stack of selected item indices forming the breadcrumb path from root.
    nav_stack: Vec<usize>,
    selected_index: usize,
    filter: String,
    is_open: bool,
    active_theme_id: String,
}

impl Default for PowerUserMenu {
    fn default() -> Self {
        Self::new("plastik")
    }
}

impl PowerUserMenu {
    /// Built-in theme IDs available in the Style / Theme Switcher.
    pub const THEME_IDS: [&'static str; 4] = [
        "plastik",
        "liquid-glass",
        "aqua-fruit-2000",
        "frutiger-aero",
    ];

    /// Creates a new Power User Menu initialized with the active theme ID.
    pub fn new(active_theme_id: impl Into<String>) -> Self {
        let active_theme_id = active_theme_id.into();
        let root_items = Self::build_root_items(&active_theme_id);

        Self {
            root_items,
            nav_stack: Vec::new(),
            selected_index: 0,
            filter: String::new(),
            is_open: false,
            active_theme_id,
        }
    }

    fn build_root_items(active_theme_id: &str) -> Vec<PowerMenuItem> {
        let install_remove = PowerMenuItem::group(
            "install-remove",
            PowerSection::InstallRemove.label(),
            PowerSection::InstallRemove.description(),
            "settings_package",
            vec![
                PowerMenuItem::group(
                    "apps",
                    "Apps",
                    "Desktop applications",
                    "category/applications-utilities",
                    vec![
                        PowerMenuItem::leaf(
                            "install-app-firefox",
                            "Install Firefox",
                            "Web browser",
                            "browser",
                            PowerMenuAction::InstallPackage {
                                id: "firefox".to_string(),
                                kind: PackageKind::App,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "remove-app-firefox",
                            "Remove Firefox",
                            "Uninstall web browser",
                            "edit_delete",
                            PowerMenuAction::RemovePackage {
                                id: "firefox".to_string(),
                                kind: PackageKind::App,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "install-app-neovim",
                            "Install Neovim",
                            "Modal text editor",
                            "terminal",
                            PowerMenuAction::InstallPackage {
                                id: "neovim".to_string(),
                                kind: PackageKind::App,
                            },
                        ),
                    ],
                ),
                PowerMenuItem::group(
                    "runtimes",
                    "Runtimes",
                    "Node, Rust, Python, Docker",
                    "category/applications-development",
                    vec![
                        PowerMenuItem::leaf(
                            "install-runtime-node",
                            "Node.js",
                            "JavaScript/TypeScript runtime",
                            "category/applications-development",
                            PowerMenuAction::InstallPackage {
                                id: "node".to_string(),
                                kind: PackageKind::Runtime,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "install-runtime-rust",
                            "Rust",
                            "Rustup & Cargo toolchain",
                            "category/applications-development",
                            PowerMenuAction::InstallPackage {
                                id: "rust".to_string(),
                                kind: PackageKind::Runtime,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "install-runtime-python",
                            "Python",
                            "Python 3 & uv/pip tooling",
                            "category/applications-development",
                            PowerMenuAction::InstallPackage {
                                id: "python".to_string(),
                                kind: PackageKind::Runtime,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "install-runtime-docker",
                            "Docker",
                            "Container engine & CLI",
                            "category/applications-development",
                            PowerMenuAction::InstallPackage {
                                id: "docker".to_string(),
                                kind: PackageKind::Runtime,
                            },
                        ),
                    ],
                ),
                PowerMenuItem::group(
                    "desktop-plugins",
                    "Desktop Plugins",
                    "Kicker applets and panel extensions",
                    "control_center",
                    vec![
                        PowerMenuItem::leaf(
                            "install-plugin-weather",
                            "Install Weather Applet",
                            "Kicker panel forecast widget",
                            "settings_package",
                            PowerMenuAction::InstallPackage {
                                id: "kicker-weather".to_string(),
                                kind: PackageKind::DesktopPlugin,
                            },
                        ),
                        PowerMenuItem::leaf(
                            "remove-plugin-weather",
                            "Remove Weather Applet",
                            "Uninstall Kicker panel forecast widget",
                            "edit_delete",
                            PowerMenuAction::RemovePackage {
                                id: "kicker-weather".to_string(),
                                kind: PackageKind::DesktopPlugin,
                            },
                        ),
                    ],
                ),
            ],
        );

        let theme_items = Self::THEME_IDS
            .into_iter()
            .map(|theme_id| {
                let is_active = theme_id == active_theme_id;
                let subtitle = if is_active {
                    "Active theme"
                } else {
                    "Switch desktop theme"
                };
                PowerMenuItem::leaf(
                    format!("theme-{theme_id}"),
                    theme_id,
                    subtitle,
                    "colors",
                    PowerMenuAction::SwitchTheme {
                        theme_id: theme_id.to_string(),
                    },
                )
            })
            .collect();

        let style_theme = PowerMenuItem::group(
            "style-theme",
            PowerSection::StyleTheme.label(),
            PowerSection::StyleTheme.description(),
            "colors",
            theme_items,
        );

        let setup = PowerMenuItem::group(
            "setup",
            PowerSection::Setup.label(),
            PowerSection::Setup.description(),
            "control_center",
            vec![
                PowerMenuItem::leaf(
                    "setup-audio",
                    "Audio",
                    "PipeWire / output & input devices",
                    "audio_settings",
                    PowerMenuAction::OpenSetup {
                        target: SetupTarget::Audio,
                    },
                ),
                PowerMenuItem::leaf(
                    "setup-bluetooth",
                    "Bluetooth",
                    "Pair and manage wireless devices",
                    "settings",
                    PowerMenuAction::OpenSetup {
                        target: SetupTarget::Bluetooth,
                    },
                ),
                PowerMenuItem::leaf(
                    "setup-wifi",
                    "Wi-Fi",
                    "Wireless networks and connections",
                    "category/applications-internet",
                    PowerMenuAction::OpenSetup {
                        target: SetupTarget::Wifi,
                    },
                ),
                PowerMenuItem::leaf(
                    "setup-monitors-dpi",
                    "Monitors / DPI",
                    "Display layout, refresh rate, and scale_factor",
                    "display",
                    PowerMenuAction::OpenSetup {
                        target: SetupTarget::MonitorsDpi,
                    },
                ),
                PowerMenuItem::leaf(
                    "setup-power",
                    "Power",
                    "Power profiles, sleep, and battery",
                    "sysguard",
                    PowerMenuAction::OpenSetup {
                        target: SetupTarget::Power,
                    },
                ),
            ],
        );

        vec![install_remove, style_theme, setup]
    }

    /// Handles the `Super+Alt+Space` global shortcut by toggling the menu.
    pub fn toggle_shortcut(&mut self) {
        if self.is_open {
            self.close();
        } else {
            self.open();
        }
    }

    /// Opens the Power User Menu at the root level.
    pub fn open(&mut self) {
        self.is_open = true;
        self.nav_stack.clear();
        self.selected_index = 0;
        self.filter.clear();
    }

    /// Closes the Power User Menu and resets transient navigation state.
    pub fn close(&mut self) {
        self.is_open = false;
        self.nav_stack.clear();
        self.selected_index = 0;
        self.filter.clear();
    }

    /// Returns whether the Power User Menu is currently open.
    pub fn is_open(&self) -> bool {
        self.is_open
    }

    /// Returns the active theme ID.
    pub fn active_theme_id(&self) -> &str {
        &self.active_theme_id
    }

    /// Updates the active theme ID and refreshes theme labels.
    pub fn set_active_theme_id(&mut self, theme_id: impl Into<String>) {
        self.active_theme_id = theme_id.into();
        self.root_items = Self::build_root_items(&self.active_theme_id);
    }

    /// Returns the breadcrumb trail of labels from root to the current submenu.
    pub fn breadcrumbs(&self) -> Vec<&str> {
        let mut trail = Vec::with_capacity(self.nav_stack.len());
        let mut items = self.root_items.as_slice();
        for &idx in &self.nav_stack {
            if let Some(item) = items.get(idx) {
                trail.push(item.label.as_str());
                items = item.children.as_slice();
            } else {
                break;
            }
        }
        trail
    }

    /// Returns the unfiltered items at the current navigation depth.
    fn current_level_items(&self) -> &[PowerMenuItem] {
        let mut items = self.root_items.as_slice();
        for &idx in &self.nav_stack {
            if let Some(item) = items.get(idx) {
                items = item.children.as_slice();
            } else {
                return &[];
            }
        }
        items
    }

    /// Returns visible items at the current level after applying `filter`.
    pub fn visible_items(&self) -> Vec<&PowerMenuItem> {
        let q = self.filter.trim().to_ascii_lowercase();
        let items = self.current_level_items();
        if q.is_empty() {
            return items.iter().collect();
        }
        items
            .iter()
            .filter(|item| {
                item.label.to_ascii_lowercase().contains(&q)
                    || item.subtitle.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    /// Returns the currently highlighted index within [`Self::visible_items`].
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Updates the filter string for the current level and resets selection to `0`.
    pub fn set_filter(&mut self, filter: impl Into<String>) {
        self.filter = filter.into();
        self.selected_index = 0;
    }

    /// Moves selection down (wrapping around).
    pub fn select_next(&mut self) {
        let len = self.visible_items().len();
        if len > 0 {
            self.selected_index = (self.selected_index + 1) % len;
        }
    }

    /// Moves selection up (wrapping around).
    pub fn select_prev(&mut self) {
        let len = self.visible_items().len();
        if len > 0 {
            self.selected_index = (self.selected_index + len - 1) % len;
        }
    }

    /// Sets selection directly to `index` if within bounds of [`Self::visible_items`].
    pub fn select_index(&mut self, index: usize) {
        let len = self.visible_items().len();
        if index < len {
            self.selected_index = index;
        }
    }

    /// Activates the currently selected item: descends into a submenu or returns a [`PowerMenuAction`].
    pub fn activate_selected(&mut self) -> Option<PowerMenuAction> {
        let visible = self.visible_items();
        let selected_id = visible.get(self.selected_index)?.id.clone();

        let current_items = self.current_level_items();
        let real_index = current_items.iter().position(|item| item.id == selected_id)?;
        let item = &current_items[real_index];

        if !item.children.is_empty() {
            self.nav_stack.push(real_index);
            self.selected_index = 0;
            self.filter.clear();
            return None;
        }

        let action = item.action.clone();
        if let Some(PowerMenuAction::SwitchTheme { ref theme_id }) = action {
            self.set_active_theme_id(theme_id.clone());
        }
        action
    }

    /// Navigates back one level, or closes the menu if already at the root.
    pub fn back(&mut self) {
        if let Some(prev_index) = self.nav_stack.pop() {
            self.selected_index = prev_index;
            self.filter.clear();
        } else {
            self.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock after epoch")
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "kde35_rs_{prefix}_{}_{nanos}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self { path: dir }
        }

        fn write_desktop(&self, filename: &str, contents: &str) {
            std::fs::write(self.path.join(filename), contents).expect("write .desktop file");
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    const SAMPLE_MANIFEST: &str = r#"{
        "crystal_svg": {
            "essential_aliases": {
                "browser": {
                    "icon_id": "app/konqueror",
                    "paths": {
                        "sc": ["tdebase/pics/crystalsvg/crsc-app-konqueror.svgz"]
                    }
                },
                "terminal": {
                    "icon_id": "app/konsole",
                    "paths": {
                        "32": ["tdebase/pics/crystalsvg/cr32-app-konsole.png"],
                        "sc": ["tdebase/pics/crystalsvg/crsc-app-konsole.svgz"]
                    }
                }
            },
            "inventory": {
                "app": {
                    "konqueror": {
                        "paths": {
                            "sc": ["tdebase/pics/crystalsvg/crsc-app-konqueror.svgz"]
                        }
                    },
                    "kwrite": {
                        "paths": {
                            "32": ["tdebase/pics/crystalsvg/cr32-app-kwrite.png"]
                        }
                    }
                },
                "category": {
                    "applications-internet": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-applications-internet.png"]
                        }
                    },
                    "applications-development": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-applications-development.png"]
                        }
                    },
                    "applications-multimedia": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-applications-multimedia.png"]
                        }
                    },
                    "applications-office": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-applications-office.png"]
                        }
                    },
                    "applications-utilities": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-applications-utilities.png"]
                        }
                    },
                    "preferences-system": {
                        "paths": {
                            "32": ["tdelibs/pics/crystalsvg/cr32-category-preferences-system.png"]
                        }
                    }
                }
            }
        }
    }"#;

    #[test]
    fn desktop_parsing_categorization_and_icon_resolution() {
        let dir = TempDirGuard::new("kicker_menu");

        dir.write_desktop(
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox\nGenericName=Web Browser\nComment=Browse the Web\nExec=firefox %u\nIcon=internet-web-browser\nCategories=Network;WebBrowser;\nKeywords=internet;web;browser;\n",
        );
        dir.write_desktop(
            "amarok.desktop",
            "[Desktop Entry]\nType=Application\nName=Amarok\nGenericName=Audio Player\nExec=amarok %U\nIcon=amarok\nCategories=AudioVideo;Player;\n",
        );
        dir.write_desktop(
            "libreoffice-writer.desktop",
            "[Desktop Entry]\nType=Application\nName=LibreOffice Writer\nExec=libreoffice --writer\nIcon=libreoffice-writer\nCategories=Office;WordProcessor;\n",
        );
        dir.write_desktop(
            "vscode.desktop",
            "[Desktop Entry]\nType=Application\nName=Code OSS\nExec=code %F\nIcon=code\nCategories=Development;IDE;\n",
        );
        dir.write_desktop(
            "ksysguard.desktop",
            "[Desktop Entry]\nType=Application\nName=System Guard\nExec=ksysguard\nIcon=preferences-system\nCategories=System;Monitor;\n",
        );
        dir.write_desktop(
            "kwrite.desktop",
            "[Desktop Entry]\nType=Application\nName=KWrite\nExec=kwrite %U\nIcon=kwrite\nCategories=Utility;TextEditor;\n",
        );
        dir.write_desktop(
            "hidden-helper.desktop",
            "[Desktop Entry]\nType=Application\nName=Hidden Helper\nExec=helper\nNoDisplay=true\nCategories=System;\n",
        );

        let icons = IconResolver::from_manifest_json(SAMPLE_MANIFEST).expect("parse manifest");
        let menu = CascadeMenu::load_from_dirs([dir.path.clone()], &[], &icons);

        // Hidden entry is excluded.
        assert_eq!(menu.all_entries().len(), 6);
        assert!(
            menu.all_entries()
                .iter()
                .all(|e| e.name != "Hidden Helper")
        );

        // Verify all 6 standard categories are populated.
        assert_eq!(
            menu.categories(),
            vec![
                MenuCategory::Internet,
                MenuCategory::Multimedia,
                MenuCategory::Office,
                MenuCategory::Development,
                MenuCategory::System,
                MenuCategory::Utilities,
            ]
        );

        let internet = menu.entries_in_category(MenuCategory::Internet);
        assert_eq!(internet.len(), 1);
        assert_eq!(internet[0].name, "Firefox");
        let firefox_icon = internet[0]
            .resolved_icon
            .as_ref()
            .expect("firefox icon resolved");
        assert_eq!(firefox_icon.crystal_id, "app/konqueror");
        assert!(firefox_icon.is_scalable);

        let kwrite = &menu.entries_in_category(MenuCategory::Utilities)[0];
        assert_eq!(kwrite.name, "KWrite");
        assert_eq!(
            kwrite
                .resolved_icon
                .as_ref()
                .map(|i| i.crystal_id.as_str()),
            Some("app/kwrite")
        );
    }

    #[test]
    fn cascade_menu_search_filtering() {
        let dir = TempDirGuard::new("kicker_search");
        dir.write_desktop(
            "firefox.desktop",
            "[Desktop Entry]\nType=Application\nName=Firefox\nGenericName=Web Browser\nExec=firefox\nCategories=Network;\nKeywords=gecko;mozilla;\n",
        );
        dir.write_desktop(
            "konsole.desktop",
            "[Desktop Entry]\nType=Application\nName=Konsole\nComment=Terminal emulator\nExec=konsole\nCategories=System;TerminalEmulator;\n",
        );
        dir.write_desktop(
            "kwrite.desktop",
            "[Desktop Entry]\nType=Application\nName=KWrite\nComment=Simple text editor\nExec=kwrite\nCategories=Utility;TextEditor;\n",
        );

        let icons = IconResolver::default();
        let mut menu = CascadeMenu::load_from_dirs([dir.path.clone()], &[], &icons);
        menu.set_open(true);

        // Search by keyword
        menu.set_search_query("mozilla");
        let results = menu.filtered_entries();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Firefox");

        // Search by comment
        menu.set_search_query("terminal");
        let results = menu.filtered_entries();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].name, "Konsole");

        // Closing clears search
        menu.set_open(false);
        assert!(!menu.is_open());
        assert_eq!(menu.search_query(), "");
    }

    #[test]
    fn power_user_menu_navigation_and_actions() {
        let mut power = PowerUserMenu::new("plastik");
        assert!(!power.is_open());

        // Super+Alt+Space opens menu
        power.toggle_shortcut();
        assert!(power.is_open());

        // Root has 3 top-level sections
        let root_labels: Vec<&str> = power
            .visible_items()
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(
            root_labels,
            vec!["Install / Remove", "Style / Theme Switcher", "Setup"]
        );

        // Navigate into Install / Remove -> Runtimes -> Rust
        assert_eq!(power.activate_selected(), None);
        assert_eq!(power.breadcrumbs(), vec!["Install / Remove"]);
        power.select_next(); // Runtimes
        assert_eq!(power.activate_selected(), None);
        assert_eq!(power.breadcrumbs(), vec!["Install / Remove", "Runtimes"]);

        let runtime_labels: Vec<&str> = power
            .visible_items()
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(runtime_labels, vec!["Node.js", "Rust", "Python", "Docker"]);

        power.select_next(); // Rust
        let action = power.activate_selected();
        assert_eq!(
            action,
            Some(PowerMenuAction::InstallPackage {
                id: "rust".to_string(),
                kind: PackageKind::Runtime,
            })
        );

        // Back twice to root
        power.back();
        power.back();
        assert!(power.breadcrumbs().is_empty());

        // Navigate into Style / Theme Switcher and switch to liquid-glass
        power.select_next(); // Style / Theme Switcher
        assert_eq!(power.activate_selected(), None);
        let theme_labels: Vec<&str> = power
            .visible_items()
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert_eq!(
            theme_labels,
            vec!["plastik", "liquid-glass", "aqua-fruit-2000", "frutiger-aero"]
        );
        power.select_next(); // liquid-glass
        let theme_action = power.activate_selected();
        assert_eq!(
            theme_action,
            Some(PowerMenuAction::SwitchTheme {
                theme_id: "liquid-glass".to_string(),
            })
        );
        assert_eq!(power.active_theme_id(), "liquid-glass");

        // Back to root, navigate into Setup, filter for DPI
        power.back();
        power.select_next(); // Setup
        assert_eq!(power.activate_selected(), None);
        power.set_filter("dpi");
        let setup_filtered = power.visible_items();
        assert_eq!(setup_filtered.len(), 1);
        assert_eq!(setup_filtered[0].label, "Monitors / DPI");
        assert_eq!(
            power.activate_selected(),
            Some(PowerMenuAction::OpenSetup {
                target: SetupTarget::MonitorsDpi,
            })
        );

        // Back to root, then back again closes menu
        power.back();
        assert!(power.is_open());
        power.back();
        assert!(!power.is_open());
    }

    #[test]
    fn real_repo_manifest_loads_and_resolves_icons() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/manifest.json");
        let resolver =
            IconResolver::from_manifest_file(&manifest_path).expect("load repo assets/manifest.json");

        let kmenu = resolver.resolve("kmenu", 32).expect("resolve kmenu");
        assert_eq!(kmenu.crystal_id, "app/kmenu");
        assert!(kmenu.is_scalable);

        let internet = resolver
            .resolve("applications-internet", 32)
            .expect("resolve category/applications-internet");
        assert_eq!(internet.crystal_id, "category/applications-internet");
    }
}
