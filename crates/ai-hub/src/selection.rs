//! Global Selection Actions (`SelectionActionMenu`) for `ai-hub`.
//!
//! Captures the active Wayland primary selection (with clipboard fallback),
//! builds structured AI prompts and response formatting for the 5 built-in
//! KDE 3.5-style quick actions (*Explain*, *Translate*, *Summarize*,
//! *Refactor*, *Save Note*), persists quick-notes, and computes a HiDPI
//! `SelectionMenuLayout` derived strictly from `theme_engine::ThemeManifest`
//! and `theme_engine::RenderContext`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use theme_engine::{RenderContext, RenderRect, ScaledMetrics, TextHintingMode, ThemeManifest};
use thiserror::Error;

const DEFAULT_TARGET_LANGUAGE: &str = "English";
const MAX_PREVIEW_CHARS: usize = 72;
const MENU_WIDTH_LOGICAL_PX: f32 = 240.0;

/// Origin buffer from which selected text was captured.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionOrigin {
    Primary,
    Clipboard,
}

impl SelectionOrigin {
    /// Human-readable label for display headers and quick-note metadata.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Clipboard => "clipboard",
        }
    }
}

/// Normalized text payload captured from a Wayland or mock clipboard source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardPayload {
    pub text: String,
    pub origin: SelectionOrigin,
    pub mime_type: String,
}

impl ClipboardPayload {
    /// Normalizes raw payload text from GTK, Qt, or terminal sources.
    ///
    /// Strips embedded/trailing NUL bytes, normalizes CRLF to LF, and trims
    /// surrounding whitespace. Returns `SelectionError::EmptySelection` if
    /// nothing remains.
    pub fn normalize(
        raw: &str,
        origin: SelectionOrigin,
        mime_type: impl Into<String>,
    ) -> Result<Self, SelectionError> {
        let cleaned = raw.replace('\0', "").replace("\r\n", "\n");
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            return Err(SelectionError::EmptySelection);
        }

        let mime = mime_type.into();
        let normalized_mime = if mime.trim().is_empty() {
            "text/plain;charset=utf-8".to_string()
        } else {
            mime.trim().to_string()
        };

        Ok(Self {
            text: trimmed.to_string(),
            origin,
            mime_type: normalized_mime,
        })
    }
}

/// Errors produced during selection capture, prompt building, note saving, or layout.
#[derive(Debug, Error)]
pub enum SelectionError {
    #[error("no non-empty text found in primary selection or clipboard")]
    EmptySelection,

    #[error("clipboard command `{program}` failed: {details}")]
    CommandFailed { program: String, details: String },

    #[error("clipboard payload is not valid UTF-8: {0}")]
    InvalidUtf8(String),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid layout configuration: {0}")]
    InvalidLayout(String),
}

/// Abstraction over Wayland primary selection and clipboard buffers.
pub trait ClipboardSource {
    /// Reads the Wayland primary selection (`--primary`).
    fn read_primary(&self) -> Result<ClipboardPayload, SelectionError>;

    /// Reads the standard Wayland clipboard buffer.
    fn read_clipboard(&self) -> Result<ClipboardPayload, SelectionError>;

    /// Captures the active selection: tries primary first and falls back cleanly
    /// to the standard clipboard if primary is empty or unavailable.
    fn capture_selection(&self) -> Result<ClipboardPayload, SelectionError> {
        match self.read_primary() {
            Ok(payload) => Ok(payload),
            Err(SelectionError::EmptySelection)
            | Err(SelectionError::CommandFailed { .. })
            | Err(SelectionError::InvalidUtf8(_)) => self.read_clipboard(),
            Err(err) => Err(err),
        }
    }
}

/// Wayland clipboard reader backed by `wl-paste` (`wl-clipboard`).
#[derive(Debug, Clone)]
pub struct WaylandClipboardSource {
    program: String,
    preferred_mime: String,
}

impl Default for WaylandClipboardSource {
    fn default() -> Self {
        Self::new()
    }
}

