//! Wayland clipboard watcher daemon (`ClipboardWatcherDaemon`) for `ai-hub`.
//!
//! Watches or polls Wayland clipboard / `wlr-data-control` (`wl-paste --watch`
//! adapter + [`ClipboardSource`]), deduplicates consecutive identical entries,
//! enforces max entry size and ring-buffer capacity, skips sensitive MIME
//! offers such as `x-kde-passwordManagerHint`, persists history to the
//! `clipboard-history` JSON ring buffer, and integrates with
//! [`SelectionActionMenu`] to trigger global AI selection actions on demand.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command as AsyncCommand;
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::providers::{LlmRequest, ProviderError, ProviderKind, ProviderRouter};
use crate::selection::{
    ClipboardPayload, ClipboardSource, FormattedResponse, PromptRequest, SavedNote, SelectionAction,
    SelectionActionMenu, SelectionError, WaylandClipboardSource, format_response,
};

/// Canonical KDE / Wayland password manager hint MIME type to exclude from history.
pub const PASSWORD_MANAGER_HINT_MIME: &str = "x-kde-passwordManagerHint";

/// Default maximum number of entries kept in the `clipboard-history` ring buffer.
pub const DEFAULT_MAX_HISTORY_ENTRIES: usize = 20;

/// Default maximum byte length of a single clipboard history entry (64 KiB).
pub const DEFAULT_MAX_ENTRY_BYTES: usize = 64 * 1024;

/// Default polling interval when running in polling mode.
pub const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(500);

/// Resolves the canonical `clipboard-history` ring-buffer JSON path.
///
/// Honors `CLIPBOARD_HISTORY_DIR` (matching `plugins/clipboard-history/run.py`),
/// falling back to `/tmp/kde35-clipboard-history/history.json`.
#[must_use]
pub fn default_clipboard_history_path() -> PathBuf {
    let dir = std::env::var_os("CLIPBOARD_HISTORY_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp/kde35-clipboard-history"));
    dir.join("history.json")
}

/// Returns `true` if `mime` indicates a sensitive / password-manager clipboard entry.
#[must_use]
pub fn is_sensitive_mime(mime: &str) -> bool {
    let trimmed = mime.trim();
    trimmed.eq_ignore_ascii_case(PASSWORD_MANAGER_HINT_MIME)
}

/// Returns `true` if any offered MIME type in `mimes` is sensitive.
pub fn has_sensitive_mime<'a>(mimes: impl IntoIterator<Item = &'a str>) -> bool {
    mimes.into_iter().any(is_sensitive_mime)
}

/// Errors produced by [`ClipboardWatcherDaemon`] and its Wayland adapter.
#[derive(Debug, Error)]
pub enum ClipboardDaemonError {
    #[error("selection error: {0}")]
    Selection(#[from] SelectionError),

    #[error("provider error: {0}")]
    Provider(#[from] ProviderError),

    #[error("clipboard history I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("clipboard history JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Configuration for [`ClipboardWatcherDaemon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardWatcherConfig {
    pub history_path: PathBuf,
    pub max_entries: usize,
    pub max_entry_bytes: usize,
    pub poll_interval: Duration,
    pub watch_primary: bool,
    pub sensitive_mimes: Vec<String>,
}

impl Default for ClipboardWatcherConfig {
    fn default() -> Self {
        Self {
            history_path: default_clipboard_history_path(),
            max_entries: DEFAULT_MAX_HISTORY_ENTRIES,
            max_entry_bytes: DEFAULT_MAX_ENTRY_BYTES,
            poll_interval: DEFAULT_POLL_INTERVAL,
            watch_primary: false,
            sensitive_mimes: vec![PASSWORD_MANAGER_HINT_MIME.to_string()],
        }
    }
}

/// A captured clipboard payload paired with all MIME types offered by the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardObservation {
    pub payload: ClipboardPayload,
    pub offered_mimes: Vec<String>,
}

impl ClipboardObservation {
    /// Wraps a [`ClipboardPayload`] with no extra offered MIME types.
    #[must_use]
    pub fn from_payload(payload: ClipboardPayload) -> Self {
        Self {
            payload,
            offered_mimes: Vec::new(),
        }
    }

