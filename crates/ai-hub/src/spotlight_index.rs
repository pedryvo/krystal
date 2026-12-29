//! Incremental SQLite-backed Spotlight index for local files, folders, `.desktop`
//! applications, and Krystal settings deep-links with prefix/fuzzy ranking.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Default ignored directory names during incremental filesystem indexing.
const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".cache",
    "cache",
    "caches",
    "__pycache__",
    ".cargo",
    ".rustup",
];

/// Errors produced by [`SpotlightIndex`].
#[derive(Debug, Error)]
pub enum SpotlightIndexError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// Kind of indexed item in [`SpotlightIndex`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpotlightEntryKind {
    Settings,
    Application,
    Directory,
    File,
}

impl SpotlightEntryKind {
    /// Returns a compact storage key for SQLite.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Application => "application",
            Self::Directory => "directory",
            Self::File => "file",
        }
    }

    fn from_db(raw: &str) -> Self {
        match raw {
            "settings" => Self::Settings,
            "application" => Self::Application,
            "directory" => Self::Directory,
            _ => Self::File,
        }
    }

    /// Human-readable label shown in Spotlight Quick Look metadata.
    #[must_use]
    pub fn display_label(self) -> &'static str {
        match self {
            Self::Settings => "Settings",
            Self::Application => "Application",
            Self::Directory => "Folder",
            Self::File => "File",
        }
    }

    /// Small ranking bias so settings/apps rise gently above raw files on equal matches.
    fn priority_bonus(self) -> u32 {
        match self {
            Self::Settings => 18,
            Self::Application => 14,
            Self::Directory => 6,
            Self::File => 0,
        }
    }
}

/// Single indexed item stored in SQLite and searchable by [`SpotlightIndex`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpotlightEntry {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub path: Option<String>,
    pub exec: Option<String>,
    pub icon: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    pub kind: SpotlightEntryKind,
    pub size_bytes: Option<u64>,
    pub mtime_secs: i64,
}

/// Ranked match returned by [`SpotlightIndex::search`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpotlightMatch {
    pub entry: SpotlightEntry,
    pub score: u32,
}

/// Summary of an incremental directory scan.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub scanned: usize,
    pub added_or_updated: usize,
    pub unchanged: usize,
    pub pruned: usize,
    pub ignored: usize,
}

/// Precomputed lowercase fields for sub-millisecond prefix/fuzzy ranking.
struct SearchEntry {
    entry: SpotlightEntry,
    title_lower: String,
    subtitle_lower: String,
    keywords_lower: Vec<String>,
    exec_lower: String,
}

impl SearchEntry {
    fn new(entry: SpotlightEntry) -> Self {
        let title_lower = entry.title.to_ascii_lowercase();
        let subtitle_lower = entry.subtitle.to_ascii_lowercase();
        let keywords_lower = entry
            .keywords
            .iter()
            .map(|k| k.to_ascii_lowercase())
            .collect();
        let exec_lower = entry
            .exec
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Self {
            entry,
            title_lower,
            subtitle_lower,
            keywords_lower,
            exec_lower,
        }
    }
}

/// Incremental SQLite-backed Spotlight search index.
pub struct SpotlightIndex {
    conn: Connection,
    cache: Vec<SearchEntry>,
}