impl WaylandClipboardSource {
    /// Creates a `WaylandClipboardSource` using `wl-paste` and UTF-8 plain text.
    pub fn new() -> Self {
        Self {
            program: "wl-paste".to_string(),
            preferred_mime: "text/plain;charset=utf-8".to_string(),
        }
    }

    /// Overrides the executable name (useful for testing custom wrappers).
    pub fn with_program(mut self, program: impl Into<String>) -> Self {
        self.program = program.into();
        self
    }

    fn run_wl_paste(&self, primary: bool) -> Result<Vec<u8>, SelectionError> {
        let mut attempts: Vec<Vec<&str>> = Vec::with_capacity(2);
        if primary {
            attempts.push(vec![
                "--primary",
                "--no-newline",
                "--type",
                &self.preferred_mime,
            ]);
            attempts.push(vec!["--primary"]);
        } else {
            attempts.push(vec!["--no-newline", "--type", &self.preferred_mime]);
            attempts.push(vec![]);
        }

        let mut last_err = None;
        for args in attempts {
            let output = Command::new(&self.program)
                .args(&args)
                .output()
                .map_err(|err| SelectionError::CommandFailed {
                    program: self.program.clone(),
                    details: err.to_string(),
                })?;

            if output.status.success() {
                return Ok(output.stdout);
            }

            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            last_err = Some(if stderr.is_empty() {
                format!("exited with status {}", output.status)
            } else {
                stderr
            });
        }

        Err(SelectionError::CommandFailed {
            program: self.program.clone(),
            details: last_err.unwrap_or_else(|| "unknown wl-paste error".to_string()),
        })
    }

    fn read_buffer(&self, primary: bool) -> Result<ClipboardPayload, SelectionError> {
        let raw_bytes = self.run_wl_paste(primary)?;
        let raw_text = String::from_utf8(raw_bytes)
            .map_err(|err| SelectionError::InvalidUtf8(err.to_string()))?;
        let origin = if primary {
            SelectionOrigin::Primary
        } else {
            SelectionOrigin::Clipboard
        };
        ClipboardPayload::normalize(&raw_text, origin, &self.preferred_mime)
    }
}

impl ClipboardSource for WaylandClipboardSource {
    fn read_primary(&self) -> Result<ClipboardPayload, SelectionError> {
        self.read_buffer(true)
    }

    fn read_clipboard(&self) -> Result<ClipboardPayload, SelectionError> {
        self.read_buffer(false)
    }
}

/// Deterministic in-memory `ClipboardSource` for unit and integration tests.
#[derive(Debug, Clone, Default)]
pub struct MockClipboardSource {
    primary: Option<Result<(String, String), String>>,
    clipboard: Option<Result<(String, String), String>>,
}

impl MockClipboardSource {
    /// Creates an empty mock source.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the raw primary selection text and MIME type.
    pub fn with_primary(mut self, text: impl Into<String>, mime_type: impl Into<String>) -> Self {
        self.primary = Some(Ok((text.into(), mime_type.into())));
        self
    }

    /// Configures primary selection lookup to fail with a command error.
    pub fn with_primary_error(mut self, details: impl Into<String>) -> Self {
        self.primary = Some(Err(details.into()));
        self
    }

    /// Sets the raw clipboard text and MIME type.
    pub fn with_clipboard(mut self, text: impl Into<String>, mime_type: impl Into<String>) -> Self {
        self.clipboard = Some(Ok((text.into(), mime_type.into())));
        self
    }

    /// Configures clipboard lookup to fail with a command error.
    pub fn with_clipboard_error(mut self, details: impl Into<String>) -> Self {
        self.clipboard = Some(Err(details.into()));
        self
    }

    fn read_slot(
        slot: &Option<Result<(String, String), String>>,
        origin: SelectionOrigin,
    ) -> Result<ClipboardPayload, SelectionError> {
        match slot {
            None => Err(SelectionError::EmptySelection),
            Some(Err(details)) => Err(SelectionError::CommandFailed {
                program: "mock-wl-paste".to_string(),
                details: details.clone(),
            }),
            Some(Ok((text, mime))) => ClipboardPayload::normalize(text, origin, mime),
        }
    }
}

