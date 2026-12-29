//! Configurable keybinding registry, TOML + Hyprland `.conf` parsers, and live hot-reload watcher.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Deserialize;
use tracing::{debug, warn};

use crate::input_router::InputKey;
use crate::tiling::{Direction, KeyModifiers};

const MAX_SOURCE_DEPTH: usize = 16;

/// Canonicalized key combination (`modifiers + key`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    pub mods: KeyModifiers,
    pub key: InputKey,
}

impl KeyCombo {
    /// Creates a new [`KeyCombo`].
    #[must_use]
    pub const fn new(mods: KeyModifiers, key: InputKey) -> Self {
        Self { mods, key }
    }
}

/// Action executed when a [`KeyCombo`] matches in [`KeybindRegistry`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum KeybindAction {
    Exec(String),
    CloseWindow,
    MaximizeWindow,
    ToggleWorkspaceTiling,
    ToggleWindowFloating,
    FocusDir(Direction),
    MoveOrSnapDir(Direction),
    SwitcherNext,
    SwitcherPrev,
    SwitchDesktop(u32),
    MoveToDesktop(u32),
    ToggleScratchpad,
    MoveToScratchpad,
    KRunner,
    PowerUserMenu,
    DictationToggle,
    LockSession,
    AudioVolumeUp,
    AudioVolumeDown,
    AudioMute,
    MediaPlayPause,
    MediaNext,
    MediaPrev,
    BrightnessUp,
    BrightnessDown,
}

/// Registry mapping [`KeyCombo`]s to [`KeybindAction`]s.
///
/// Supports loading from TOML (`bindings.toml`) and Hyprland-style `.conf` (`bindings.conf`),
/// including `$variables`, `source = ...` includes, and `unbind` overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeybindRegistry {
    bindings: HashMap<KeyCombo, KeybindAction>,
}

impl Default for KeybindRegistry {
    fn default() -> Self {
        Self::defaults()
    }
}

