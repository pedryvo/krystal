use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::error::ThemeError;
use crate::manifest::ThemeManifest;

/// Loads and validates declarative `ThemeManifest` TOML files from disk.
pub struct ThemeLoader;

impl ThemeLoader {
    /// Loads and validates a single `ThemeManifest` from a `.toml` file.
    pub fn load_from_file(path: impl AsRef<Path>) -> Result<ThemeManifest, ThemeError> {
        let content = fs::read_to_string(path.as_ref())?;
        let manifest = ThemeManifest::from_toml_str(&content)?;
        Self::validate(&manifest)?;
        Ok(manifest)
    }

    /// Loads and validates all `.toml` preset manifests in `dir`, sorted by `manifest.id`.
    pub fn load_preset_dir(dir: impl AsRef<Path>) -> Result<Vec<ThemeManifest>, ThemeError> {
        let dir = dir.as_ref();
        if !dir.is_dir() {
            return Err(ThemeError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("theme preset directory not found: {}", dir.display()),
            )));
        }

        let mut toml_paths = Vec::new();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() && is_toml_file(&path) {
                toml_paths.push(path);
            }
        }
        toml_paths.sort();

        let mut manifests = Vec::with_capacity(toml_paths.len());
        for path in toml_paths {
            manifests.push(Self::load_from_file(&path)?);
        }
        manifests.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(manifests)
    }

    /// Validates schema invariants and semantic bounds for a `ThemeManifest`.
    pub fn validate(manifest: &ThemeManifest) -> Result<(), ThemeError> {
        require_non_empty("id", &manifest.id)?;
        require_non_empty("name", &manifest.name)?;
        require_non_empty("author", &manifest.author)?;
        require_non_empty("preset", &manifest.preset)?;

        let c = &manifest.colors;
        for (field, value) in [
            ("colors.titlebar_active", &c.titlebar_active),
            ("colors.titlebar_inactive", &c.titlebar_inactive),
            ("colors.surface", &c.surface),
            ("colors.panel", &c.panel),
            ("colors.accent", &c.accent),
            ("colors.text", &c.text),
            ("colors.border", &c.border),
            ("colors.highlight", &c.highlight),
            ("colors.shadow", &c.shadow),
        ] {
            validate_hex_color(field, value)?;
        }

        let m = &manifest.metrics;
        validate_non_negative("metrics.corner_radius", m.corner_radius)?;
        validate_non_negative("metrics.border_width", m.border_width)?;
        validate_positive("metrics.titlebar_height", m.titlebar_height)?;
        validate_positive("metrics.panel_height", m.panel_height)?;
        validate_non_negative("metrics.padding", m.padding)?;
        validate_positive("metrics.icon_sizes.small", m.icon_sizes.small)?;
        validate_positive("metrics.icon_sizes.medium", m.icon_sizes.medium)?;
        validate_positive("metrics.icon_sizes.large", m.icon_sizes.large)?;

        require_non_empty("text.font_family", &manifest.text.font_family)?;
        require_non_empty("text.mono_family", &manifest.text.mono_family)?;
        validate_positive("text.base_size_pt", manifest.text.base_size_pt)?;

        validate_non_negative("blur.offset", manifest.blur.offset)?;
        if !manifest.blur.opacity.is_finite() || !(0.0..=1.0).contains(&manifest.blur.opacity) {
            return Err(ThemeError::Validation(format!(
                "blur.opacity must be between 0.0 and 1.0, got {}",
                manifest.blur.opacity
            )));
        }

        Ok(())
    }
}

/// Event emitted by [`ThemeWatcher`] when a `.toml` theme file is created, modified, or removed.
#[derive(Debug, Clone, PartialEq)]
pub enum ThemeReloadEvent {
    /// A `.toml` theme file was created or modified and successfully validated.
    Reloaded {
        path: PathBuf,
        manifest: Box<ThemeManifest>,
    },
    /// A `.toml` theme file was removed.
    Removed(PathBuf),
    /// A `.toml` theme file changed, but failed to load or validate.
    Error { path: PathBuf, message: String },
}