impl ClipboardSource for MockClipboardSource {
    fn read_primary(&self) -> Result<ClipboardPayload, SelectionError> {
        Self::read_slot(&self.primary, SelectionOrigin::Primary)
    }

    fn read_clipboard(&self) -> Result<ClipboardPayload, SelectionError> {
        Self::read_slot(&self.clipboard, SelectionOrigin::Clipboard)
    }
}

/// The 5 built-in KDE 3.5-style Global Selection Actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionAction {
    Explain,
    Translate,
    Summarize,
    Refactor,
    SaveNote,
}

impl SelectionAction {
    /// Returns all 5 built-in actions in display order.
    pub const fn all() -> &'static [Self] {
        &[
            Self::Explain,
            Self::Translate,
            Self::Summarize,
            Self::Refactor,
            Self::SaveNote,
        ]
    }

    /// Stable machine identifier for IPC/MCP/logging.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Explain => "explain",
            Self::Translate => "translate",
            Self::Summarize => "summarize",
            Self::Refactor => "refactor",
            Self::SaveNote => "save_note",
        }
    }

    /// User-visible menu item label.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Explain => "Explain",
            Self::Translate => "Translate",
            Self::Summarize => "Summarize",
            Self::Refactor => "Refactor",
            Self::SaveNote => "Save Note",
        }
    }

    /// Semantic FreeDesktop/KDE icon name (rendered via `theme-engine`).
    pub const fn icon_name(self) -> &'static str {
        match self {
            Self::Explain => "help-about",
            Self::Translate => "accessories-dictionary",
            Self::Summarize => "view-list-text",
            Self::Refactor => "code-context",
            Self::SaveNote => "document-save",
        }
    }

    /// Single-key quick mnemonic shown in the floating menu.
    pub const fn shortcut_hint(self) -> &'static str {
        match self {
            Self::Explain => "1",
            Self::Translate => "2",
            Self::Summarize => "3",
            Self::Refactor => "4",
            Self::SaveNote => "5",
        }
    }
}

/// Optional parameters controlling action prompt generation and note persistence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOptions {
    pub target_language: String,
}

impl Default for ActionOptions {
    fn default() -> Self {
        Self {
            target_language: DEFAULT_TARGET_LANGUAGE.to_string(),
        }
    }
}

/// Structured LLM prompt constructed for a selected text snippet and action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptRequest {
    pub action: SelectionAction,
    pub system_prompt: String,
    pub user_prompt: String,
    pub selected_text: String,
}

/// Builds a structured prompt for the given `SelectionAction` and selected text.
pub fn build_prompt(
    action: SelectionAction,
    selected_text: &str,
    options: &ActionOptions,
) -> Result<PromptRequest, SelectionError> {
    let trimmed = selected_text.trim();
    if trimmed.is_empty() {
        return Err(SelectionError::EmptySelection);
    }

    let target_lang = if options.target_language.trim().is_empty() {
        DEFAULT_TARGET_LANGUAGE
    } else {
        options.target_language.trim()
    };

    let (system_prompt, user_prompt) = match action {
        SelectionAction::Explain => (
            "You are a concise KDE desktop assistant. Explain the selected text or code clearly, covering intent, key concepts, and any caveats.".to_string(),
            format!("Explain the following selection clearly and concisely:\n\n```\n{trimmed}\n```"),
        ),
        SelectionAction::Translate => (
            format!(
                "You are a precise translator. Translate the user's selection into {target_lang} while preserving formatting, tone, and technical terms."
            ),
            format!("Translate the following text to {target_lang}:\n\n{trimmed}"),
        ),
        SelectionAction::Summarize => (
            "You are a concise summarizer. Distill the selection into a short bulleted summary of key takeaways.".to_string(),
            format!("Summarize the key points of the following selection:\n\n{trimmed}"),
        ),
        SelectionAction::Refactor => (
            "You are a senior software engineer. Refactor the selected code for clarity, safety, and idiomatic style without changing behavior, then briefly list the improvements.".to_string(),
            format!("Refactor the following code and briefly explain what improved:\n\n```\n{trimmed}\n```"),
        ),
        SelectionAction::SaveNote => (
            "You are a personal knowledge assistant. Format the selection as a clean, titled Markdown quick-note.".to_string(),
            format!("Format the following selection as a concise quick-note:\n\n{trimmed}"),
        ),
    };

    Ok(PromptRequest {
        action,
        system_prompt,
        user_prompt,
        selected_text: trimmed.to_string(),
    })
}