    /// Attaches the full list of MIME types offered for this clipboard selection.
    #[must_use]
    pub fn with_offered_mimes(mut self, mimes: Vec<String>) -> Self {
        self.offered_mimes = mimes;
        self
    }

    /// Returns `true` if either the payload MIME or any offered MIME is sensitive.
    #[must_use]
    pub fn is_sensitive(&self, sensitive_mimes: &[String]) -> bool {
        let matches = |candidate: &str| {
            let trimmed = candidate.trim();
            is_sensitive_mime(trimmed)
                || sensitive_mimes
                    .iter()
                    .any(|s| trimmed.eq_ignore_ascii_case(s.trim()))
        };

        matches(&self.payload.mime_type) || self.offered_mimes.iter().any(|m| matches(m))
    }
}

/// Outcome of processing a single clipboard observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    /// Entry was recorded as the most recent item in the ring buffer and persisted.
    Recorded { text: String, total_entries: usize },
    /// Entry matched the most recent item and was deduplicated.
    DuplicateSkipped,
    /// Entry was skipped because it carried a sensitive MIME hint (e.g. `x-kde-passwordManagerHint`).
    SensitiveSkipped { mime_hint: String },
    /// Entry was skipped because its UTF-8 byte length exceeded `max_entry_bytes`.
    OversizedSkipped { bytes: usize, max_bytes: usize },
}

/// Result of triggering an on-demand selection action via [`SelectionActionMenu`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionTriggerResult {
    /// Prompt prepared for an LLM action (`Explain`, `Translate`, `Summarize`, `Refactor`).
    PromptReady(PromptRequest),
    /// Quick-note saved directly to disk (`SaveNote`).
    SavedNote(SavedNote),
}

/// Result of executing a selection action end-to-end against an LLM provider or local note store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionExecutionResult {
    /// Formatted AI response returned by the configured [`ProviderRouter`].
    AiResponse(FormattedResponse),
    /// Quick-note saved directly to disk (`SaveNote`).
    SavedNote(SavedNote),
}

/// Wayland `wlr-data-control` / `wl-paste` adapter combining [`WaylandClipboardSource`]
/// with MIME-type inspection and `wl-paste --watch` event streaming.
#[derive(Debug, Clone)]
pub struct WaylandWatchAdapter {
    program: String,
    source: WaylandClipboardSource,
}

impl Default for WaylandWatchAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl WaylandWatchAdapter {
    /// Creates a new adapter using `wl-paste`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            program: "wl-paste".to_string(),
            source: WaylandClipboardSource::new(),
        }
    }

    /// Overrides the `wl-paste` executable name (useful for wrapper scripts in tests).
    #[must_use]
    pub fn with_program(mut self, program: impl Into<String>) -> Self {
        let prog = program.into();
        self.source = WaylandClipboardSource::new().with_program(prog.clone());
        self.program = prog;
        self
    }

    /// Queries `wl-paste --list-types` for the current clipboard (or primary) MIME offers.
    pub fn list_offered_mimes(&self, primary: bool) -> Result<Vec<String>, SelectionError> {
        let mut cmd = Command::new(&self.program);
        if primary {
            cmd.arg("--primary");
        }
        cmd.arg("--list-types");

        let output = cmd.output().map_err(|err| SelectionError::CommandFailed {
            program: self.program.clone(),
            details: err.to_string(),
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(SelectionError::CommandFailed {
                program: self.program.clone(),
                details: if stderr.is_empty() {
                    format!("exited with status {}", output.status)
                } else {
                    stderr
                },
            });
        }

        let mimes = String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        Ok(mimes)
    }

    /// Reads the clipboard buffer together with its offered MIME types.
    pub fn observe_clipboard(&self) -> Result<ClipboardObservation, SelectionError> {
        let offered_mimes = self.list_offered_mimes(false).unwrap_or_default();
        if has_sensitive_mime(offered_mimes.iter().map(String::as_str)) {
            let hint = offered_mimes
                .iter()
                .find(|m| is_sensitive_mime(m))
                .cloned()
                .unwrap_or_else(|| PASSWORD_MANAGER_HINT_MIME.to_string());
            let placeholder = ClipboardPayload {
                text: String::new(),
                origin: crate::selection::SelectionOrigin::Clipboard,
                mime_type: hint,
            };
            return Ok(ClipboardObservation::from_payload(placeholder)
                .with_offered_mimes(offered_mimes));
        }

        let payload = self.source.read_clipboard()?;
        Ok(ClipboardObservation::from_payload(payload).with_offered_mimes(offered_mimes))
    }
}