impl KeybindRegistry {
    /// Creates an empty [`KeybindRegistry`] with no bindings.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            bindings: HashMap::new(),
        }
    }

    /// Creates a [`KeybindRegistry`] populated with Krystal's complete default keybindings.
    #[must_use]
    pub fn defaults() -> Self {
        let mut reg = Self::empty();
        let super_only = KeyModifiers {
            super_key: true,
            ..Default::default()
        };
        let super_shift = KeyModifiers {
            super_key: true,
            shift: true,
            ..Default::default()
        };
        let alt_only = KeyModifiers {
            alt: true,
            ..Default::default()
        };
        let alt_shift = KeyModifiers {
            alt: true,
            shift: true,
            ..Default::default()
        };
        let super_alt = KeyModifiers {
            super_key: true,
            alt: true,
            ..Default::default()
        };
        let shift_only = KeyModifiers {
            shift: true,
            ..Default::default()
        };
        let none = KeyModifiers::default();

        // Apps & Shell
        reg.bind(
            KeyCombo::new(super_only, InputKey::Return),
            KeybindAction::Exec("ghostty".to_string()),
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyE),
            KeybindAction::Exec("krate".to_string()),
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyC),
            KeybindAction::Exec("krystal-control".to_string()),
        );
        reg.bind(
            KeyCombo::new(alt_only, InputKey::F2),
            KeybindAction::KRunner,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::Space),
            KeybindAction::KRunner,
        );
        reg.bind(
            KeyCombo::new(super_alt, InputKey::Space),
            KeybindAction::PowerUserMenu,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyD),
            KeybindAction::DictationToggle,
        );

        // Windows & Tiling
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyQ),
            KeybindAction::CloseWindow,
        );
        reg.bind(
            KeyCombo::new(alt_only, InputKey::F4),
            KeybindAction::CloseWindow,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyM),
            KeybindAction::MaximizeWindow,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyT),
            KeybindAction::ToggleWorkspaceTiling,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyF),
            KeybindAction::ToggleWindowFloating,
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::Left),
            KeybindAction::FocusDir(Direction::Left),
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::Right),
            KeybindAction::FocusDir(Direction::Right),
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::Up),
            KeybindAction::FocusDir(Direction::Up),
        );
        reg.bind(
            KeyCombo::new(super_only, InputKey::Down),
            KeybindAction::FocusDir(Direction::Down),
        );
        reg.bind(
            KeyCombo::new(super_shift, InputKey::Left),
            KeybindAction::MoveOrSnapDir(Direction::Left),
        );
        reg.bind(
            KeyCombo::new(super_shift, InputKey::Right),
            KeybindAction::MoveOrSnapDir(Direction::Right),
        );
        reg.bind(
            KeyCombo::new(super_shift, InputKey::Up),
            KeybindAction::MoveOrSnapDir(Direction::Up),
        );
        reg.bind(
            KeyCombo::new(super_shift, InputKey::Down),
            KeybindAction::MoveOrSnapDir(Direction::Down),
        );
        reg.bind(
            KeyCombo::new(alt_only, InputKey::Tab),
            KeybindAction::SwitcherNext,
        );
        reg.bind(
            KeyCombo::new(alt_shift, InputKey::Tab),
            KeybindAction::SwitcherPrev,
        );

        // Virtual Desktops 1..=8
        for desktop in 1..=8u32 {
            let key = InputKey::Digit(desktop as u8);
            reg.bind(
                KeyCombo::new(super_only, key),
                KeybindAction::SwitchDesktop(desktop),
            );
            reg.bind(
                KeyCombo::new(super_shift, key),
                KeybindAction::MoveToDesktop(desktop),
            );
        }

        // Special Workspace (Scratchpad)
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyS),
            KeybindAction::ToggleScratchpad,
        );
        reg.bind(
            KeyCombo::new(super_alt, InputKey::KeyS),
            KeybindAction::MoveToScratchpad,
        );

        // Session, Screenshots & Media
        reg.bind(
            KeyCombo::new(super_only, InputKey::KeyL),
            KeybindAction::LockSession,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::Print),
            KeybindAction::Exec("krystal shot area".to_string()),
        );
        reg.bind(
            KeyCombo::new(super_shift, InputKey::KeyS),
            KeybindAction::Exec("krystal shot area".to_string()),
        );
        reg.bind(
            KeyCombo::new(shift_only, InputKey::Print),
            KeybindAction::Exec("krystal shot full".to_string()),
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioRaiseVolume),
            KeybindAction::AudioVolumeUp,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioLowerVolume),
            KeybindAction::AudioVolumeDown,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioMute),
            KeybindAction::AudioMute,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioPlay),
            KeybindAction::MediaPlayPause,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioNext),
            KeybindAction::MediaNext,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86AudioPrev),
            KeybindAction::MediaPrev,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86MonBrightnessUp),
            KeybindAction::BrightnessUp,
        );
        reg.bind(
            KeyCombo::new(none, InputKey::XF86MonBrightnessDown),
            KeybindAction::BrightnessDown,
        );

        reg
    }

    /// Inserts or overrides a keybinding.
    pub fn bind(&mut self, combo: KeyCombo, action: KeybindAction) {
        self.bindings.insert(combo, action);
    }

    /// Removes a keybinding if present.
    pub fn unbind(&mut self, combo: &KeyCombo) -> Option<KeybindAction> {
        self.bindings.remove(combo)
    }

    /// Looks up the action bound to `(mods, key)`.
    #[must_use]
    pub fn lookup(&self, mods: KeyModifiers, key: InputKey) -> Option<&KeybindAction> {
        self.bindings.get(&KeyCombo::new(mods, key))
    }

    /// Returns the number of registered keybindings.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bindings.len()
    }

    /// Returns `true` if no keybindings are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bindings.is_empty()
    }

    /// Iterates over all `(KeyCombo, KeybindAction)` entries.
    pub fn iter(&self) -> impl Iterator<Item = (&KeyCombo, &KeybindAction)> {
        self.bindings.iter()
    }

    /// Parses a TOML configuration string on top of [`KeybindRegistry::defaults()`].
    pub fn from_toml_str(src: &str, base_dir: Option<&Path>) -> Result<Self> {
        let mut reg = Self::defaults();
        let mut vars = HashMap::new();
        let mut visited = HashSet::new();
        reg.apply_toml_str(src, base_dir, &mut vars, &mut visited, 0)?;
        Ok(reg)
    }

    /// Parses a Hyprland-style `.conf` string on top of [`KeybindRegistry::defaults()`].
    pub fn from_conf_str(src: &str, base_dir: Option<&Path>) -> Result<Self> {
        let mut reg = Self::defaults();
        let mut vars = HashMap::new();
        let mut visited = HashSet::new();
        reg.apply_conf_str(src, base_dir, &mut vars, &mut visited, 0)?;
        Ok(reg)
    }

    /// Loads a keybinding file (`.toml` or `.conf`) on top of [`KeybindRegistry::defaults()`].
    pub fn from_file(path: &Path) -> Result<Self> {
        let mut reg = Self::defaults();
        let mut vars = HashMap::new();
        let mut visited = HashSet::new();
        reg.apply_file(path, &mut vars, &mut visited, 0)?;
        Ok(reg)
    }

    /// Returns the default user config candidate paths (`bindings.toml`, `bindings.conf`)
    /// inside `$XDG_CONFIG_HOME/krystal` or `~/.config/krystal`.
    #[must_use]
    pub fn default_user_config_paths() -> Vec<PathBuf> {
        let Some(config_dir) = user_config_dir() else {
            return Vec::new();
        };
        let krystal_dir = config_dir.join("krystal");
        vec![
            krystal_dir.join("bindings.toml"),
            krystal_dir.join("bindings.conf"),
        ]
    }

    /// Loads `~/.config/krystal/bindings.toml` or `bindings.conf` if present,
    /// falling back to [`KeybindRegistry::defaults()`].
    #[must_use]
    pub fn load_default_user_config() -> Self {
        for path in Self::default_user_config_paths() {
            if path.is_file() {
                match Self::from_file(&path) {
                    Ok(reg) => {
                        debug!(path = %path.display(), count = reg.len(), "loaded user keybinds");
                        return reg;
                    }
                    Err(err) => {
                        warn!(path = %path.display(), %err, "failed to load user keybinds, using defaults");
                        return Self::defaults();
                    }
                }
            }
        }
        Self::defaults()
    }

    fn apply_file(
        &mut self,
        path: &Path,
        vars: &mut HashMap<String, String>,
        visited: &mut HashSet<PathBuf>,
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_SOURCE_DEPTH {
            bail!(
                "exceeded maximum source include depth ({MAX_SOURCE_DEPTH}) at {}",
                path.display()
            );
        }

        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if !visited.insert(canonical.clone()) {
            return Ok(());
        }

        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read keybind config {}", path.display()))?;
        let base_dir = path.parent();

        let is_toml = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"));

        if is_toml {
            self.apply_toml_str(&content, base_dir, vars, visited, depth)
        } else {
            self.apply_conf_str(&content, base_dir, vars, visited, depth)
        }
    }

    fn apply_toml_str(
        &mut self,
        src: &str,
        base_dir: Option<&Path>,
        vars: &mut HashMap<String, String>,
        visited: &mut HashSet<PathBuf>,
        depth: usize,
    ) -> Result<()> {
        let doc: TomlKeybindFile = toml::from_str(src).context("failed to parse keybinds TOML")?;

        for (k, v) in doc.variables {
            let expanded = expand_vars(&v, vars);
            vars.insert(k, expanded);
        }

        for raw_source in doc.source {
            let expanded = expand_vars(&raw_source, vars);
            let resolved = resolve_source_path(&expanded, base_dir);
            self.apply_file(&resolved, vars, visited, depth + 1)?;
        }

        for entry in doc.unbind {
            let combo = parse_toml_combo(&entry.mods, &entry.key, vars)?;
            self.unbind(&combo);
        }

        for entry in doc.bind {
            let combo = parse_toml_combo(&entry.mods, &entry.key, vars)?;
            let action_str = expand_vars(&entry.action, vars);
            let args_str = entry.args.as_deref().map(|s| expand_vars(s, vars));
            let action = parse_action(&action_str, args_str.as_deref())?;
            self.bind(combo, action);
        }

        Ok(())
    }

    fn apply_conf_str(
        &mut self,
        src: &str,
        base_dir: Option<&Path>,
        vars: &mut HashMap<String, String>,
        visited: &mut HashSet<PathBuf>,
        depth: usize,
    ) -> Result<()> {
        for (idx, raw_line) in src.lines().enumerate() {
            let line_no = idx + 1;
            let line = strip_conf_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            if let Some(rest) = line.strip_prefix('$') {
                let Some((name, value)) = rest.split_once('=') else {
                    bail!("line {line_no}: expected `$var = value`");
                };
                let key = name.trim().to_string();
                let val = expand_vars(value.trim(), vars);
                vars.insert(key, val);
                continue;
            }

            let Some((lhs, rhs)) = line.split_once('=') else {
                bail!("line {line_no}: expected `key = value`");
            };
            let directive = lhs.trim().to_ascii_lowercase();
            let rhs = rhs.trim();

            match directive.as_str() {
                "source" => {
                    let expanded = expand_vars(rhs, vars);
                    let resolved = resolve_source_path(&expanded, base_dir);
                    self.apply_file(&resolved, vars, visited, depth + 1)?;
                }
                "unbind" => {
                    let Some((mods_raw, key_raw)) = rhs.split_once(',') else {
                        bail!("line {line_no}: `unbind` requires `MODS, KEY`");
                    };
                    let combo = parse_conf_combo(mods_raw, key_raw, vars)
                        .with_context(|| format!("line {line_no}: invalid unbind"))?;
                    self.unbind(&combo);
                }
                "bind" | "bindl" | "bindel" | "binde" | "bindr" | "bindm" => {
                    let parts: Vec<&str> = rhs.splitn(4, ',').collect();
                    if parts.len() < 3 {
                        bail!("line {line_no}: `bind` requires `MODS, KEY, ACTION[, ARGS]`");
                    }
                    let combo = parse_conf_combo(parts[0], parts[1], vars)
                        .with_context(|| format!("line {line_no}: invalid bind combo"))?;
                    let action_str = expand_vars(parts[2].trim(), vars);
                    let args_str = parts.get(3).map(|s| expand_vars(s.trim(), vars));
                    let action = parse_action(&action_str, args_str.as_deref())
                        .with_context(|| format!("line {line_no}: invalid bind action"))?;
                    self.bind(combo, action);
                }
                "bindd" => {
                    let parts: Vec<&str> = rhs.splitn(5, ',').collect();
                    if parts.len() < 4 {
                        bail!("line {line_no}: `bindd` requires `MODS, KEY, DESC, ACTION[, ARGS]`");
                    }
                    let combo = parse_conf_combo(parts[0], parts[1], vars)
                        .with_context(|| format!("line {line_no}: invalid bindd combo"))?;
                    let action_str = expand_vars(parts[3].trim(), vars);
                    let args_str = parts.get(4).map(|s| expand_vars(s.trim(), vars));
                    let action = parse_action(&action_str, args_str.as_deref())
                        .with_context(|| format!("line {line_no}: invalid bindd action"))?;
                    self.bind(combo, action);
                }
                other => {
                    bail!("line {line_no}: unknown directive `{other}`");
                }
            }
        }

        Ok(())
    }
}