/// Formatted AI response ready for display in the KDE 3.5 popup/card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormattedResponse {
    pub action: SelectionAction,
    pub origin: SelectionOrigin,
    pub title: String,
    pub body: String,
}

/// Formats a raw model response for display in the floating result card.
pub fn format_response(
    action: SelectionAction,
    raw_response: &str,
    origin: SelectionOrigin,
) -> FormattedResponse {
    let cleaned = raw_response.replace("\r\n", "\n");
    let body = cleaned.trim();
    let title = format!("AI {} ({})", action.label(), origin.as_str());

    FormattedResponse {
        action,
        origin,
        title,
        body: if body.is_empty() {
            "(empty response)".to_string()
        } else {
            body.to_string()
        },
    }
}

/// Result of appending a quick-note entry to disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedNote {
    pub path: PathBuf,
    pub bytes_written: usize,
    pub entry: String,
}

/// Appends the selected text as a structured Markdown entry to `notes_path`.
pub fn save_quick_note(
    notes_path: &Path,
    selected_text: &str,
    origin: SelectionOrigin,
) -> Result<SavedNote, SelectionError> {
    let trimmed = selected_text.trim();
    if trimmed.is_empty() {
        return Err(SelectionError::EmptySelection);
    }

    if let Some(parent) = notes_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let entry = format!(
        "## Quick Note ({unix_secs}, {})\n\n{trimmed}\n\n---\n\n",
        origin.as_str()
    );

    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(notes_path)?;
    file.write_all(entry.as_bytes())?;
    file.flush()?;

    Ok(SavedNote {
        path: notes_path.to_path_buf(),
        bytes_written: entry.len(),
        entry,
    })
}

/// Resolves the default quick-notes file path (`$XDG_DATA_HOME/kde35-rs/quick-notes.md`).
pub fn default_quick_notes_path() -> PathBuf {
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME")
        && !xdg_data.trim().is_empty()
    {
        return PathBuf::from(xdg_data)
            .join("kde35-rs")
            .join("quick-notes.md");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".local/share/kde35-rs")
            .join("quick-notes.md");
    }
    PathBuf::from("quick-notes.md")
}

/// Color palette for the floating selection menu, sourced strictly from `ThemeManifest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectionMenuColors {
    pub surface: String,
    pub panel: String,
    pub titlebar_active: String,
    pub accent: String,
    pub text: String,
    pub border: String,
    pub highlight: String,
    pub shadow: String,
}

impl SelectionMenuColors {
    /// Extracts semantic menu colors from `ThemeManifest::colors`.
    pub fn from_manifest(manifest: &ThemeManifest) -> Self {
        let c = &manifest.colors;
        Self {
            surface: c.surface.clone(),
            panel: c.panel.clone(),
            titlebar_active: c.titlebar_active.clone(),
            accent: c.accent.clone(),
            text: c.text.clone(),
            border: c.border.clone(),
            highlight: c.highlight.clone(),
            shadow: c.shadow.clone(),
        }
    }
}

/// Typography settings for the floating selection menu, sourced from `ThemeManifest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectionMenuTypography {
    pub font_family: String,
    pub mono_family: String,
    pub font_size_px: f32,
    pub hinting_mode: TextHintingMode,
}

impl SelectionMenuTypography {
    /// Computes physical typography metrics from `ThemeManifest` and `ScaledMetrics`.
    pub fn from_manifest(manifest: &ThemeManifest, metrics: &ScaledMetrics) -> Self {
        Self {
            font_family: manifest.text.font_family.clone(),
            mono_family: manifest.text.mono_family.clone(),
            font_size_px: metrics.base_font_px,
            hinting_mode: manifest.text.hinting_mode,
        }
    }
}