impl SpotlightIndex {
    /// Opens an in-memory SQLite Spotlight index.
    pub fn open_in_memory() -> Result<Self, SpotlightIndexError> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    /// Opens (or creates) an on-disk SQLite Spotlight index at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, SpotlightIndexError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self, SpotlightIndexError> {
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS spotlight_entries (
                 id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 title_lower TEXT NOT NULL,
                 subtitle TEXT NOT NULL,
                 path TEXT,
                 exec TEXT,
                 icon TEXT NOT NULL,
                 keywords TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 size_bytes INTEGER,
                 mtime_secs INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_spotlight_title_lower
                 ON spotlight_entries (title_lower);
             CREATE INDEX IF NOT EXISTS idx_spotlight_kind
                 ON spotlight_entries (kind);
             CREATE INDEX IF NOT EXISTS idx_spotlight_path
                 ON spotlight_entries (path);",
        )?;
        let mut index = Self {
            conn,
            cache: Vec::new(),
        };
        index.reload_cache()?;
        Ok(index)
    }

    /// Returns the number of cached entries available for search.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Returns `true` when no entries are indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    /// Queries the underlying SQLite table directly for the exact persisted row count.
    pub fn count_db(&self) -> Result<usize, SpotlightIndexError> {
        let count: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM spotlight_entries", [], |row| {
                    row.get(0)
                })?;
        Ok(count.max(0) as usize)
    }

    /// Reloads the in-memory search cache from SQLite.
    pub fn reload_cache(&mut self) -> Result<(), SpotlightIndexError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, subtitle, path, exec, icon, keywords, kind, size_bytes, mtime_secs
             FROM spotlight_entries",
        )?;
        let rows = stmt.query_map([], |row| {
            let keywords_raw: String = row.get(6)?;
            let keywords = if keywords_raw.is_empty() {
                Vec::new()
            } else {
                keywords_raw
                    .split('\n')
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect()
            };
            let size_i64: Option<i64> = row.get(8)?;
            let kind_raw: String = row.get(7)?;
            Ok(SpotlightEntry {
                id: row.get(0)?,
                title: row.get(1)?,
                subtitle: row.get(2)?,
                path: row.get(3)?,
                exec: row.get(4)?,
                icon: row.get(5)?,
                keywords,
                kind: SpotlightEntryKind::from_db(&kind_raw),
                size_bytes: size_i64.map(|v| v.max(0) as u64),
                mtime_secs: row.get(9)?,
            })
        })?;

        let mut cache = Vec::new();
        for row in rows {
            cache.push(SearchEntry::new(row?));
        }
        self.cache = cache;
        Ok(())
    }

    /// Bulk upserts `entries` into SQLite in a single transaction and refreshes the search cache.
    pub fn upsert_batch(
        &mut self,
        entries: &[SpotlightEntry],
    ) -> Result<usize, SpotlightIndexError> {
        if entries.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO spotlight_entries
                    (id, title, title_lower, subtitle, path, exec, icon, keywords, kind, size_bytes, mtime_secs)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                 ON CONFLICT(id) DO UPDATE SET
                    title = excluded.title,
                    title_lower = excluded.title_lower,
                    subtitle = excluded.subtitle,
                    path = excluded.path,
                    exec = excluded.exec,
                    icon = excluded.icon,
                    keywords = excluded.keywords,
                    kind = excluded.kind,
                    size_bytes = excluded.size_bytes,
                    mtime_secs = excluded.mtime_secs",
            )?;

            for entry in entries {
                let keywords_joined = entry.keywords.join("\n");
                stmt.execute(params![
                    entry.id,
                    entry.title,
                    entry.title.to_ascii_lowercase(),
                    entry.subtitle,
                    entry.path,
                    entry.exec,
                    entry.icon,
                    keywords_joined,
                    entry.kind.as_str(),
                    entry.size_bytes.map(|v| v as i64),
                    entry.mtime_secs,
                ])?;
            }
        }
        tx.commit()?;
        self.reload_cache()?;
        Ok(entries.len())
    }

    /// Indexes built-in Krystal settings deep-links (`krystal-control --section ...`,
    /// `krystal-displays`, `krystal-audio`).
    pub fn index_settings_deeplinks(&mut self) -> Result<usize, SpotlightIndexError> {
        let entries = default_settings_deeplinks();
        self.upsert_batch(&entries)
    }

    /// Scans standard system and user `.desktop` application directories:
    /// `/usr/share/applications` and `$XDG_DATA_HOME/applications` (fallback `~/.local/share/applications`).
    pub fn index_system_applications(&mut self) -> Result<usize, SpotlightIndexError> {
        let mut dirs = vec![PathBuf::from("/usr/share/applications")];
        if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg_data.trim();
            if !trimmed.is_empty() {
                dirs.push(PathBuf::from(trimmed).join("applications"));
            }
        } else if let Ok(home) = std::env::var("HOME") {
            let trimmed = home.trim();
            if !trimmed.is_empty() {
                dirs.push(PathBuf::from(trimmed).join(".local/share/applications"));
            }
        }
        let dir_refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        self.index_desktop_dirs(&dir_refs)
    }

    /// Scans the supplied `.desktop` directories and upserts valid application entries.
    pub fn index_desktop_dirs(&mut self, dirs: &[&Path]) -> Result<usize, SpotlightIndexError> {
        let mut entries = Vec::new();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            let Ok(read_dir) = fs::read_dir(dir) else {
                continue;
            };
            for item in read_dir.flatten() {
                let path = item.path();
                if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                    continue;
                }
                let Ok(bytes) = fs::read(&path) else {
                    continue;
                };
                let content = String::from_utf8_lossy(&bytes);
                if let Some(entry) = parse_desktop_file(&path, &content) {
                    entries.push(entry);
                }
            }
        }
        self.upsert_batch(&entries)
    }

    /// Incrementally scans `root` up to `max_depth`, ignoring `.git`, `target`, `node_modules`,
    /// caches, and hidden files/directories. Unchanged files (same `mtime_secs` and `size_bytes`)
    /// are skipped and deleted entries under `root` are pruned from SQLite.
    pub fn index_directory_incremental(
        &mut self,
        root: &Path,
        max_depth: usize,
    ) -> Result<IndexStats, SpotlightIndexError> {
        let mut stats = IndexStats::default();
        if !root.is_dir() {
            return Ok(stats);
        }

        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let root_prefix = canonical_root.to_string_lossy().to_string();
        let like_pattern = format!("{root_prefix}%");

        // Load existing (mtime, size) metadata for entries under this root.
        let mut existing: HashMap<String, (i64, Option<u64>)> = HashMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT id, path, mtime_secs, size_bytes
                 FROM spotlight_entries
                 WHERE kind IN ('file', 'directory') AND path LIKE ?1",
            )?;
            let rows = stmt.query_map([&like_pattern], |row| {
                let id: String = row.get(0)?;
                let _path: Option<String> = row.get(1)?;
                let mtime: i64 = row.get(2)?;
                let size_i64: Option<i64> = row.get(3)?;
                Ok((id, (mtime, size_i64.map(|v| v.max(0) as u64))))
            })?;
            for row in rows {
                let (id, meta) = row?;
                existing.insert(id, meta);
            }
        }

        let mut seen_ids = HashSet::new();
        let mut to_upsert = Vec::new();
        walk_dir_incremental(
            &canonical_root,
            0,
            max_depth,
            &existing,
            &mut seen_ids,
            &mut to_upsert,
            &mut stats,
        );

        let to_prune: Vec<String> = existing
            .keys()
            .filter(|id| !seen_ids.contains(*id))
            .cloned()
            .collect();
        stats.pruned = to_prune.len();

        if !to_upsert.is_empty() || !to_prune.is_empty() {
            let tx = self.conn.transaction()?;
            if !to_upsert.is_empty() {
                let mut stmt = tx.prepare(
                    "INSERT INTO spotlight_entries
                        (id, title, title_lower, subtitle, path, exec, icon, keywords, kind, size_bytes, mtime_secs)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                     ON CONFLICT(id) DO UPDATE SET
                        title = excluded.title,
                        title_lower = excluded.title_lower,
                        subtitle = excluded.subtitle,
                        path = excluded.path,
                        exec = excluded.exec,
                        icon = excluded.icon,
                        keywords = excluded.keywords,
                        kind = excluded.kind,
                        size_bytes = excluded.size_bytes,
                        mtime_secs = excluded.mtime_secs",
                )?;
                for entry in &to_upsert {
                    let keywords_joined = entry.keywords.join("\n");
                    stmt.execute(params![
                        entry.id,
                        entry.title,
                        entry.title.to_ascii_lowercase(),
                        entry.subtitle,
                        entry.path,
                        entry.exec,
                        entry.icon,
                        keywords_joined,
                        entry.kind.as_str(),
                        entry.size_bytes.map(|v| v as i64),
                        entry.mtime_secs,
                    ])?;
                }
            }
            if !to_prune.is_empty() {
                let mut del = tx.prepare("DELETE FROM spotlight_entries WHERE id = ?1")?;
                for id in &to_prune {
                    del.execute([id])?;
                }
            }
            tx.commit()?;
            self.reload_cache()?;
        }

        Ok(stats)
    }

    /// Searches indexed entries using prefix, substring, keyword, and fuzzy subsequence ranking.
    #[must_use]
    pub fn search(&self, query: &str, limit: usize) -> Vec<SpotlightMatch> {
        let trimmed = query.trim();
        if trimmed.is_empty() || limit == 0 {
            return Vec::new();
        }
        let q_lower = trimmed.to_ascii_lowercase();

        let mut matches: Vec<SpotlightMatch> = self
            .cache
            .iter()
            .filter_map(|item| {
                let base = score_entry(item, &q_lower)?;
                Some(SpotlightMatch {
                    entry: item.entry.clone(),
                    score: base + item.entry.kind.priority_bonus(),
                })
            })
            .collect();

        matches.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| a.entry.title.len().cmp(&b.entry.title.len()))
                .then_with(|| a.entry.title.cmp(&b.entry.title))
        });
        matches.truncate(limit);
        matches
    }
}

