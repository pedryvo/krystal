//! AI & batch plugin integration for `app-files` with mandatory diff confirmation.
//!
//! Enforces `AGENTS.md` Rule #4: no `ai-hub` or `FilesAction` plugin batch operation
//! may execute without an explicit `confirmation_token` issued by `DiffPreviewModal`
//! after user confirmation (`Apply` vs `Cancel`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use krystal_protocol::domain::{BatchProposal as ProtocolBatchProposal, FileDiffOp};
use plugin_host::{PluginError, PluginRegistry, PluginSlot};
use serde::{Deserialize, Serialize};
use theme_engine::{RenderContext, ScaledMetrics, ThemeManifest, ThemeRenderer};
use thiserror::Error;

static TOKEN_SEQUENCE: AtomicU64 = AtomicU64::new(1);

/// Errors returned during context menu loading, proposal parsing, or diff confirmation.
#[derive(Debug, Error)]
pub enum DiffError {
    /// Execution was attempted without an explicit user confirmation (`Apply`).
    #[error("explicit user confirmation required before executing proposal '{proposal_id}'")]
    ConfirmationRequired { proposal_id: String },

    /// The user cancelled the diff preview modal (`Cancel`).
    #[error("proposal '{proposal_id}' was cancelled by the user")]
    ProposalCancelled { proposal_id: String },

    /// The supplied confirmation token does not match the token issued by the modal.
    #[error("invalid confirmation token for proposal '{proposal_id}'")]
    InvalidToken { proposal_id: String },

    /// Proposal payload was empty or malformed.
    #[error("invalid batch proposal: {0}")]
    InvalidProposal(String),

    /// Failed to load `FilesAction` plugins from `PluginRegistry`.
    #[error("plugin registry error: {0}")]
    PluginLoad(#[from] PluginError),

    /// Failed to parse JSON proposal payload.
    #[error("failed to parse proposal JSON: {0}")]
    Parse(#[from] serde_json::Error),

    /// Filesystem execution error.
    #[error("filesystem execution error: {0}")]
    Io(#[from] std::io::Error),
}

/// Dynamic context menu entry populated from a `PluginSlot::FilesAction` plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesContextMenuItem {
    pub plugin_id: String,
    pub label: String,
    pub icon: String,
    pub description: String,
    pub entrypoint: PathBuf,
    pub requires_confirmation: bool,
}

/// Builds `app-files` context menu actions from `PluginSlot::FilesAction` plugins.
pub struct FilesContextMenuBuilder;

impl FilesContextMenuBuilder {
    /// Collects all enabled `PluginSlot::FilesAction` plugins from `registry`.
    #[must_use]
    pub fn from_registry(registry: &PluginRegistry) -> Vec<FilesContextMenuItem> {
        registry
            .list_by_slot(PluginSlot::FilesAction)
            .into_iter()
            .filter(|plugin| plugin.enabled)
            .map(|plugin| FilesContextMenuItem {
                plugin_id: plugin.manifest.plugin.id.clone(),
                label: plugin.manifest.plugin.name.clone(),
                icon: plugin.manifest.plugin.icon.clone(),
                description: plugin.manifest.plugin.description.clone(),
                entrypoint: plugin.entrypoint_path(),
                requires_confirmation: true,
            })
            .collect()
    }

    /// Scans `plugins_dir` using `PluginRegistry` and builds `FilesAction` menu items.
    pub fn load_from_plugins_dir(
        plugins_dir: impl AsRef<Path>,
    ) -> Result<Vec<FilesContextMenuItem>, DiffError> {
        let registry = PluginRegistry::load_from_dir(plugins_dir)?;
        Ok(Self::from_registry(&registry))
    }
}

/// Kind of filesystem transformation proposed by `ai-hub` or a `FilesAction` plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Rename,
    Move,
    Optimize,
    Delete,
}

/// A single before/after filesystem diff row shown in `DiffPreviewModal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDiffEntry {
    pub kind: ActionKind,
    pub before: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl FileDiffEntry {
    /// Creates a new diff entry.
    pub fn new(kind: ActionKind, before: impl Into<PathBuf>, after: Option<PathBuf>) -> Self {
        Self {
            kind,
            before: before.into(),
            after,
            detail: None,
        }
    }

    /// Creates a `Rename` diff entry.
    pub fn rename(before: impl Into<PathBuf>, after: impl Into<PathBuf>) -> Self {
        Self::new(ActionKind::Rename, before, Some(after.into()))
    }

    /// Creates a `Move` diff entry.
    pub fn move_path(before: impl Into<PathBuf>, after: impl Into<PathBuf>) -> Self {
        Self::new(ActionKind::Move, before, Some(after.into()))
    }

    /// Creates an `Optimize` diff entry with an optional detail note.
    pub fn optimize(
        before: impl Into<PathBuf>,
        after: impl Into<PathBuf>,
        detail: Option<String>,
    ) -> Self {
        Self {
            kind: ActionKind::Optimize,
            before: before.into(),
            after: Some(after.into()),
            detail,
        }
    }

    /// Creates a `Delete` diff entry.
    pub fn delete(before: impl Into<PathBuf>) -> Self {
        Self::new(ActionKind::Delete, before, None)
    }

    /// Converts a `krystal_protocol::domain::FileDiffOp` into a `FileDiffEntry` if representable.
    #[must_use]
    pub fn from_protocol_op(op: &FileDiffOp) -> Option<Self> {
        match op {
            FileDiffOp::Rename { from, to } => Some(Self::rename(from, to)),
            FileDiffOp::Move { from, to } => Some(Self::move_path(from, to)),
            FileDiffOp::Delete { path } => Some(Self::delete(path)),
            FileDiffOp::CreateDir { .. } => None,
        }
    }
}

/// Batch filesystem change proposal requiring explicit user confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchProposal {
    pub proposal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plugin_id: Option<String>,
    pub summary: String,
    pub entries: Vec<FileDiffEntry>,
    #[serde(default = "default_requires_confirmation")]
    pub requires_confirmation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmation_token: Option<String>,
}

