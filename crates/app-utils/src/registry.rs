//! Registry and launcher dispatch for the 10 `krystal-apps` mini-utilities and micro-games.

use std::fmt::Write as _;
use std::path::PathBuf;

use anyhow::{Result, bail};
use theme_engine::ThemeManifest;

/// K-Menu category for a `krystal-apps` mini-application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppCategory {
    Utilities,
    Games,
}

impl AppCategory {
    /// Human-readable category label matching `shell-kicker`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Utilities => "Utilities",
            Self::Games => "Games",
        }
    }
}

/// Metadata for a single `krystal-apps` mini-utility or micro-game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MiniAppEntry {
    /// CLI subcommand name (e.g. `"calc"`).
    pub name: &'static str,
    /// Display title shown in window titlebars and `.desktop` entries (e.g. `"KCalc"`).
    pub title: &'static str,
    /// Crystal SVG icon ID from `assets/manifest.json`.
    pub icon_id: &'static str,
    /// Menu category (`Utilities` or `Games`).
    pub category: AppCategory,
    /// Short one-line description.
    pub description: &'static str,
    /// Freedesktop `.desktop` file basename (without `.desktop`).
    pub desktop_id: &'static str,
}

/// Catalog of all 10 built-in `krystal-apps` mini-utilities and micro-games.
pub const MINI_APPS: [MiniAppEntry; 10] = [
    MiniAppEntry {
        name: "calc",
        title: "KCalc",
        icon_id: "app/accessories-calculator",
        category: AppCategory::Utilities,
        description: "Scientific and desktop calculator",
        desktop_id: "krystal-calc",
    },
    MiniAppEntry {
        name: "notes",
        title: "KNotes",
        icon_id: "app/kwrite",
        category: AppCategory::Utilities,
        description: "Sticky notes and quick Markdown scratchpad",
        desktop_id: "krystal-notes",
    },
    MiniAppEntry {
        name: "timer",
        title: "KTimer",
        icon_id: "app/clock",
        category: AppCategory::Utilities,
        description: "Countdown timer, stopwatch, and Pomodoro",
        desktop_id: "krystal-timer",
    },
    MiniAppEntry {
        name: "shot",
        title: "KSnapshot",
        icon_id: "app/camera",
        category: AppCategory::Utilities,
        description: "Screenshot and region capture utility",
        desktop_id: "krystal-shot",
    },
    MiniAppEntry {
        name: "view",
        title: "KView",
        icon_id: "mime/image",
        category: AppCategory::Utilities,
        description: "Lightweight Crystal image viewer",
        desktop_id: "krystal-view",
    },
    MiniAppEntry {
        name: "sysmon",
        title: "KSysGuard",
        icon_id: "app/ksysguard",
        category: AppCategory::Utilities,
        description: "System CPU, memory, and process monitor",
        desktop_id: "krystal-sysmon",
    },
    MiniAppEntry {
        name: "colors",
        title: "KColorChooser",
        icon_id: "app/colors",
        category: AppCategory::Utilities,
        description: "Color picker, palette, and hex/RGB inspector",
        desktop_id: "krystal-colors",
    },
    MiniAppEntry {
        name: "mines",
        title: "KMines",
        icon_id: "app/clanbomber",
        category: AppCategory::Games,
        description: "Classic KDE 3.5 Minesweeper",
        desktop_id: "krystal-mines",
    },
    MiniAppEntry {
        name: "blocks",
        title: "KBlocks",
        icon_id: "app/package_games_arcade",
        category: AppCategory::Games,
        description: "Classic falling-blocks puzzle game",
        desktop_id: "krystal-blocks",
    },
    MiniAppEntry {
        name: "memory",
        title: "KMemory",
        icon_id: "app/package_games_card",
        category: AppCategory::Games,
        description: "Crystal card-matching memory game",
        desktop_id: "krystal-memory",
    },
];