/// Physical-pixel layout for a single menu item row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectionMenuItemLayout {
    pub action: SelectionAction,
    pub label: String,
    pub icon_name: String,
    pub shortcut_hint: String,
    pub bounds: RenderRect,
    pub icon_rect: RenderRect,
    pub text_x: i32,
    pub text_y: i32,
    pub selected: bool,
}

/// Complete HiDPI physical-pixel layout for the KDE 3.5-style floating action menu.
#[derive(Debug, Clone, PartialEq)]
pub struct SelectionMenuLayout {
    pub scale_factor: f32,
    pub corner_radius: f32,
    pub border_width: f32,
    pub padding: f32,
    pub colors: SelectionMenuColors,
    pub typography: SelectionMenuTypography,
    pub bounds: RenderRect,
    pub header_bounds: RenderRect,
    pub items: Vec<SelectionMenuItemLayout>,
    pub preview_text: String,
}

/// Stateful controller for the Global Selection Actions floating menu.
#[derive(Debug, Clone)]
pub struct SelectionActionMenu {
    actions: Vec<SelectionAction>,
    selected_index: usize,
    payload: Option<ClipboardPayload>,
    options: ActionOptions,
    quick_notes_path: PathBuf,
}

impl Default for SelectionActionMenu {
    fn default() -> Self {
        Self::new(default_quick_notes_path())
    }
}

impl SelectionActionMenu {
    /// Creates a new `SelectionActionMenu` persisting quick-notes to `quick_notes_path`.
    pub fn new(quick_notes_path: impl Into<PathBuf>) -> Self {
        Self {
            actions: SelectionAction::all().to_vec(),
            selected_index: 0,
            payload: None,
            options: ActionOptions::default(),
            quick_notes_path: quick_notes_path.into(),
        }
    }

    /// Updates action options (e.g., target translation language).
    pub fn set_options(&mut self, options: ActionOptions) {
        self.options = options;
    }

    /// Returns the currently configured quick-notes file path.
    pub fn quick_notes_path(&self) -> &Path {
        &self.quick_notes_path
    }

    /// Returns the ordered list of actions in the menu.
    pub fn actions(&self) -> &[SelectionAction] {
        &self.actions
    }

    /// Returns the currently highlighted action index.
    pub fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns the currently highlighted `SelectionAction`.
    pub fn selected_action(&self) -> SelectionAction {
        self.actions[self.selected_index]
    }

    /// Moves keyboard highlight to the next menu item (wrapping around).
    pub fn select_next(&mut self) -> SelectionAction {
        self.selected_index = (self.selected_index + 1) % self.actions.len();
        self.selected_action()
    }

    /// Moves keyboard highlight to the previous menu item (wrapping around).
    pub fn select_prev(&mut self) -> SelectionAction {
        self.selected_index = if self.selected_index == 0 {
            self.actions.len() - 1
        } else {
            self.selected_index - 1
        };
        self.selected_action()
    }

    /// Selects a specific item by index if within bounds.
    pub fn select_by_index(&mut self, index: usize) -> Option<SelectionAction> {
        if index < self.actions.len() {
            self.selected_index = index;
            Some(self.selected_action())
        } else {
            None
        }
    }

    /// Captures active primary/clipboard text from `source` and stores it on the menu.
    pub fn capture_from<S: ClipboardSource>(
        &mut self,
        source: &S,
    ) -> Result<&ClipboardPayload, SelectionError> {
        let payload = source.capture_selection()?;
        self.payload = Some(payload);
        Ok(self.payload.as_ref().expect("payload was just set"))
    }

    /// Returns the currently captured payload, if any.
    pub fn payload(&self) -> Option<&ClipboardPayload> {
        self.payload.as_ref()
    }

    /// Builds a `PromptRequest` for `action` using the captured selection.
    pub fn prepare_prompt(&self, action: SelectionAction) -> Result<PromptRequest, SelectionError> {
        let payload = self
            .payload
            .as_ref()
            .ok_or(SelectionError::EmptySelection)?;
        build_prompt(action, &payload.text, &self.options)
    }