const fn default_requires_confirmation() -> bool {
    true
}

impl BatchProposal {
    /// Creates a new unconfirmed `BatchProposal`.
    pub fn new(
        proposal_id: impl Into<String>,
        source_plugin_id: Option<String>,
        summary: impl Into<String>,
        entries: Vec<FileDiffEntry>,
    ) -> Self {
        Self {
            proposal_id: proposal_id.into(),
            source_plugin_id,
            summary: summary.into(),
            entries,
            requires_confirmation: true,
            confirmation_token: None,
        }
    }

    /// Parses a `BatchProposal` from JSON, stripping any untrusted pre-supplied token
    /// and enforcing `requires_confirmation = true`.
    pub fn from_json_str(raw: &str) -> Result<Self, DiffError> {
        let mut proposal: Self = serde_json::from_str(raw)?;
        if proposal.proposal_id.trim().is_empty() {
            return Err(DiffError::InvalidProposal(
                "proposal_id must not be empty".to_string(),
            ));
        }
        if proposal.entries.is_empty() {
            return Err(DiffError::InvalidProposal(
                "proposal must contain at least one diff entry".to_string(),
            ));
        }
        // Never trust a confirmation token coming from an external plugin or ai-hub payload.
        proposal.requires_confirmation = true;
        proposal.confirmation_token = None;
        Ok(proposal)
    }

    /// Builds a `BatchProposal` from a `krystal_protocol::domain::BatchProposal`.
    #[must_use]
    pub fn from_protocol(proto: &ProtocolBatchProposal, source_plugin_id: Option<String>) -> Self {
        let entries = proto
            .operations
            .iter()
            .filter_map(FileDiffEntry::from_protocol_op)
            .collect();
        Self::new(
            proto.proposal_id.clone(),
            source_plugin_id,
            proto.summary.clone(),
            entries,
        )
    }
}

/// User decision state for `DiffPreviewModal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalDecision {
    Pending,
    Apply,
    Cancel,
}

/// Theme-derived visual tokens and HiDPI-scaled geometry for `DiffPreviewModal`.
///
/// All colors, radii, borders, shadows, and font sizes originate from `theme-engine`.
#[derive(Debug, Clone, PartialEq)]
pub struct DiffModalStyle {
    pub surface_color: String,
    pub panel_color: String,
    pub accent_color: String,
    pub text_color: String,
    pub border_color: String,
    pub shadow_color: String,
    pub font_family: String,
    pub mono_family: String,
    pub metrics: ScaledMetrics,
}

struct ModalThemeReader<'a> {
    manifest: &'a ThemeManifest,
}