/// Live file watcher that reloads [`KeybindRegistry`] when config files change.
pub struct KeybindWatcher {
    _watcher: RecommendedWatcher,
    rx: Receiver<KeybindRegistry>,
    watched_files: Vec<PathBuf>,
}

impl KeybindWatcher {
    /// Starts watching `paths` (e.g. `~/.config/krystal/bindings.toml` and `bindings.conf`).
    ///
    /// Watches the parent directory of each path so atomic editor saves (write-temp + rename)
    /// are detected reliably on Linux.
    pub fn watch(paths: Vec<PathBuf>) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let tracked: Vec<PathBuf> = paths
            .iter()
            .map(|p| {
                p.parent()
                    .and_then(|dir| dir.canonicalize().ok())
                    .map_or_else(
                        || p.clone(),
                        |dir| match p.file_name() {
                            Some(name) => dir.join(name),
                            None => p.clone(),
                        },
                    )
            })
            .collect();

        let tracked_for_cb = tracked.clone();
        let mut last_emit = Instant::now() - Duration::from_secs(10);

        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    if !matches!(
                        event.kind,
                        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
                    ) {
                        return;
                    }
                    let relevant = event.paths.iter().any(|ev_path| {
                        let ev_norm = ev_path
                            .parent()
                            .and_then(|d| d.canonicalize().ok())
                            .zip(ev_path.file_name())
                            .map_or_else(|| ev_path.clone(), |(d, n)| d.join(n));
                        tracked_for_cb.iter().any(|t| t == &ev_norm || t == ev_path)
                    });
                    if !relevant {
                        return;
                    }
                    // Coalesce rapid editor write events.
                    let now = Instant::now();
                    if now.duration_since(last_emit) < Duration::from_millis(50) {
                        return;
                    }
                    last_emit = now;