/// Filesystem watcher that emits [`ThemeReloadEvent`]s for hot-reloading `.toml` theme manifests.
pub struct ThemeWatcher {
    _watcher: RecommendedWatcher,
    rx: Receiver<ThemeReloadEvent>,
}

impl ThemeWatcher {
    /// Starts watching a `.toml` file or directory of `.toml` presets for changes.
    pub fn watch(path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let target = path.as_ref();
        let (tx, rx) = mpsc::channel();

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            let Ok(event) = res else {
                return;
            };
            handle_notify_event(&event, &tx);
        })?;

        watcher.watch(target, RecursiveMode::NonRecursive)?;

        Ok(Self {
            _watcher: watcher,
            rx,
        })
    }

    /// Returns a reference to the underlying `mpsc::Receiver<ThemeReloadEvent>`.
    pub fn receiver(&self) -> &Receiver<ThemeReloadEvent> {
        &self.rx
    }

    /// Attempts to receive a pending reload event without blocking.
    pub fn try_recv(&self) -> Result<ThemeReloadEvent, TryRecvError> {
        self.rx.try_recv()
    }

    /// Waits up to `timeout` for the next reload event.
    pub fn recv_timeout(&self, timeout: Duration) -> Result<ThemeReloadEvent, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }
}

fn handle_notify_event(event: &Event, tx: &mpsc::Sender<ThemeReloadEvent>) {
    let is_remove = matches!(event.kind, EventKind::Remove(_));
    let is_upsert = matches!(event.kind, EventKind::Create(_) | EventKind::Modify(_));

    if !is_remove && !is_upsert {
        return;
    }

    for path in &event.paths {
        if !is_toml_file(path) {
            continue;
        }

        if is_remove || !path.exists() {
            let _ = tx.send(ThemeReloadEvent::Removed(path.clone()));
            continue;
        }

        match ThemeLoader::load_from_file(path) {
            Ok(manifest) => {
                let _ = tx.send(ThemeReloadEvent::Reloaded {
                    path: path.clone(),
                    manifest: Box::new(manifest),
                });
            }
            Err(err) => {
                let _ = tx.send(ThemeReloadEvent::Error {
                    path: path.clone(),
                    message: err.to_string(),
                });
            }
        }
    }
}

fn is_toml_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
}

fn require_non_empty(field: &str, value: &str) -> Result<(), ThemeError> {
    if value.trim().is_empty() {
        return Err(ThemeError::Validation(format!(
            "field '{field}' must not be empty"
        )));
    }
    Ok(())
}

fn validate_hex_color(field: &str, value: &str) -> Result<(), ThemeError> {
    let hex = value.strip_prefix('#').ok_or_else(|| {
        ThemeError::Validation(format!(
            "color '{field}' must start with '#', got '{value}'"
        ))
    })?;

    if !matches!(hex.len(), 6 | 8) || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ThemeError::Validation(format!(
            "color '{field}' must be #RRGGBB or #RRGGBBAA, got '{value}'"
        )));
    }
    Ok(())
}

fn validate_non_negative(field: &str, value: f32) -> Result<(), ThemeError> {
    if !value.is_finite() || value < 0.0 {
        return Err(ThemeError::Validation(format!(
            "metric '{field}' must be finite and >= 0.0, got {value}"
        )));
    }
    Ok(())
}