impl ThemeRenderer for ModalThemeReader<'_> {
    fn manifest(&self) -> &ThemeManifest {
        self.manifest
    }

    fn render_surface(
        &self,
        _ctx: &RenderContext,
        _surface: theme_engine::SemanticSurface,
        _bounds: theme_engine::RenderRect,
    ) -> Result<(), theme_engine::ThemeError> {
        Ok(())
    }

    fn render_widget(
        &self,
        _ctx: &RenderContext,
        _widget: theme_engine::SemanticWidget,
        _bounds: theme_engine::RenderRect,
    ) -> Result<(), theme_engine::ThemeError> {
        Ok(())
    }
}

/// Mandatory visual diff confirmation modal guarding all batch/AI filesystem actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffPreviewModal {
    proposal: BatchProposal,
    decision: ModalDecision,
    issued_token: Option<String>,
}

impl DiffPreviewModal {
    /// Opens a new `DiffPreviewModal` in the `Pending` state with no confirmation token.
    #[must_use]
    pub fn new(mut proposal: BatchProposal) -> Self {
        proposal.requires_confirmation = true;
        proposal.confirmation_token = None;
        Self {
            proposal,
            decision: ModalDecision::Pending,
            issued_token: None,
        }
    }

    /// Returns the underlying `BatchProposal`.
    #[must_use]
    pub fn proposal(&self) -> &BatchProposal {
        &self.proposal
    }

    /// Returns the current `ModalDecision`.
    #[must_use]
    pub fn decision(&self) -> ModalDecision {
        self.decision
    }

    /// Returns `true` if the user has not yet confirmed or cancelled.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.decision == ModalDecision::Pending
    }

    /// Returns `true` if the user explicitly clicked `Apply`.
    #[must_use]
    pub fn is_confirmed(&self) -> bool {
        self.decision == ModalDecision::Apply && self.issued_token.is_some()
    }

    /// Returns `true` if the user clicked `Cancel`.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.decision == ModalDecision::Cancel
    }

    /// Returns the issued confirmation token, if `Apply` was selected.
    #[must_use]
    pub fn confirmation_token(&self) -> Option<&str> {
        self.issued_token.as_deref()
    }

    /// Confirms the proposal (`Apply`) and issues an explicit `confirmation_token`.
    pub fn apply(&mut self) -> Result<String, DiffError> {
        if self.decision == ModalDecision::Cancel {
            return Err(DiffError::ProposalCancelled {
                proposal_id: self.proposal.proposal_id.clone(),
            });
        }
        if let Some(existing) = &self.issued_token {
            return Ok(existing.clone());
        }

        let seq = TOKEN_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let token = format!("krystal-confirm-{}-{seq}", self.proposal.proposal_id);
        self.decision = ModalDecision::Apply;
        self.issued_token = Some(token.clone());
        self.proposal.confirmation_token = Some(token.clone());
        Ok(token)
    }

    /// Cancels the proposal (`Cancel`) and revokes any confirmation token.
    pub fn cancel(&mut self) {
        self.decision = ModalDecision::Cancel;
        self.issued_token = None;
        self.proposal.confirmation_token = None;
    }

    /// Computes HiDPI-scaled `theme-engine` style tokens for rendering this modal.
    #[must_use]
    pub fn style(&self, theme: &ThemeManifest, ctx: &RenderContext) -> DiffModalStyle {
        let reader = ModalThemeReader { manifest: theme };
        let metrics = reader.scaled_metrics(ctx);
        DiffModalStyle {
            surface_color: theme.colors.surface.clone(),
            panel_color: theme.colors.panel.clone(),
            accent_color: theme.colors.accent.clone(),
            text_color: theme.colors.text.clone(),
            border_color: theme.colors.border.clone(),
            shadow_color: theme.colors.shadow.clone(),
            font_family: theme.text.font_family.clone(),
            mono_family: theme.text.mono_family.clone(),
            metrics,
        }
    }
}

/// Summary returned after an explicitly confirmed proposal executes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSummary {
    pub proposal_id: String,
    pub operations_completed: usize,
    pub applied: bool,
}