/// Parsed launch configuration for `krystal-apps <name>`.
#[derive(Debug, Clone, PartialEq)]
pub struct LaunchConfig {
    pub app_name: String,
    pub headless: bool,
    pub scale: f32,
    pub theme_path: Option<PathBuf>,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            app_name: String::new(),
            headless: false,
            scale: 1.0,
            theme_path: None,
        }
    }
}

/// Looks up a mini-app by its CLI name (case-insensitive).
pub fn find_app(name: &str) -> Option<&'static MiniAppEntry> {
    let normalized = name.trim().to_ascii_lowercase();
    MINI_APPS.iter().find(|entry| entry.name == normalized)
}

/// Returns all mini-apps belonging to the given [`AppCategory`].
pub fn apps_by_category(category: AppCategory) -> Vec<&'static MiniAppEntry> {
    MINI_APPS
        .iter()
        .filter(|entry| entry.category == category)
        .collect()
}

/// Formats the `--list` output grouped by category.
pub fn format_app_list() -> String {
    let mut out = String::from("Available krystal-apps mini-applications:\n");
    for category in [AppCategory::Utilities, AppCategory::Games] {
        let _ = writeln!(out, "\n  [{}]", category.as_str());
        for app in apps_by_category(category) {
            let _ = writeln!(
                out,
                "    {:<8} {:<15} {:<28} {}",
                app.name, app.title, app.icon_id, app.description
            );
        }
    }
    out
}

/// Formats the `--help` usage text.
pub fn format_help() -> String {
    let mut out = String::from(
        "krystal-apps — KDE 3.5-inspired mini-utilities and micro-games\n\n\
         USAGE:\n\
         \tkrystal-apps <name> [--headless] [--scale <f32>] [--theme <path>]\n\
         \tkrystal-apps --list\n\
         \tkrystal-apps --help\n\n\
         OPTIONS:\n\
         \t--headless       Run in headless render/smoke mode without opening a Wayland window\n\
         \t--scale <f32>    Override display scale factor (default: 1.0)\n\
         \t--theme <path>   Path to a theme-engine .toml manifest\n\
         \t-l, --list       List all available mini-apps\n\
         \t-h, --help       Show this help message\n\n\
         APPS:\n",
    );
    for app in MINI_APPS {
        let _ = writeln!(
            out,
            "\t{:<8} {:<15} [{}] {}",
            app.name,
            app.title,
            app.category.as_str(),
            app.description
        );
    }
    out
}

/// Loads the requested [`ThemeManifest`] if `--theme` was provided, or returns the default Plastik theme.
pub fn resolve_theme_manifest(theme_path: Option<&PathBuf>) -> Result<ThemeManifest> {
    if let Some(path) = theme_path {
        let raw = std::fs::read_to_string(path)?;
        let manifest = ThemeManifest::from_toml_str(&raw)?;
        Ok(manifest)
    } else {
        Ok(ThemeManifest::plastik_2026())
    }
}