fn validate_positive(field: &str, value: f32) -> Result<(), ThemeError> {
    if !value.is_finite() || value <= 0.0 {
        return Err(ThemeError::Validation(format!(
            "metric '{field}' must be finite and > 0.0, got {value}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{TextHintingMode, WindowButtonLayout};

    fn workspace_themes_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("themes")
    }

    #[test]
    fn load_official_presets_from_themes_dir() {
        let dir = workspace_themes_dir();
        let manifests =
            ThemeLoader::load_preset_dir(&dir).expect("load all official preset manifests");
        assert_eq!(manifests.len(), 4);

        let by_id = |id: &str| -> &ThemeManifest {
            manifests
                .iter()
                .find(|m| m.id == id)
                .unwrap_or_else(|| panic!("missing preset '{id}'"))
        };

        let plastik = by_id("plastik");
        assert_eq!(plastik.window_button_layout, WindowButtonLayout::Right);
        assert_eq!(plastik.text.hinting_mode, TextHintingMode::RigidGrid);
        assert!(!plastik.blur.enabled);
        assert!((plastik.metrics.border_width - 1.0).abs() < f32::EPSILON);
        assert!((2.0..=3.0).contains(&plastik.metrics.corner_radius));
        assert_eq!(plastik.colors.titlebar_active, "#418edc");

        let liquid = by_id("liquid-glass");
        assert!(liquid.blur.enabled);
        assert_eq!(liquid.blur.passes, 1);

        let aqua = by_id("aqua-fruit-2000");
        assert_eq!(aqua.window_button_layout, WindowButtonLayout::Left);
        assert_eq!(aqua.text.hinting_mode, TextHintingMode::Smooth);

        let aero = by_id("frutiger-aero");
        assert!(aero.blur.enabled);
        assert_eq!(aero.text.hinting_mode, TextHintingMode::Smooth);
        assert!(aero.blur.opacity < 0.8);
    }

    #[test]
    fn validation_rejects_invalid_fields() {
        let mut bad_color = ThemeManifest::plastik_2026();
        bad_color.colors.accent = "not-a-color".to_string();
        assert!(matches!(
            ThemeLoader::validate(&bad_color),
            Err(ThemeError::Validation(_))
        ));

        let mut empty_id = ThemeManifest::plastik_2026();
        empty_id.id = "   ".to_string();
        assert!(matches!(
            ThemeLoader::validate(&empty_id),
            Err(ThemeError::Validation(_))
        ));

        let mut neg_radius = ThemeManifest::plastik_2026();
        neg_radius.metrics.corner_radius = -1.0;
        assert!(matches!(
            ThemeLoader::validate(&neg_radius),
            Err(ThemeError::Validation(_))
        ));

        let mut bad_opacity = ThemeManifest::plastik_2026();
        bad_opacity.blur.opacity = 1.5;
        assert!(matches!(
            ThemeLoader::validate(&bad_opacity),
            Err(ThemeError::Validation(_))
        ));
    }

    #[test]
    fn hot_reload_watcher_emits_event_on_toml_change() {
        let unique = format!(
            "kde35_theme_watcher_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock")
                .as_nanos()
        );
        let temp_dir = std::env::temp_dir().join(unique);
        fs::create_dir_all(&temp_dir).expect("create temp dir");

        let theme_path = temp_dir.join("custom.toml");
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.id = "custom-hot".to_string();
        manifest.name = "Initial Name".to_string();
        fs::write(&theme_path, manifest.to_toml_string().unwrap()).expect("write initial theme");

        let watcher = ThemeWatcher::watch(&temp_dir).expect("start ThemeWatcher");

        // Give inotify a brief moment to register the watch, then update the file.
        std::thread::sleep(Duration::from_millis(50));
        manifest.name = "Reloaded Name".to_string();
        manifest.colors.accent = "#ff7a2f".to_string();
        fs::write(&theme_path, manifest.to_toml_string().unwrap()).expect("write updated theme");

        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut saw_reloaded = false;
        while std::time::Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            match watcher.recv_timeout(remaining) {
                Ok(ThemeReloadEvent::Reloaded {
                    manifest: reloaded, ..
                }) if reloaded.name == "Reloaded Name"
                    && reloaded.colors.accent == "#ff7a2f" =>
                {
                    saw_reloaded = true;
                    break;
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }

        let _ = fs::remove_dir_all(&temp_dir);
        assert!(
            saw_reloaded,
            "expected ThemeReloadEvent::Reloaded with updated manifest"
        );
    }
}