impl ClipboardSource for WaylandWatchAdapter {
    fn read_primary(&self) -> Result<ClipboardPayload, SelectionError> {
        self.source.read_primary()
    }

    fn read_clipboard(&self) -> Result<ClipboardPayload, SelectionError> {
        self.source.read_clipboard()
    }
}

/// Stateful Wayland clipboard watcher daemon with ring-buffer persistence and
/// on-demand [`SelectionActionMenu`] integration.
#[derive(Debug, Clone)]
pub struct ClipboardWatcherDaemon {
    config: ClipboardWatcherConfig,
    entries: Vec<String>,
    selection_menu: SelectionActionMenu,
}

impl ClipboardWatcherDaemon {
    /// Creates a new daemon, loading any existing ring-buffer entries from `config.history_path`.
    pub fn new(config: ClipboardWatcherConfig) -> Result<Self, ClipboardDaemonError> {
        let entries = load_ring_buffer(&config.history_path, config.max_entries)?;
        Ok(Self {
            config,
            entries,
            selection_menu: SelectionActionMenu::default(),
        })
    }

    /// Replaces the [`SelectionActionMenu`] instance (e.g. with a custom quick-notes path).
    #[must_use]
    pub fn with_selection_menu(mut self, menu: SelectionActionMenu) -> Self {
        self.selection_menu = menu;
        self
    }

    /// Returns the daemon's active configuration.
    #[must_use]
    pub fn config(&self) -> &ClipboardWatcherConfig {
        &self.config
    }

    /// Returns the current in-memory ring buffer (newest entry at index `0`).
    #[must_use]
    pub fn entries(&self) -> &[String] {
        &self.entries
    }

    /// Returns a shared reference to the integrated [`SelectionActionMenu`].
    #[must_use]
    pub fn selection_menu(&self) -> &SelectionActionMenu {
        &self.selection_menu
    }

    /// Returns a mutable reference to the integrated [`SelectionActionMenu`].
    #[must_use]
    pub fn selection_menu_mut(&mut self) -> &mut SelectionActionMenu {
        &mut self.selection_menu
    }

    /// Processes a [`ClipboardObservation`], applying sensitive-MIME filtering,
    /// max-size enforcement, consecutive deduplication, and ring-buffer persistence.
    pub fn ingest_observation(
        &mut self,
        observation: ClipboardObservation,
    ) -> Result<CaptureOutcome, ClipboardDaemonError> {
        if observation.is_sensitive(&self.config.sensitive_mimes) {
            let mime_hint = observation
                .offered_mimes
                .iter()
                .find(|m| is_sensitive_mime(m))
                .cloned()
                .unwrap_or_else(|| observation.payload.mime_type.clone());
            debug!(mime = %mime_hint, "skipping sensitive clipboard entry");
            return Ok(CaptureOutcome::SensitiveSkipped { mime_hint });
        }

        let bytes = observation.payload.text.len();
        if bytes > self.config.max_entry_bytes {
            debug!(
                bytes,
                max_bytes = self.config.max_entry_bytes,
                "skipping oversized clipboard entry"
            );
            return Ok(CaptureOutcome::OversizedSkipped {
                bytes,
                max_bytes: self.config.max_entry_bytes,
            });
        }

        let text = observation.payload.text;
        if self.entries.first().map(String::as_str) == Some(text.as_str()) {
            return Ok(CaptureOutcome::DuplicateSkipped);
        }

        if self.config.max_entries == 0 {
            self.entries.clear();
            persist_ring_buffer(&self.config.history_path, &self.entries)?;
            return Ok(CaptureOutcome::Recorded {
                text,
                total_entries: 0,
            });
        }

        self.entries.retain(|existing| existing != &text);
        self.entries.insert(0, text.clone());
        self.entries.truncate(self.config.max_entries);

        persist_ring_buffer(&self.config.history_path, &self.entries)?;

        Ok(CaptureOutcome::Recorded {
            text,
            total_entries: self.entries.len(),
        })
    }