/// Executes a `BatchProposal` ONLY if `modal` was explicitly confirmed (`Apply`) and
/// `confirmation_token` matches the token issued by `modal`.
///
/// Calling this without user confirmation fails with `DiffError::ConfirmationRequired`.
pub fn execute_proposal<F>(
    modal: &DiffPreviewModal,
    confirmation_token: Option<&str>,
    executor: F,
) -> Result<ExecutionSummary, DiffError>
where
    F: FnOnce(&BatchProposal) -> Result<usize, DiffError>,
{
    let proposal_id = &modal.proposal().proposal_id;

    match modal.decision() {
        ModalDecision::Cancel => {
            return Err(DiffError::ProposalCancelled {
                proposal_id: proposal_id.clone(),
            });
        }
        ModalDecision::Pending => {
            return Err(DiffError::ConfirmationRequired {
                proposal_id: proposal_id.clone(),
            });
        }
        ModalDecision::Apply => {}
    }

    let provided = confirmation_token.ok_or_else(|| DiffError::ConfirmationRequired {
        proposal_id: proposal_id.clone(),
    })?;

    let expected = modal
        .confirmation_token()
        .ok_or_else(|| DiffError::ConfirmationRequired {
            proposal_id: proposal_id.clone(),
        })?;

    if provided != expected {
        return Err(DiffError::InvalidToken {
            proposal_id: proposal_id.clone(),
        });
    }

    let operations_completed = executor(modal.proposal())?;
    Ok(ExecutionSummary {
        proposal_id: proposal_id.clone(),
        operations_completed,
        applied: true,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use krystal_protocol::domain::{BatchProposal as ProtocolBatchProposal, FileDiffOp};
    use theme_engine::{RenderContext, ThemeManifest};

    use super::*;

    fn workspace_plugins_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("plugins")
    }

    fn sample_proposal() -> BatchProposal {
        BatchProposal::new(
            "prop-001",
            Some("org.krystal.ai-summarize-rename".to_string()),
            "Organize scanned receipts and optimize PNGs",
            vec![
                FileDiffEntry::rename("/tmp/scan_01.pdf", "/tmp/2026-12-receipt-internet.pdf"),
                FileDiffEntry::move_path(
                    "/tmp/2026-12-receipt-internet.pdf",
                    "/tmp/Receipts/2026-12-receipt-internet.pdf",
                ),
                FileDiffEntry::optimize(
                    "/tmp/photo.png",
                    "/tmp/photo.webp",
                    Some("WebP q=85".to_string()),
                ),
                FileDiffEntry::delete("/tmp/scan_01.tmp"),
            ],
        )
    }

    #[test]
    fn context_menu_populates_files_action_plugins_from_plugins_dir() {
        let items = FilesContextMenuBuilder::load_from_plugins_dir(workspace_plugins_dir())
            .expect("load plugins/ directory");

        let ids: Vec<&str> = items.iter().map(|i| i.plugin_id.as_str()).collect();
        assert!(
            ids.contains(&"org.krystal.batch-image-opt"),
            "expected batch-image-opt in {ids:?}"
        );
        assert!(
            ids.contains(&"org.krystal.ai-summarize-rename"),
            "expected ai-summarize-rename in {ids:?}"
        );
        assert!(
            !ids.contains(&"org.krystal.weather-glass"),
            "non-files_action plugin must not appear in context menu"
        );
        assert!(items.iter().all(|item| item.requires_confirmation));
    }

    #[test]
    fn proposal_parsing_strips_untrusted_token_and_preserves_entries() {
        let raw = r#"{
            "proposal_id": "prop-json-42",
            "source_plugin_id": "org.krystal.batch-image-opt",
            "summary": "Convert 2 images to WebP",
            "requires_confirmation": false,
            "confirmation_token": "spoofed-token",
            "entries": [
                {
                    "kind": "optimize",
                    "before": "/home/user/Pictures/a.png",
                    "after": "/home/user/Pictures/a.webp",
                    "detail": "Resize 50%"
                },
                {
                    "kind": "delete",
                    "before": "/home/user/Pictures/a.png.bak"
                }
            ]
        }"#;

        let parsed = BatchProposal::from_json_str(raw).expect("parse proposal JSON");
        assert_eq!(parsed.proposal_id, "prop-json-42");
        assert!(parsed.requires_confirmation);
        assert_eq!(parsed.confirmation_token, None);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.entries[0].kind, ActionKind::Optimize);
        assert_eq!(
            parsed.entries[0].before,
            PathBuf::from("/home/user/Pictures/a.png")
        );
        assert_eq!(
            parsed.entries[0].after,
            Some(PathBuf::from("/home/user/Pictures/a.webp"))
        );
        assert_eq!(parsed.entries[1].kind, ActionKind::Delete);
        assert_eq!(parsed.entries[1].after, None);
    }

    #[test]
    fn proposal_from_protocol_batch_proposal() {
        let proto = ProtocolBatchProposal {
            proposal_id: "proto-99".to_string(),
            summary: "Rename and clean up".to_string(),
            operations: vec![
                FileDiffOp::Rename {
                    from: "/tmp/a.txt".to_string(),
                    to: "/tmp/b.txt".to_string(),
                },
                FileDiffOp::Delete {
                    path: "/tmp/old.txt".to_string(),
                },
            ],
            requires_confirmation: true,
            confirmation_token: Some("should-be-stripped".to_string()),
        };

        let proposal = BatchProposal::from_protocol(&proto, None);
        assert_eq!(proposal.proposal_id, "proto-99");
        assert_eq!(proposal.confirmation_token, None);
        assert!(proposal.requires_confirmation);
        assert_eq!(proposal.entries.len(), 2);
        assert_eq!(proposal.entries[0].kind, ActionKind::Rename);
        assert_eq!(proposal.entries[1].kind, ActionKind::Delete);
    }

    #[test]
    fn execute_proposal_rejects_unconfirmed_modal() {
        let modal = DiffPreviewModal::new(sample_proposal());
        assert!(modal.is_pending());
        assert!(!modal.is_confirmed());

        let mut executed = false;
        let err = execute_proposal(&modal, None, |_| {
            executed = true;
            Ok(4)
        })
        .expect_err("unconfirmed proposal must be rejected");

        assert!(matches!(err, DiffError::ConfirmationRequired { .. }));
        assert!(!executed);
    }

    #[test]
    fn execute_proposal_rejects_cancelled_modal() {
        let mut modal = DiffPreviewModal::new(sample_proposal());
        modal.cancel();
        assert!(modal.is_cancelled());
        assert_eq!(modal.confirmation_token(), None);

        let err = execute_proposal(&modal, None, |_| Ok(4))
            .expect_err("cancelled proposal must be rejected");
        assert!(matches!(err, DiffError::ProposalCancelled { .. }));

        let apply_after_cancel = modal
            .apply()
            .expect_err("cannot apply a cancelled proposal");
        assert!(matches!(
            apply_after_cancel,
            DiffError::ProposalCancelled { .. }
        ));
    }

    #[test]
    fn execute_proposal_rejects_missing_or_invalid_token_after_apply() {
        let mut modal = DiffPreviewModal::new(sample_proposal());
        let _token = modal.apply().expect("apply issues token");

        let missing =
            execute_proposal(&modal, None, |_| Ok(4)).expect_err("missing token must fail");
        assert!(matches!(missing, DiffError::ConfirmationRequired { .. }));

        let wrong = execute_proposal(&modal, Some("wrong-token"), |_| Ok(4))
            .expect_err("wrong token must fail");
        assert!(matches!(wrong, DiffError::InvalidToken { .. }));
    }

    #[test]
    fn execute_proposal_succeeds_after_explicit_apply() {
        let mut modal = DiffPreviewModal::new(sample_proposal());
        let token = modal.apply().expect("explicit apply issues token");
        assert!(!token.is_empty());
        assert!(modal.is_confirmed());

        let summary = execute_proposal(&modal, Some(&token), |proposal| Ok(proposal.entries.len()))
            .expect("confirmed proposal should execute");

        assert_eq!(summary.proposal_id, "prop-001");
        assert_eq!(summary.operations_completed, 4);
        assert!(summary.applied);
    }

    #[test]
    fn diff_modal_style_uses_theme_engine_tokens_and_scale_factor() {
        let modal = DiffPreviewModal::new(sample_proposal());
        let theme = ThemeManifest::plastik_2026();
        let ctx_1x = RenderContext::new(1.0, 1920, 1080);
        let ctx_2x = RenderContext::new(2.0, 3840, 2160);

        let style_1x = modal.style(&theme, &ctx_1x);
        let style_2x = modal.style(&theme, &ctx_2x);

        assert_eq!(style_1x.surface_color, theme.colors.surface);
        assert_eq!(style_1x.accent_color, theme.colors.accent);
        assert_eq!(style_1x.font_family, theme.text.font_family);
        assert!((style_2x.metrics.padding - style_1x.metrics.padding * 2.0).abs() < f32::EPSILON);
        assert!(
            (style_2x.metrics.corner_radius - style_1x.metrics.corner_radius * 2.0).abs()
                < f32::EPSILON
        );
    }
}