                    for candidate in &tracked_for_cb {
                        if candidate.is_file() {
                            match KeybindRegistry::from_file(candidate) {
                                Ok(reg) => {
                                    let _ = tx.send(reg);
                                }
                                Err(err) => {
                                    warn!(
                                        path = %candidate.display(),
                                        %err,
                                        "hot-reload ignored invalid keybind config"
                                    );
                                }
                            }
                            return;
                        }
                    }
                    let _ = tx.send(KeybindRegistry::defaults());
                }
                Err(err) => {
                    warn!(%err, "keybind file watcher error");
                }
            })
            .context("failed to initialize keybind file watcher")?;

        let mut watched_dirs = HashSet::new();
        for path in &tracked {
            if let Some(parent) = path.parent()
                && parent.exists()
                && watched_dirs.insert(parent.to_path_buf())
            {
                watcher
                    .watch(parent, RecursiveMode::NonRecursive)
                    .with_context(|| format!("failed to watch directory {}", parent.display()))?;
            }
        }

        Ok(Self {
            _watcher: watcher,
            rx,
            watched_files: tracked,
        })
    }

    /// Watches the default user config paths (`~/.config/krystal/bindings.toml` and `bindings.conf`).
    pub fn watch_default_user_config() -> Result<Self> {
        Self::watch(KeybindRegistry::default_user_config_paths())
    }

    /// Returns the newest reloaded [`KeybindRegistry`] if a file change occurred, draining stale queued reloads.
    #[must_use]
    pub fn poll_reload(&self) -> Option<KeybindRegistry> {
        let mut latest = None;
        while let Ok(reg) = self.rx.try_recv() {
            latest = Some(reg);
        }
        latest
    }

    /// Returns the watched file paths.
    #[must_use]
    pub fn watched_files(&self) -> &[PathBuf] {
        &self.watched_files
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(default)]
struct TomlKeybindFile {
    variables: HashMap<String, String>,
    #[serde(deserialize_with = "deserialize_string_or_vec")]
    source: Vec<String>,
    bind: Vec<TomlBindEntry>,
    unbind: Vec<TomlUnbindEntry>,
}