/// Returns `true` for hidden files/dirs or ignored build/cache directories.
#[must_use]
pub fn should_ignore_name(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    IGNORED_DIRS.contains(&lower.as_str())
}

fn walk_dir_incremental(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    existing: &HashMap<String, (i64, Option<u64>)>,
    seen_ids: &mut HashSet<String>,
    to_upsert: &mut Vec<SpotlightEntry>,
    stats: &mut IndexStats,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for item in read_dir.flatten() {
        let path = item.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if should_ignore_name(name) {
            stats.ignored += 1;
            continue;
        }
        let Ok(meta) = item.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { None } else { Some(meta.len()) };
        let mtime_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let path_str = path.to_string_lossy().to_string();
        let kind = if is_dir {
            SpotlightEntryKind::Directory
        } else {
            SpotlightEntryKind::File
        };
        let id = format!("{}:{path_str}", kind.as_str());
        seen_ids.insert(id.clone());
        stats.scanned += 1;

        if existing.get(&id) == Some(&(mtime_secs, size_bytes)) {
            stats.unchanged += 1;
        } else {
            stats.added_or_updated += 1;
            let parent_label = path
                .parent()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            to_upsert.push(SpotlightEntry {
                id,
                title: name.to_string(),
                subtitle: parent_label,
                path: Some(path_str),
                exec: None,
                icon: if is_dir {
                    "folder".to_string()
                } else {
                    "text-x-generic".to_string()
                },
                keywords: Vec::new(),
                kind,
                size_bytes,
                mtime_secs,
            });
        }

        if is_dir && depth < max_depth {
            walk_dir_incremental(
                &path,
                depth + 1,
                max_depth,
                existing,
                seen_ids,
                to_upsert,
                stats,
            );
        }
    }
}