    /// Executes the local *Save Note* action against the captured selection.
    pub fn execute_save_note(&self) -> Result<SavedNote, SelectionError> {
        let payload = self
            .payload
            .as_ref()
            .ok_or(SelectionError::EmptySelection)?;
        save_quick_note(&self.quick_notes_path, &payload.text, payload.origin)
    }

    /// Computes a physical-pixel `SelectionMenuLayout` anchored at `(anchor_x, anchor_y)`
    /// using only `ThemeManifest` tokens and `RenderContext::scale_factor`.
    pub fn compute_layout(
        &self,
        manifest: &ThemeManifest,
        ctx: &RenderContext,
        anchor_x: i32,
        anchor_y: i32,
    ) -> Result<SelectionMenuLayout, SelectionError> {
        if self.actions.is_empty() {
            return Err(SelectionError::InvalidLayout(
                "selection menu has no actions".to_string(),
            ));
        }

        let metrics = ScaledMetrics::from_manifest(manifest, ctx);
        let pad = metrics.padding.round().max(1.0) as u32;
        let icon_px = metrics.icon_small.round().max(1.0) as u32;
        let header_h = metrics.titlebar_height.round().max(1.0) as u32;
        let row_h = (metrics.base_font_px + metrics.padding * 1.5)
            .max(metrics.icon_small + metrics.padding)
            .round()
            .max(1.0) as u32;
        let width = ctx
            .scale_px_rounded(MENU_WIDTH_LOGICAL_PX)
            .max(icon_px + pad * 4);
        let total_height = header_h + pad + (row_h * self.actions.len() as u32) + pad;

        let clamped_x = if ctx.physical_width > width {
            anchor_x.clamp(0, (ctx.physical_width - width) as i32)
        } else {
            0
        };
        let clamped_y = if ctx.physical_height > total_height {
            anchor_y.clamp(0, (ctx.physical_height - total_height) as i32)
        } else {
            0
        };

        let bounds = RenderRect {
            x: clamped_x,
            y: clamped_y,
            width,
            height: total_height,
        };
        let header_bounds = RenderRect {
            x: clamped_x,
            y: clamped_y,
            width,
            height: header_h,
        };

        let mut items = Vec::with_capacity(self.actions.len());
        let content_width = width.saturating_sub(pad * 2);
        let mut cursor_y = clamped_y + header_h as i32 + pad as i32;

        for (idx, &action) in self.actions.iter().enumerate() {
            let row_bounds = RenderRect {
                x: clamped_x + pad as i32,
                y: cursor_y,
                width: content_width,
                height: row_h,
            };
            let icon_y = cursor_y + ((row_h.saturating_sub(icon_px)) / 2) as i32;
            let icon_rect = RenderRect {
                x: row_bounds.x + (pad / 2) as i32,
                y: icon_y,
                width: icon_px,
                height: icon_px,
            };
            let text_x = icon_rect.x + icon_px as i32 + pad as i32;
            let text_y =
                cursor_y + ((row_h as f32 - metrics.base_font_px).max(0.0) / 2.0).round() as i32;

            items.push(SelectionMenuItemLayout {
                action,
                label: action.label().to_string(),
                icon_name: action.icon_name().to_string(),
                shortcut_hint: action.shortcut_hint().to_string(),
                bounds: row_bounds,
                icon_rect,
                text_x,
                text_y,
                selected: idx == self.selected_index,
            });

            cursor_y += row_h as i32;
        }

        let preview_text = self
            .payload
            .as_ref()
            .map(|p| compact_preview(&p.text, MAX_PREVIEW_CHARS))
            .unwrap_or_else(|| "Selection Actions".to_string());

        Ok(SelectionMenuLayout {
            scale_factor: ctx.scale_factor,
            corner_radius: metrics.corner_radius,
            border_width: metrics.border_width,
            padding: metrics.padding,
            colors: SelectionMenuColors::from_manifest(manifest),
            typography: SelectionMenuTypography::from_manifest(manifest, &metrics),
            bounds,
            header_bounds,
            items,
            preview_text,
        })
    }
}