fn deserialize_string_or_vec<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct StringOrVec;

    impl<'de> serde::de::Visitor<'de> for StringOrVec {
        type Value = Vec<String>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a string or a sequence of strings")
        }

        fn visit_str<E>(self, value: &str) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(vec![value.to_string()])
        }

        fn visit_string<E>(self, value: String) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(vec![value])
        }

        fn visit_seq<A>(self, mut seq: A) -> std::result::Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut out = Vec::new();
            while let Some(item) = seq.next_element::<String>()? {
                out.push(item);
            }
            Ok(out)
        }
    }

    deserializer.deserialize_any(StringOrVec)
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TomlMods {
    Single(String),
    Many(Vec<String>),
}

impl Default for TomlMods {
    fn default() -> Self {
        Self::Many(Vec::new())
    }
}

#[derive(Debug, Deserialize)]
struct TomlBindEntry {
    #[serde(default)]
    mods: TomlMods,
    key: String,
    action: String,
    #[serde(alias = "command")]
    args: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TomlUnbindEntry {
    #[serde(default)]
    mods: TomlMods,
    key: String,
}

fn parse_toml_combo(
    mods_raw: &TomlMods,
    key_raw: &str,
    vars: &HashMap<String, String>,
) -> Result<KeyCombo> {
    let mods = match mods_raw {
        TomlMods::Single(s) => parse_mods_str(&expand_vars(s, vars))?,
        TomlMods::Many(list) => {
            let mut joined = String::new();
            for item in list {
                if !joined.is_empty() {
                    joined.push(' ');
                }
                joined.push_str(&expand_vars(item, vars));
            }
            parse_mods_str(&joined)?
        }
    };
    let key_expanded = expand_vars(key_raw.trim(), vars);
    let key =
        InputKey::parse(&key_expanded).ok_or_else(|| anyhow!("unknown key `{key_expanded}`"))?;
    Ok(KeyCombo::new(mods, key))
}

fn parse_conf_combo(
    mods_raw: &str,
    key_raw: &str,
    vars: &HashMap<String, String>,
) -> Result<KeyCombo> {
    let mods_expanded = expand_vars(mods_raw.trim(), vars);
    let mods = parse_mods_str(&mods_expanded)?;
    let key_expanded = expand_vars(key_raw.trim(), vars);
    let key =
        InputKey::parse(&key_expanded).ok_or_else(|| anyhow!("unknown key `{key_expanded}`"))?;
    Ok(KeyCombo::new(mods, key))
}

/// Parses a modifier specification such as `"SUPER + SHIFT"`, `"ALT"`, or `""`.
pub fn parse_mods_str(raw: &str) -> Result<KeyModifiers> {
    let mut mods = KeyModifiers::default();
    for token in raw
        .split(|c: char| c.is_whitespace() || c == '+' || c == '|')
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        match token.to_ascii_uppercase().as_str() {
            "SUPER" | "MOD4" | "LOGO" | "META" | "WIN" => mods.super_key = true,
            "SHIFT" => mods.shift = true,
            "CTRL" | "CONTROL" => mods.ctrl = true,
            "ALT" | "MOD1" => mods.alt = true,
            "NONE" => {}
            other => bail!("unknown modifier `{other}`"),
        }
    }
    Ok(mods)
}