/// Dispatches execution to the requested mini-app module.
///
/// Validates the app name, scale factor, and theme manifest, then invokes the
/// corresponding mini-app entry point.
pub fn launch_app_by_name(config: &LaunchConfig) -> Result<()> {
    if !config.scale.is_finite() || config.scale <= 0.0 {
        bail!("invalid scale factor '{}': must be > 0.0", config.scale);
    }

    let Some(entry) = find_app(&config.app_name) else {
        bail!(
            "unknown mini-app '{}'. Run `krystal-apps --list` to see all 10 apps.",
            config.app_name
        );
    };

    let manifest = resolve_theme_manifest(config.theme_path.as_ref())?;
    tracing::info!(
        app = entry.name,
        title = entry.title,
        icon = entry.icon_id,
        category = entry.category.as_str(),
        theme = %manifest.name,
        headless = config.headless,
        scale = config.scale,
        "launching krystal-apps mini-app"
    );

    match entry.name {
        "calc" => run_window_app(crate::calc::CalcApp::new(manifest), config, entry),
        "notes" => run_window_app(crate::notes::NotesApp::new(manifest), config, entry),
        "timer" => run_window_app(crate::timer::TimerApp::new(manifest), config, entry),
        "shot" => run_window_app(crate::shot::ShotGuiApp::new(manifest), config, entry),
        "view" => run_window_app(crate::view::ImageViewApp::new(manifest), config, entry),
        "sysmon" => run_window_app(crate::sysmon::SysMonApp::new(manifest), config, entry),
        "colors" => run_window_app(crate::colors::ColorChooserApp::new(manifest), config, entry),
        "mines" => run_window_app(
            crate::mines::MinesApp::with_manifest(crate::mines::MinesDifficulty::Easy, manifest),
            config,
            entry,
        ),
        "blocks" => run_window_app(
            crate::blocks::BlocksApp::with_manifest(manifest),
            config,
            entry,
        ),
        "memory" => run_window_app(
            crate::memory::MemoryApp::with_manifest(
                crate::memory::MemoryDifficulty::Grid4x4,
                manifest,
            ),
            config,
            entry,
        ),
        _ => bail!("unknown mini-app '{}'", entry.name),
    }
}

fn run_window_app<A: theme_engine::WindowApp + 'static>(
    mut app: A,
    config: &LaunchConfig,
    entry: &MiniAppEntry,
) -> Result<()> {
    if config.headless {
        let (w, h) = app.initial_size();
        let pixmap = theme_engine::WindowHost::render_once_headless(&mut app, w, h, config.scale)?;
        println!(
            "krystal-apps: {} ({}) [headless {}x{} scale={:.2}]",
            entry.name,
            entry.title,
            pixmap.width(),
            pixmap.height(),
            config.scale,
        );
        return Ok(());
    }

    theme_engine::WindowHost::run(app).map_err(|e| anyhow::anyhow!("{e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn catalog_has_ten_unique_apps() {
        assert_eq!(MINI_APPS.len(), 10);
        let names: HashSet<&str> = MINI_APPS.iter().map(|a| a.name).collect();
        let desktop_ids: HashSet<&str> = MINI_APPS.iter().map(|a| a.desktop_id).collect();
        assert_eq!(names.len(), 10);
        assert_eq!(desktop_ids.len(), 10);
    }

    #[test]
    fn category_counts_match_seven_utilities_three_games() {
        assert_eq!(apps_by_category(AppCategory::Utilities).len(), 7);
        assert_eq!(apps_by_category(AppCategory::Games).len(), 3);
    }

    #[test]
    fn find_app_is_case_insensitive_and_trimmed() {
        let calc = find_app("  CALC ").expect("calc should exist");
        assert_eq!(calc.title, "KCalc");
        assert_eq!(calc.icon_id, "app/accessories-calculator");
        assert!(find_app("nonexistent").is_none());
    }

    #[test]
    fn list_and_help_contain_all_apps() {
        let list_out = format_app_list();
        let help_out = format_help();
        for app in MINI_APPS {
            assert!(list_out.contains(app.name), "list missing {}", app.name);
            assert!(list_out.contains(app.title), "list missing {}", app.title);
            assert!(help_out.contains(app.name), "help missing {}", app.name);
        }
    }

    #[test]
    fn launch_app_validates_name_and_scale() {
        let ok = LaunchConfig {
            app_name: "mines".to_string(),
            headless: true,
            scale: 1.5,
            theme_path: None,
        };
        assert!(launch_app_by_name(&ok).is_ok());

        let bad_name = LaunchConfig {
            app_name: "unknown".to_string(),
            headless: true,
            scale: 1.0,
            theme_path: None,
        };
        assert!(launch_app_by_name(&bad_name).is_err());

        let bad_scale = LaunchConfig {
            app_name: "calc".to_string(),
            headless: true,
            scale: 0.0,
            theme_path: None,
        };
        assert!(launch_app_by_name(&bad_scale).is_err());
    }
}