fn compact_preview(text: &str, max_chars: usize) -> String {
    let single_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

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

    #[test]
    fn captures_primary_and_clipboard_across_gtk_qt_and_terminal_payloads() {
        // GTK payload: UTF-8 plain text with trailing newline
        let gtk_source = MockClipboardSource::new().with_primary(
            "  fn main() { println!(\"hello\"); }\n",
            "text/plain;charset=utf-8",
        );
        let gtk_payload = gtk_source.capture_selection().expect("capture GTK primary");
        assert_eq!(gtk_payload.origin, SelectionOrigin::Primary);
        assert_eq!(gtk_payload.mime_type, "text/plain;charset=utf-8");
        assert_eq!(gtk_payload.text, "fn main() { println!(\"hello\"); }");

        // Qt payload: UTF8_STRING with CRLF and trailing NUL byte
        let qt_source =
            MockClipboardSource::new().with_primary("line one\r\nline two\0", "UTF8_STRING");
        let qt_payload = qt_source.capture_selection().expect("capture Qt primary");
        assert_eq!(qt_payload.origin, SelectionOrigin::Primary);
        assert_eq!(qt_payload.mime_type, "UTF8_STRING");
        assert_eq!(qt_payload.text, "line one\nline two");

        // Terminal payload when primary is empty/unavailable: clean fallback to clipboard
        let term_source = MockClipboardSource::new()
            .with_primary("   \n\t  ", "text/plain")
            .with_clipboard("cargo test -p ai-hub\n  git status  \n", "text/plain");
        let term_payload = term_source
            .capture_selection()
            .expect("fallback to terminal clipboard");
        assert_eq!(term_payload.origin, SelectionOrigin::Clipboard);
        assert_eq!(term_payload.text, "cargo test -p ai-hub\n  git status");

        // Primary command failure also falls back cleanly to clipboard
        let fallback_source = MockClipboardSource::new()
            .with_primary_error("no primary selection")
            .with_clipboard("fallback text", "text/plain;charset=utf-8");
        let fallback_payload = fallback_source
            .capture_selection()
            .expect("fallback after primary error");
        assert_eq!(fallback_payload.origin, SelectionOrigin::Clipboard);
        assert_eq!(fallback_payload.text, "fallback text");

        // Both empty returns EmptySelection
        let empty_source = MockClipboardSource::new();
        assert!(matches!(
            empty_source.capture_selection(),
            Err(SelectionError::EmptySelection)
        ));
    }

    #[test]
    fn builds_prompts_for_all_five_actions_and_formats_responses() {
        let mut menu = SelectionActionMenu::default();
        let source = MockClipboardSource::new().with_primary(
            "let x = items.iter().sum::<i32>();",
            "text/plain;charset=utf-8",
        );
        menu.capture_from(&source).expect("capture selection");

        menu.set_options(ActionOptions {
            target_language: "Portuguese".to_string(),
        });

        for &action in SelectionAction::all() {
            let prompt = menu.prepare_prompt(action).expect("build prompt");
            assert_eq!(prompt.action, action);
            assert!(!prompt.system_prompt.is_empty());
            assert!(prompt.user_prompt.contains("items.iter().sum::<i32>()"));
        }

        let translate_prompt = menu
            .prepare_prompt(SelectionAction::Translate)
            .expect("translate prompt");
        assert!(translate_prompt.system_prompt.contains("Portuguese"));
        assert!(translate_prompt.user_prompt.contains("Portuguese"));

        let formatted = format_response(
            SelectionAction::Explain,
            "  Sums all integers in the iterator.\r\n",
            SelectionOrigin::Primary,
        );
        assert_eq!(formatted.title, "AI Explain (primary)");
        assert_eq!(formatted.body, "Sums all integers in the iterator.");
    }

    #[test]
    fn save_note_appends_entries_to_temp_file() {
        let temp_dir = TempDirGuard::new("quick-notes");
        let notes_file = temp_dir.path().join("nested").join("quick-notes.md");

        let mut menu = SelectionActionMenu::new(&notes_file);
        let first_source = MockClipboardSource::new()
            .with_primary("First KDE 3.5 note", "text/plain;charset=utf-8");
        menu.capture_from(&first_source).expect("capture first");
        let first_saved = menu.execute_save_note().expect("save first note");
        assert_eq!(first_saved.path, notes_file);
        assert!(first_saved.bytes_written > 0);

        let second_source =
            MockClipboardSource::new().with_clipboard("Second clipboard note", "text/plain");
        menu.capture_from(&second_source).expect("capture second");
        menu.execute_save_note().expect("save second note");

        let contents = fs::read_to_string(&notes_file).expect("read notes file");
        assert!(contents.contains("First KDE 3.5 note"));
        assert!(contents.contains(", primary)"));
        assert!(contents.contains("Second clipboard note"));
        assert!(contents.contains(", clipboard)"));
        assert_eq!(contents.matches("## Quick Note").count(), 2);
    }

    #[test]
    fn menu_layout_uses_theme_tokens_and_scales_between_1x_and_15x() {
        let manifest = ThemeManifest::plastik_2026();
        let mut menu = SelectionActionMenu::default();
        let source = MockClipboardSource::new().with_primary(
            "Selected snippet for menu layout",
            "text/plain;charset=utf-8",
        );
        menu.capture_from(&source).expect("capture selection");

        // Exercise keyboard navigation
        assert_eq!(menu.selected_action(), SelectionAction::Explain);
        assert_eq!(menu.select_next(), SelectionAction::Translate);
        assert_eq!(menu.select_prev(), SelectionAction::Explain);

        let ctx_1x = RenderContext::new(1.0, 1920, 1080);
        let layout_1x = menu
            .compute_layout(&manifest, &ctx_1x, 120, 200)
            .expect("layout 1x");

        let ctx_15x = RenderContext::new(1.5, 2880, 1620);
        let layout_15x = menu
            .compute_layout(&manifest, &ctx_15x, 120, 200)
            .expect("layout 15x");

        // Theme tokens strictly sourced from ThemeManifest
        assert_eq!(layout_1x.colors.surface, manifest.colors.surface);
        assert_eq!(layout_1x.colors.panel, manifest.colors.panel);
        assert_eq!(layout_1x.colors.accent, manifest.colors.accent);
        assert_eq!(layout_1x.colors.text, manifest.colors.text);
        assert_eq!(layout_1x.colors.border, manifest.colors.border);
        assert_eq!(layout_1x.colors.shadow, manifest.colors.shadow);
        assert_eq!(layout_1x.typography.font_family, manifest.text.font_family);
        assert_eq!(layout_1x.typography.mono_family, manifest.text.mono_family);
        assert_eq!(
            layout_1x.typography.hinting_mode,
            manifest.text.hinting_mode
        );

        // 5 built-in actions rendered in order
        assert_eq!(layout_1x.items.len(), 5);
        assert_eq!(layout_1x.items[0].action, SelectionAction::Explain);
        assert!(layout_1x.items[0].selected);
        assert_eq!(layout_1x.items[4].action, SelectionAction::SaveNote);

        // 1.5x HiDPI scaling verification
        assert!((layout_15x.scale_factor - 1.5).abs() < f32::EPSILON);
        assert!((layout_15x.corner_radius - layout_1x.corner_radius * 1.5).abs() < 1e-4);
        assert!((layout_15x.padding - layout_1x.padding * 1.5).abs() < 1e-4);
        assert!(
            (layout_15x.typography.font_size_px - layout_1x.typography.font_size_px * 1.5).abs()
                < 1e-4
        );
        assert_eq!(
            layout_15x.bounds.width,
            ctx_15x.scale_px_rounded(MENU_WIDTH_LOGICAL_PX)
        );
        assert!(layout_15x.bounds.height > layout_1x.bounds.height);
        assert!(layout_15x.header_bounds.height > layout_1x.header_bounds.height);
        assert!(layout_15x.items[0].icon_rect.width > layout_1x.items[0].icon_rect.width);

        // Clamping near screen edges
        let edge_layout = menu
            .compute_layout(&manifest, &ctx_1x, 5000, 5000)
            .expect("clamped layout");
        assert!(edge_layout.bounds.x + edge_layout.bounds.width as i32 <= 1920);
        assert!(edge_layout.bounds.y + edge_layout.bounds.height as i32 <= 1080);
    }
}