fn parse_action(action_raw: &str, args_raw: Option<&str>) -> Result<KeybindAction> {
    let action_norm = action_raw.trim().to_ascii_lowercase().replace('-', "_");
    let args = args_raw.map(str::trim).filter(|s| !s.is_empty());

    match action_norm.as_str() {
        "exec" => {
            let cmd = args.ok_or_else(|| anyhow!("`exec` action requires command args"))?;
            Ok(KeybindAction::Exec(cmd.to_string()))
        }
        "close_window" | "killactive" | "close" => Ok(KeybindAction::CloseWindow),
        "maximize_window" | "maximize" | "fullscreen" => Ok(KeybindAction::MaximizeWindow),
        "toggle_workspace_tiling" | "toggle_tiling" => Ok(KeybindAction::ToggleWorkspaceTiling),
        "toggle_window_floating" | "togglefloating" | "toggle_floating" => {
            Ok(KeybindAction::ToggleWindowFloating)
        }
        "focus_dir" | "movefocus" => {
            let dir_str = args.ok_or_else(|| anyhow!("`{action_norm}` requires a direction"))?;
            Ok(KeybindAction::FocusDir(parse_direction(dir_str)?))
        }
        "move_or_snap_dir" | "swapwindow" | "move_or_snap" => {
            let dir_str = args.ok_or_else(|| anyhow!("`{action_norm}` requires a direction"))?;
            Ok(KeybindAction::MoveOrSnapDir(parse_direction(dir_str)?))
        }
        "switcher_next" => Ok(KeybindAction::SwitcherNext),
        "switcher_prev" => Ok(KeybindAction::SwitcherPrev),
        "switch_desktop" | "workspace" => {
            let id_str = args.ok_or_else(|| anyhow!("`{action_norm}` requires desktop id"))?;
            let id: u32 = id_str
                .parse()
                .with_context(|| format!("invalid desktop id `{id_str}`"))?;
            Ok(KeybindAction::SwitchDesktop(id))
        }
        "move_to_desktop" | "movetoworkspace" => {
            let id_str = args.ok_or_else(|| anyhow!("`{action_norm}` requires desktop id"))?;
            let id: u32 = id_str
                .parse()
                .with_context(|| format!("invalid desktop id `{id_str}`"))?;
            Ok(KeybindAction::MoveToDesktop(id))
        }
        "toggle_scratchpad" | "togglespecialworkspace" | "scratchpad_toggle" => {
            Ok(KeybindAction::ToggleScratchpad)
        }
        "move_to_scratchpad" | "movetoscratchpad" | "scratchpad_move" => {
            Ok(KeybindAction::MoveToScratchpad)
        }
        "krunner" => Ok(KeybindAction::KRunner),
        "power_user_menu" => Ok(KeybindAction::PowerUserMenu),
        "dictation_toggle" => Ok(KeybindAction::DictationToggle),
        "lock_session" | "lock" => Ok(KeybindAction::LockSession),
        "audio_volume_up" => Ok(KeybindAction::AudioVolumeUp),
        "audio_volume_down" => Ok(KeybindAction::AudioVolumeDown),
        "audio_mute" => Ok(KeybindAction::AudioMute),
        "media_play_pause" => Ok(KeybindAction::MediaPlayPause),
        "media_next" => Ok(KeybindAction::MediaNext),
        "media_prev" => Ok(KeybindAction::MediaPrev),
        "brightness_up" => Ok(KeybindAction::BrightnessUp),
        "brightness_down" => Ok(KeybindAction::BrightnessDown),
        other => bail!("unknown keybind action `{other}`"),
    }
}