/// Parses a freedesktop `.desktop` file's `[Desktop Entry]` section into a [`SpotlightEntry`].
#[must_use]
pub fn parse_desktop_file(path: &Path, content: &str) -> Option<SpotlightEntry> {
    let mut in_desktop_entry = false;
    let mut entry_type: Option<String> = None;
    let mut name: Option<String> = None;
    let mut generic_name: Option<String> = None;
    let mut comment: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut keywords = Vec::new();
    let mut hidden = false;
    let mut no_display = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "Type" => entry_type = Some(value.to_string()),
            "Name" => name = Some(value.to_string()),
            "GenericName" => generic_name = Some(value.to_string()),
            "Comment" => comment = Some(value.to_string()),
            "Exec" => exec_raw = Some(value.to_string()),
            "Icon" => icon = Some(value.to_string()),
            "Keywords" => {
                keywords.extend(
                    value
                        .split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                );
            }
            "Hidden" => hidden = value.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if hidden || no_display {
        return None;
    }
    if entry_type.as_deref().unwrap_or("Application") != "Application" {
        return None;
    }

    let title = name?;
    let exec = clean_desktop_exec(exec_raw.as_deref()?);
    if exec.is_empty() {
        return None;
    }

    if let Some(gn) = generic_name.as_ref()
        && !gn.is_empty()
    {
        keywords.push(gn.clone());
    }

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&title)
        .to_string();
    let subtitle = comment
        .or(generic_name)
        .unwrap_or_else(|| format!("Application ({exec})"));

    let mtime_secs = fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    Some(SpotlightEntry {
        id: format!("app:{stem}"),
        title,
        subtitle,
        path: Some(path.to_string_lossy().to_string()),
        exec: Some(exec),
        icon: icon.unwrap_or_else(|| "application-x-executable".to_string()),
        keywords,
        kind: SpotlightEntryKind::Application,
        size_bytes: None,
        mtime_secs,
    })
}