    /// Polls `source` once (clipboard, and optionally primary if configured) and ingests any update.
    pub fn poll_once<S: ClipboardSource>(
        &mut self,
        source: &S,
    ) -> Result<CaptureOutcome, ClipboardDaemonError> {
        let payload = match source.read_clipboard() {
            Ok(payload) => payload,
            Err(SelectionError::EmptySelection) if self.config.watch_primary => {
                source.read_primary()?
            }
            Err(err) => return Err(err.into()),
        };

        self.ingest_observation(ClipboardObservation::from_payload(payload))
    }

    /// Polls [`WaylandWatchAdapter`] once, checking `wl-paste --list-types` for
    /// `x-kde-passwordManagerHint` before reading clipboard text.
    pub fn poll_wayland_once(
        &mut self,
        adapter: &WaylandWatchAdapter,
    ) -> Result<CaptureOutcome, ClipboardDaemonError> {
        let observation = adapter.observe_clipboard()?;
        self.ingest_observation(observation)
    }

    /// Runs an async polling loop over any [`ClipboardSource`] until `shutdown` becomes `true`.
    pub async fn run_polling_loop<S: ClipboardSource + Send + Sync>(
        &mut self,
        source: &S,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClipboardDaemonError> {
        let mut interval = tokio::time::interval(self.config.poll_interval);
        loop {
            tokio::select! {
                _ = interval.tick() => {
                    match self.poll_once(source) {
                        Ok(_) | Err(ClipboardDaemonError::Selection(SelectionError::EmptySelection)) => {}
                        Err(err) => {
                            warn!(error = %err, "clipboard poll failed");
                        }
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    /// Runs `wl-paste --watch` via `wlr-data-control` and ingests clipboard updates
    /// until `shutdown` becomes `true`.
    pub async fn run_wl_paste_watch(
        &mut self,
        adapter: &WaylandWatchAdapter,
        mut shutdown: watch::Receiver<bool>,
    ) -> Result<(), ClipboardDaemonError> {
        let mut child = AsyncCommand::new(&adapter.program)
            .args(["--watch", "printf", "changed\\n"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()?;

        let stdout = child.stdout.take().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "failed to capture wl-paste --watch stdout",
            )
        })?;
        let mut lines = BufReader::new(stdout).lines();

        loop {
            tokio::select! {
                line = lines.next_line() => {
                    match line {
                        Ok(Some(_)) => {
                            if let Err(err) = self.poll_wayland_once(adapter) {
                                warn!(error = %err, "wl-paste --watch ingestion failed");
                            }
                        }
                        Ok(None) => break,
                        Err(err) => {
                            let _ = child.kill().await;
                            return Err(err.into());
                        }
                    }
                }
                changed = shutdown.changed() => {
                    if changed.is_err() || *shutdown.borrow() {
                        let _ = child.kill().await;
                        break;
                    }
                }
            }
        }

        let _ = child.wait().await;
        Ok(())
    }

    /// Captures the active selection via [`SelectionActionMenu`] and triggers `action` on demand.
    pub fn trigger_selection_action<S: ClipboardSource>(
        &mut self,
        source: &S,
        action: SelectionAction,
    ) -> Result<SelectionTriggerResult, SelectionError> {
        self.selection_menu.capture_from(source)?;
        if action == SelectionAction::SaveNote {
            let note = self.selection_menu.execute_save_note()?;
            Ok(SelectionTriggerResult::SavedNote(note))
        } else {
            let prompt = self.selection_menu.prepare_prompt(action)?;
            Ok(SelectionTriggerResult::PromptReady(prompt))
        }
    }

    /// Captures the active selection and executes `action` using `router` (or saves a quick-note).
    pub async fn execute_selection_action<S: ClipboardSource>(
        &mut self,
        source: &S,
        action: SelectionAction,
        router: &ProviderRouter,
        provider: Option<ProviderKind>,
    ) -> Result<SelectionExecutionResult, ClipboardDaemonError> {
        match self.trigger_selection_action(source, action)? {
            SelectionTriggerResult::SavedNote(note) => {
                Ok(SelectionExecutionResult::SavedNote(note))
            }
            SelectionTriggerResult::PromptReady(prompt) => {
                let origin = self
                    .selection_menu
                    .payload()
                    .map(|p| p.origin)
                    .unwrap_or(crate::selection::SelectionOrigin::Clipboard);
                let req = LlmRequest::new(prompt.user_prompt).with_system(prompt.system_prompt);
                let resp = router.route(provider, &req).await?;
                Ok(SelectionExecutionResult::AiResponse(format_response(
                    action,
                    &resp.content,
                    origin,
                )))
            }
        }
    }
}

fn load_ring_buffer(path: &Path, max_entries: usize) -> Result<Vec<String>, ClipboardDaemonError> {
    if max_entries == 0 || !path.exists() {
        return Ok(Vec::new());
    }

    let raw = fs::read_to_string(path)?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }

    let mut entries: Vec<String> = serde_json::from_str(&raw)?;
    entries.truncate(max_entries);
    Ok(entries)
}

fn persist_ring_buffer(path: &Path, entries: &[String]) -> Result<(), ClipboardDaemonError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(entries)?;
    let tmp_path = path.with_extension("json.tmp");
    fs::write(&tmp_path, json)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    use crate::providers::MockProvider;
    use crate::selection::{MockClipboardSource, SelectionOrigin};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "kde35-rs-{prefix}-{}-{nanos}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_config(dir: &Path) -> ClipboardWatcherConfig {
        ClipboardWatcherConfig {
            history_path: dir.join("history.json"),
            ..ClipboardWatcherConfig::default()
        }
    }

    #[test]
    fn deduplicates_consecutive_identical_entries() {
        let dir = TempDirGuard::new("clip-dedup");
        let mut daemon = ClipboardWatcherDaemon::new(test_config(dir.path())).expect("daemon");

        let source = MockClipboardSource::new().with_clipboard("alpha", "text/plain");
        assert!(matches!(
            daemon.poll_once(&source).expect("first poll"),
            CaptureOutcome::Recorded {
                total_entries: 1,
                ..
            }
        ));
        assert_eq!(
            daemon.poll_once(&source).expect("second poll"),
            CaptureOutcome::DuplicateSkipped
        );
        assert_eq!(daemon.entries(), &["alpha".to_string()]);

        let source_b = MockClipboardSource::new().with_clipboard("beta", "text/plain");
        assert!(matches!(
            daemon.poll_once(&source_b).expect("third poll"),
            CaptureOutcome::Recorded {
                total_entries: 2,
                ..
            }
        ));
        assert_eq!(
            daemon.entries(),
            &["beta".to_string(), "alpha".to_string()]
        );

        // Re-copying an older entry moves it to front without duplicating.
        assert!(matches!(
            daemon.poll_once(&source).expect("re-copy alpha"),
            CaptureOutcome::Recorded {
                total_entries: 2,
                ..
            }
        ));
        assert_eq!(
            daemon.entries(),
            &["alpha".to_string(), "beta".to_string()]
        );
    }

    #[test]
    fn skips_password_manager_hint_entries() {
        let dir = TempDirGuard::new("clip-secret");
        let mut daemon = ClipboardWatcherDaemon::new(test_config(dir.path())).expect("daemon");

        // Case 1: payload itself carries x-kde-passwordManagerHint MIME.
        let secret_source = MockClipboardSource::new()
            .with_clipboard("super-secret-password", "x-kde-passwordManagerHint");
        let outcome = daemon.poll_once(&secret_source).expect("secret poll");
        assert_eq!(
            outcome,
            CaptureOutcome::SensitiveSkipped {
                mime_hint: "x-kde-passwordManagerHint".to_string(),
            }
        );
        assert!(daemon.entries().is_empty());

        // Case 2: text/plain payload paired with x-kde-passwordManagerHint in offered MIMEs.
        let obs = ClipboardObservation::from_payload(
            ClipboardPayload::normalize("another-secret", SelectionOrigin::Clipboard, "text/plain")
                .expect("payload"),
        )
        .with_offered_mimes(vec![
            "text/plain;charset=utf-8".to_string(),
            "x-kde-passwordManagerHint".to_string(),
        ]);
        let outcome2 = daemon.ingest_observation(obs).expect("ingest observation");
        assert!(matches!(outcome2, CaptureOutcome::SensitiveSkipped { .. }));
        assert!(daemon.entries().is_empty());
    }

    #[test]
    fn enforces_max_size_and_persists_ring_buffer_to_temp_file() {
        let dir = TempDirGuard::new("clip-persist");
        let mut cfg = test_config(dir.path());
        cfg.max_entries = 3;
        cfg.max_entry_bytes = 16;

        let mut daemon = ClipboardWatcherDaemon::new(cfg.clone()).expect("daemon");

        // Oversized entry is skipped.
        let big = MockClipboardSource::new()
            .with_clipboard("this-string-is-way-longer-than-16-bytes", "text/plain");
        assert_eq!(
            daemon.poll_once(&big).expect("oversized poll"),
            CaptureOutcome::OversizedSkipped {
                bytes: 39,
                max_bytes: 16,
            }
        );
        assert!(daemon.entries().is_empty());

        // Fill beyond max_entries = 3 to verify ring-buffer eviction.
        for item in ["one", "two", "three", "four"] {
            let src = MockClipboardSource::new().with_clipboard(item, "text/plain");
            daemon.poll_once(&src).expect("record item");
        }
        assert_eq!(
            daemon.entries(),
            &["four".to_string(), "three".to_string(), "two".to_string()]
        );

        // Verify JSON file on disk matches `plugins/clipboard-history/run.py` schema.
        let raw = fs::read_to_string(&cfg.history_path).expect("read history.json");
        let parsed: Vec<String> = serde_json::from_str(&raw).expect("parse history.json");
        assert_eq!(parsed, vec!["four", "three", "two"]);

        // Reloading a new daemon instance restores the exact ring buffer.
        let reloaded = ClipboardWatcherDaemon::new(cfg).expect("reload daemon");
        assert_eq!(
            reloaded.entries(),
            &["four".to_string(), "three".to_string(), "two".to_string()]
        );
    }

    #[tokio::test]
    async fn triggers_selection_action_menu_on_demand() {
        let dir = TempDirGuard::new("clip-selection");
        let notes_path = dir.path().join("quick-notes.md");
        let menu = SelectionActionMenu::new(&notes_path);
        let mut daemon = ClipboardWatcherDaemon::new(test_config(dir.path()))
            .expect("daemon")
            .with_selection_menu(menu);

        let source = MockClipboardSource::new()
            .with_primary("fn add(a: i32, b: i32) -> i32 { a + b }", "text/plain");

        // Trigger Explain prompt synchronously.
        let trigger = daemon
            .trigger_selection_action(&source, SelectionAction::Explain)
            .expect("trigger explain");
        match trigger {
            SelectionTriggerResult::PromptReady(prompt) => {
                assert_eq!(prompt.action, SelectionAction::Explain);
                assert!(prompt.selected_text.contains("fn add"));
            }
            other => panic!("expected PromptReady, got {other:?}"),
        }

        // Execute end-to-end against MockProvider.
        let mut router = ProviderRouter::with_defaults();
        router.register(Arc::new(MockProvider::with_response(
            "Adds two 32-bit integers.",
        )));
        let _ = router.set_default(ProviderKind::Mock);

        let exec = daemon
            .execute_selection_action(&source, SelectionAction::Explain, &router, None)
            .await
            .expect("execute explain");
        match exec {
            SelectionExecutionResult::AiResponse(formatted) => {
                assert_eq!(formatted.action, SelectionAction::Explain);
                assert_eq!(formatted.origin, SelectionOrigin::Primary);
                assert_eq!(formatted.body, "Adds two 32-bit integers.");
            }
            other => panic!("expected AiResponse, got {other:?}"),
        }

        // Trigger SaveNote and verify quick-note file is written.
        let saved = daemon
            .trigger_selection_action(&source, SelectionAction::SaveNote)
            .expect("trigger save note");
        assert!(matches!(saved, SelectionTriggerResult::SavedNote(_)));
        let saved_contents = fs::read_to_string(&notes_path).expect("read quick-notes");
        assert!(saved_contents.contains("fn add"));
    }
}