fn parse_direction(raw: &str) -> Result<Direction> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "l" | "left" => Ok(Direction::Left),
        "r" | "right" => Ok(Direction::Right),
        "u" | "up" => Ok(Direction::Up),
        "d" | "down" => Ok(Direction::Down),
        other => bail!("unknown direction `{other}`"),
    }
}

fn strip_conf_comment(line: &str) -> &str {
    let mut in_quotes = false;
    let mut prev_escape = false;
    for (idx, ch) in line.char_indices() {
        if prev_escape {
            prev_escape = false;
            continue;
        }
        if ch == '\\' {
            prev_escape = true;
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            continue;
        }
        if ch == '#' && !in_quotes {
            return &line[..idx];
        }
    }
    line
}

fn expand_vars(input: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();

    while let Some((_, ch)) = chars.next() {
        if ch != '$' {
            out.push(ch);
            continue;
        }

        if let Some(&(_, '{')) = chars.peek() {
            chars.next();
            let mut name = String::new();
            let mut closed = false;
            for (_, c) in chars.by_ref() {
                if c == '}' {
                    closed = true;
                    break;
                }
                name.push(c);
            }
            if closed && let Some(val) = vars.get(&name) {
                out.push_str(val);
            } else {
                out.push_str("${");
                out.push_str(&name);
                if closed {
                    out.push('}');
                }
            }
        } else {
            let mut name = String::new();
            while let Some(&(_, c)) = chars.peek() {
                if c.is_ascii_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if !name.is_empty()
                && let Some(val) = vars.get(&name)
            {
                out.push_str(val);
            } else {
                out.push('$');
                out.push_str(&name);
            }
        }
    }

    out
}

fn resolve_source_path(raw: &str, base_dir: Option<&Path>) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(stripped) = trimmed.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(stripped);
    }
    let path = PathBuf::from(trimmed);
    if path.is_relative()
        && let Some(dir) = base_dir
    {
        return dir.join(path);
    }
    path
}