fn clean_desktop_exec(raw: &str) -> String {
    raw.split_whitespace()
        .filter(|tok| {
            !matches!(
                *tok,
                "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v"
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Built-in Krystal Control Center & utility settings deep-links.
#[must_use]
pub fn default_settings_deeplinks() -> Vec<SpotlightEntry> {
    let items: &[(&str, &str, &str, &str, &[&str])] = &[
        (
            "appearance",
            "Appearance Settings",
            "krystal-control --section appearance",
            "preferences-desktop-theme",
            &["theme", "tema", "vitral", "glass", "colors", "aparencia"],
        ),
        (
            "desktops",
            "Virtual Desktops",
            "krystal-control --section desktops",
            "preferences-desktop-virtual",
            &["workspaces", "desktops", "areas de trabalho", "virtual"],
        ),
        (
            "displays",
            "Display Settings",
            "krystal-control --section displays",
            "preferences-desktop-display",
            &["monitor", "screen", "tela", "hidpi", "scale", "resolucao"],
        ),
        (
            "sound",
            "Sound Settings",
            "krystal-control --section sound",
            "preferences-desktop-sound",
            &["audio", "som", "volume", "pipewire", "speakers", "mic"],
        ),
        (
            "voice",
            "Voice & Dictation",
            "krystal-control --section voice",
            "audio-input-microphone",
            &["voice", "voz", "dictation", "ditado", "superwhisper", "mic"],
        ),
        (
            "plugins",
            "Plugins Settings",
            "krystal-control --section plugins",
            "preferences-plugin",
            &["plugins", "extensions", "extensoes", "krunner"],
        ),
        (
            "input",
            "Input & Keyboard",
            "krystal-control --section input",
            "preferences-desktop-keyboard",
            &["keyboard", "teclado", "mouse", "touchpad", "shortcuts"],
        ),
        (
            "session",
            "Session & Startup",
            "krystal-control --section session",
            "preferences-system-session",
            &["session", "sessao", "startup", "autostart", "logout"],
        ),
    ];

    let mut entries: Vec<SpotlightEntry> = items
        .iter()
        .map(|(section, title, cmd, icon, kws)| SpotlightEntry {
            id: format!("settings:control-{section}"),
            title: (*title).to_string(),
            subtitle: format!("Open {cmd}"),
            path: None,
            exec: Some((*cmd).to_string()),
            icon: (*icon).to_string(),
            keywords: kws.iter().map(|s| (*s).to_string()).collect(),
            kind: SpotlightEntryKind::Settings,
            size_bytes: None,
            mtime_secs: 0,
        })
        .collect();

    entries.push(SpotlightEntry {
        id: "settings:krystal-displays".to_string(),
        title: "Krystal Displays".to_string(),
        subtitle: "Launch krystal-displays".to_string(),
        path: None,
        exec: Some("krystal-displays".to_string()),
        icon: "preferences-desktop-display".to_string(),
        keywords: vec![
            "displays".to_string(),
            "monitor".to_string(),
            "tela".to_string(),
            "refresh".to_string(),
            "hdr".to_string(),
        ],
        kind: SpotlightEntryKind::Settings,
        size_bytes: None,
        mtime_secs: 0,
    });
    entries.push(SpotlightEntry {
        id: "settings:krystal-audio".to_string(),
        title: "Krystal Audio".to_string(),
        subtitle: "Launch krystal-audio".to_string(),
        path: None,
        exec: Some("krystal-audio".to_string()),
        icon: "audio-card".to_string(),
        keywords: vec![
            "audio".to_string(),
            "som".to_string(),
            "mixer".to_string(),
            "volume".to_string(),
            "pipewire".to_string(),
        ],
        kind: SpotlightEntryKind::Settings,
        size_bytes: None,
        mtime_secs: 0,
    });

    entries
}

/// Computes a deterministic prefix / substring / fuzzy score for `q_lower`.
fn score_entry(item: &SearchEntry, q_lower: &str) -> Option<u32> {
    if item.title_lower == q_lower || item.exec_lower == q_lower {
        return Some(200);
    }
    if item.title_lower.starts_with(q_lower) {
        return Some(160);
    }
    if !item.exec_lower.is_empty() && item.exec_lower.starts_with(q_lower) {
        return Some(145);
    }
    if item.keywords_lower.iter().any(|k| k == q_lower) {
        return Some(135);
    }
    if item.keywords_lower.iter().any(|k| k.starts_with(q_lower)) {
        return Some(120);
    }
    if let Some(pos) = item.title_lower.find(q_lower) {
        let bonus = if pos == 0 {
            30
        } else {
            let prev = item.title_lower.as_bytes()[pos - 1];
            if matches!(prev, b' ' | b'-' | b'_' | b'.' | b'/') {
                20
            } else {
                0
            }
        };
        return Some(90 + bonus);
    }
    if item.keywords_lower.iter().any(|k| k.contains(q_lower)) {
        return Some(80);
    }
    if !item.exec_lower.is_empty() && item.exec_lower.contains(q_lower) {
        return Some(75);
    }
    if item.subtitle_lower.contains(q_lower) {
        return Some(55);
    }
    fuzzy_subsequence_score(&item.title_lower, q_lower)
}

/// Returns a bounded fuzzy subsequence score if all chars of `needle` appear in order in `haystack`.
fn fuzzy_subsequence_score(haystack: &str, needle: &str) -> Option<u32> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let mut score: u32 = 15;
    let mut h_bytes = haystack.bytes().enumerate();
    let mut prev_match: Option<usize> = None;

    for n in needle.bytes() {
        let mut found = None;
        for (idx, h) in h_bytes.by_ref() {
            if h == n {
                found = Some(idx);
                break;
            }
        }
        let idx = found?;
        if let Some(prev) = prev_match
            && idx == prev + 1
        {
            score = score.saturating_add(6);
        } else if idx == 0 {
            score = score.saturating_add(5);
        }
        prev_match = Some(idx);
    }

    Some(score.min(50))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn settings_deeplinks_are_indexed_and_ranked() {
        let mut index = SpotlightIndex::open_in_memory().expect("in-memory sqlite");
        let count = index.index_settings_deeplinks().expect("settings");
        assert_eq!(count, 10);
        assert_eq!(index.count_db().expect("db count"), 10);

        let appearance = index.search("appearance", 5);
        assert_eq!(
            appearance[0].entry.exec.as_deref(),
            Some("krystal-control --section appearance")
        );

        let displays = index.search("krystal-displays", 5);
        assert_eq!(displays[0].entry.exec.as_deref(), Some("krystal-displays"));

        let audio = index.search("krystal-audio", 5);
        assert_eq!(audio[0].entry.exec.as_deref(), Some("krystal-audio"));

        for section in [
            "appearance",
            "desktops",
            "displays",
            "sound",
            "voice",
            "plugins",
            "input",
            "session",
        ] {
            let cmd = format!("krystal-control --section {section}");
            let hits = index.search(&cmd, 5);
            assert!(
                hits.iter()
                    .any(|h| h.entry.exec.as_deref() == Some(cmd.as_str())),
                "missing deep-link for {cmd}"
            );
        }
    }

    #[test]
    fn desktop_file_parser_handles_valid_and_hidden_entries() {
        let valid = r#"
[Desktop Entry]
Type=Application
Name=Krystal Files
GenericName=File Manager
Comment=Browse local folders quickly
Exec=krystal-files %U
Icon=system-file-manager
Keywords=files;folders;explorer;
"#;
        let entry = parse_desktop_file(
            Path::new("/usr/share/applications/krystal-files.desktop"),
            valid,
        )
        .expect("valid desktop entry");
        assert_eq!(entry.title, "Krystal Files");
        assert_eq!(entry.exec.as_deref(), Some("krystal-files"));
        assert_eq!(entry.icon, "system-file-manager");
        assert!(entry.keywords.iter().any(|k| k == "explorer"));

        let hidden =
            "[Desktop Entry]\nType=Application\nName=Secret\nExec=secret\nNoDisplay=true\n";
        assert!(parse_desktop_file(Path::new("/tmp/secret.desktop"), hidden).is_none());
    }

    #[test]
    fn incremental_directory_index_ignores_caches_and_prunes_deleted() {
        let temp =
            std::env::temp_dir().join(format!("krystal-spotlight-idx-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp);
        fs::create_dir_all(temp.join("docs")).unwrap();
        fs::create_dir_all(temp.join(".git")).unwrap();
        fs::create_dir_all(temp.join("target")).unwrap();
        fs::create_dir_all(temp.join("node_modules")).unwrap();
        fs::create_dir_all(temp.join(".cache")).unwrap();

        fs::write(temp.join("docs/report.md"), "hello spotlight").unwrap();
        fs::write(temp.join(".hidden"), "secret").unwrap();
        fs::write(temp.join(".git/config"), "git").unwrap();
        fs::write(temp.join("target/bin"), "bin").unwrap();
        fs::write(temp.join("node_modules/pkg.js"), "js").unwrap();
        fs::write(temp.join(".cache/data"), "cache").unwrap();

        let mut index = SpotlightIndex::open_in_memory().unwrap();
        let first = index.index_directory_incremental(&temp, 4).unwrap();
        assert_eq!(first.added_or_updated, 2); // docs + docs/report.md
        assert!(first.ignored >= 5);

        let hits = index.search("rpt", 5); // fuzzy subsequence for "report.md"
        assert!(hits.iter().any(|h| h.entry.title == "report.md"));

        // Second pass with no changes -> unchanged.
        let second = index.index_directory_incremental(&temp, 4).unwrap();
        assert_eq!(second.added_or_updated, 0);
        assert_eq!(second.unchanged, 2);

        // Delete file -> pruned.
        fs::remove_file(temp.join("docs/report.md")).unwrap();
        let third = index.index_directory_incremental(&temp, 4).unwrap();
        assert_eq!(third.pruned, 1);
        assert!(index.search("report.md", 5).is_empty());

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn benchmark_index_and_search_2000_entries_under_20ms() {
        let mut index = SpotlightIndex::open_in_memory().expect("in-memory sqlite");
        let entries: Vec<SpotlightEntry> = (0..2200)
            .map(|i| SpotlightEntry {
                id: format!("file:/workspace/project_{}/file_{i}.rs", i % 20),
                title: if i == 1337 {
                    "spotlight_target_config.toml".to_string()
                } else {
                    format!("module_{}_item_{i}.rs", i % 17)
                },
                subtitle: format!("/workspace/project_{}", i % 20),
                path: Some(format!("/workspace/project_{}/file_{i}.rs", i % 20)),
                exec: None,
                icon: "text-x-generic".to_string(),
                keywords: vec![format!("tag_{}", i % 11)],
                kind: SpotlightEntryKind::File,
                size_bytes: Some(1024 + i as u64),
                mtime_secs: 1_700_000_000 + i as i64,
            })
            .collect();

        let index_start = Instant::now();
        let inserted = index.upsert_batch(&entries).expect("bulk upsert 2200");
        let index_elapsed = index_start.elapsed();
        assert_eq!(inserted, 2200);
        assert_eq!(index.len(), 2200);

        let search_start = Instant::now();
        let results = index.search("spotlight_target", 10);
        let search_elapsed = search_start.elapsed();
        assert_eq!(results[0].entry.title, "spotlight_target_config.toml");

        let fuzzy_start = Instant::now();
        let fuzzy_results = index.search("spltgt", 10);
        let fuzzy_elapsed = fuzzy_start.elapsed();
        assert!(!fuzzy_results.is_empty());

        eprintln!(
            "spotlight_index bench (2200 entries): index={:.2}ms search={:.2}ms fuzzy={:.2}ms",
            index_elapsed.as_secs_f64() * 1000.0,
            search_elapsed.as_secs_f64() * 1000.0,
            fuzzy_elapsed.as_secs_f64() * 1000.0,
        );
        assert!(
            search_elapsed.as_millis() < 20,
            "search took {}ms (limit < 20ms)",
            search_elapsed.as_millis()
        );
        assert!(
            fuzzy_elapsed.as_millis() < 20,
            "fuzzy search took {}ms (limit < 20ms)",
            fuzzy_elapsed.as_millis()
        );
    }
}