fn user_config_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg));
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static TEST_DIR_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn make_temp_dir(label: &str) -> PathBuf {
        let id = TEST_DIR_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "krystal-keybinds-test-{}-{}-{}",
            label,
            std::process::id(),
            id
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn parses_shipped_bindings_toml_and_conf_identically() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let toml_path = repo_root.join("config/bindings.toml");
        let conf_path = repo_root.join("config/bindings.conf");

        let from_toml = KeybindRegistry::from_file(&toml_path).expect("parse config/bindings.toml");
        let from_conf = KeybindRegistry::from_file(&conf_path).expect("parse config/bindings.conf");
        let defaults = KeybindRegistry::defaults();

        assert_eq!(from_toml, defaults);
        assert_eq!(from_conf, defaults);

        let super_only = KeyModifiers {
            super_key: true,
            ..Default::default()
        };
        assert_eq!(
            defaults.lookup(super_only, InputKey::Return),
            Some(&KeybindAction::Exec("ghostty".to_string()))
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyE),
            Some(&KeybindAction::Exec("krate".to_string()))
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyC),
            Some(&KeybindAction::Exec("krystal-control".to_string()))
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyQ),
            Some(&KeybindAction::CloseWindow)
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyM),
            Some(&KeybindAction::MaximizeWindow)
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyL),
            Some(&KeybindAction::LockSession)
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::Digit(8)),
            Some(&KeybindAction::SwitchDesktop(8))
        );
        assert_eq!(
            defaults.lookup(KeyModifiers::default(), InputKey::XF86AudioMute),
            Some(&KeybindAction::AudioMute)
        );
        assert_eq!(
            defaults.lookup(super_only, InputKey::KeyS),
            Some(&KeybindAction::ToggleScratchpad)
        );
        assert_eq!(
            defaults.lookup(
                KeyModifiers {
                    super_key: true,
                    alt: true,
                    ..Default::default()
                },
                InputKey::KeyS
            ),
            Some(&KeybindAction::MoveToScratchpad)
        );
    }

    #[test]
    fn parses_scratchpad_keybinds_from_conf() {
        let dir = make_temp_dir("scratchpad-conf");
        let conf = dir.join("bindings.conf");
        std::fs::write(
            &conf,
            "bind = SUPER, S, toggle_scratchpad\nbind = SUPER ALT, S, move_to_scratchpad\n",
        )
        .expect("write bindings.conf");

        let reg = KeybindRegistry::from_file(&conf).expect("load scratchpad conf");
        assert_eq!(
            reg.lookup(
                KeyModifiers {
                    super_key: true,
                    ..Default::default()
                },
                InputKey::KeyS
            ),
            Some(&KeybindAction::ToggleScratchpad)
        );
        assert_eq!(
            reg.lookup(
                KeyModifiers {
                    super_key: true,
                    alt: true,
                    ..Default::default()
                },
                InputKey::KeyS
            ),
            Some(&KeybindAction::MoveToScratchpad)
        );
    }

    #[test]
    fn parses_conf_with_variables_source_unbind_and_override() {
        let dir = make_temp_dir("conf-source");
        let extra = dir.join("extra.conf");
        std::fs::write(
            &extra,
            r#"
$customTerm = kitty
bind = $mainMod, Return, exec, $customTerm
"#,
        )
        .expect("write extra.conf");

        let main_conf = dir.join("bindings.conf");
        std::fs::write(
            &main_conf,
            r#"
$mainMod = SUPER
unbind = ALT, F4
bind = $mainMod, R, krunner
source = ./extra.conf
"#,
        )
        .expect("write bindings.conf");

        let reg = KeybindRegistry::from_file(&main_conf).expect("parse main.conf");
        let alt_only = KeyModifiers {
            alt: true,
            ..Default::default()
        };
        let super_only = KeyModifiers {
            super_key: true,
            ..Default::default()
        };

        // ALT+F4 was unbound
        assert_eq!(reg.lookup(alt_only, InputKey::F4), None);
        // SUPER+R was bound to KRunner
        assert_eq!(
            reg.lookup(super_only, InputKey::KeyR),
            Some(&KeybindAction::KRunner)
        );
        // source = ./extra.conf overrode SUPER+Return to kitty
        assert_eq!(
            reg.lookup(super_only, InputKey::Return),
            Some(&KeybindAction::Exec("kitty".to_string()))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_toml_with_variables_source_unbind_and_override() {
        let dir = make_temp_dir("toml-source");
        let extra = dir.join("extra.toml");
        std::fs::write(
            &extra,
            r#"
[[bind]]
mods = ["$mainMod"]
key = "R"
action = "krunner"
"#,
        )
        .expect("write extra.toml");

        let main_toml = dir.join("bindings.toml");
        std::fs::write(
            &main_toml,
            r#"
source = ["./extra.toml"]

[variables]
mainMod = "SUPER"

[[unbind]]
mods = ["ALT"]
key = "F4"
"#,
        )
        .expect("write bindings.toml");

        let reg = KeybindRegistry::from_file(&main_toml).expect("parse bindings.toml");
        assert_eq!(
            reg.lookup(
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
                InputKey::F4
            ),
            None
        );
        assert_eq!(
            reg.lookup(
                KeyModifiers {
                    super_key: true,
                    ..Default::default()
                },
                InputKey::KeyR
            ),
            Some(&KeybindAction::KRunner)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hot_reload_watcher_detects_config_update_in_temp_dir() {
        let dir = make_temp_dir("watcher");
        let conf_path = dir.join("bindings.conf");
        std::fs::write(
            &conf_path,
            "$mainMod = SUPER\nbind = $mainMod, R, krunner\n",
        )
        .expect("write initial conf");

        let watcher = KeybindWatcher::watch(vec![conf_path.clone()]).expect("start watcher");
        assert!(watcher.poll_reload().is_none());

        // Allow inotify watch to settle, then modify the file.
        std::thread::sleep(Duration::from_millis(80));
        std::fs::write(
            &conf_path,
            "$mainMod = SUPER\nunbind = ALT, F4\nbind = $mainMod, B, exec, firefox\n",
        )
        .expect("update conf");

        let mut reloaded = None;
        for _ in 0..40 {
            if let Some(reg) = watcher.poll_reload() {
                reloaded = Some(reg);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let reg = reloaded.expect("watcher should emit reloaded KeybindRegistry");
        let super_only = KeyModifiers {
            super_key: true,
            ..Default::default()
        };
        assert_eq!(
            reg.lookup(super_only, InputKey::Char('b')),
            Some(&KeybindAction::Exec("firefox".to_string()))
        );
        assert_eq!(
            reg.lookup(
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
                InputKey::F4
            ),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
