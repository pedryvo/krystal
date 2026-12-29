//! `KRunnerAi` (`Alt+F2` / `Super+Space`) floating launcher, fast query router,
//! multi-action natural language MCP decomposer, and theme-aware layout engine.

use std::time::{Duration, Instant};

use krystal_protocol::mcp::ToolCall;
use plugin_host::PluginSlot;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use theme_engine::{
    BlurConfig, RenderContext, RenderRect, ScaledMetrics, TextHintingMode, ThemeManifest,
};
use thiserror::Error;

/// Default logical width of the floating `KRunnerAi` launcher before `scale_factor` is applied.
const DEFAULT_LOGICAL_WIDTH: f32 = 640.0;
/// Maximum number of visible result rows in the launcher dropdown.
const MAX_VISIBLE_RESULTS: usize = 8;

/// Errors returned by [`KRunnerAi`] routing and layout operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum KRunnerError {
    /// The user submitted an empty or whitespace-only query.
    #[error("query cannot be empty")]
    EmptyQuery,
    /// The query could not be classified into a command, plugin, or MCP action plan.
    #[error("could not classify query: {0}")]
    UnrecognizedQuery(String),
    /// A natural-language prompt did not yield any executable MCP tool calls.
    #[error("no actionable MCP tool calls extracted from prompt: {0}")]
    NoActionsExtracted(String),
}

/// Metadata for an installed `.desktop` application entry searchable by `KRunnerAi`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopAppEntry {
    pub id: String,
    pub name: String,
    pub exec: String,
    pub icon: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub desktop_file: Option<String>,
}

impl DesktopAppEntry {
    /// Creates a new [`DesktopAppEntry`].
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        exec: impl Into<String>,
        icon: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            exec: exec.into(),
            icon: icon.into(),
            keywords: Vec::new(),
            desktop_file: None,
        }
    }

    /// Attaches searchable keywords to this `.desktop` entry.
    #[must_use]
    pub fn with_keywords(mut self, keywords: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.keywords = keywords.into_iter().map(Into::into).collect();
        self
    }

    /// Attaches the source `.desktop` file path.
    #[must_use]
    pub fn with_desktop_file(mut self, path: impl Into<String>) -> Self {
        self.desktop_file = Some(path.into());
        self
    }

    /// Computes a deterministic match score for `query_lower` (`None` if no match).
    fn match_score(&self, query_lower: &str) -> Option<u32> {
        let exec_lower = self.exec.to_ascii_lowercase();
        let name_lower = self.name.to_ascii_lowercase();
        let id_lower = self.id.to_ascii_lowercase();

        if exec_lower == query_lower || name_lower == query_lower || id_lower == query_lower {
            return Some(100);
        }
        if exec_lower.starts_with(query_lower) || name_lower.starts_with(query_lower) {
            return Some(85);
        }
        if self
            .keywords
            .iter()
            .any(|kw| kw.to_ascii_lowercase() == query_lower)
        {
            return Some(75);
        }
        if exec_lower.contains(query_lower)
            || name_lower.contains(query_lower)
            || self
                .keywords
                .iter()
                .any(|kw| kw.to_ascii_lowercase().contains(query_lower))
        {
            return Some(60);
        }
        None
    }
}

/// Registered `PluginSlot::KRunnerProvider` plugin metadata used by the fast router.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KRunnerPluginProvider {
    pub plugin_id: String,
    pub slot: PluginSlot,
    pub name: String,
    pub prefixes: Vec<String>,
    pub keywords: Vec<String>,
}

impl KRunnerPluginProvider {
    /// Creates a new [`KRunnerPluginProvider`] bound to [`PluginSlot::KRunnerProvider`].
    pub fn new(
        plugin_id: impl Into<String>,
        name: impl Into<String>,
        prefixes: impl IntoIterator<Item = impl Into<String>>,
        keywords: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            slot: PluginSlot::KRunnerProvider,
            name: name.into(),
            prefixes: prefixes.into_iter().map(Into::into).collect(),
            keywords: keywords.into_iter().map(Into::into).collect(),
        }
    }
}

/// Classification result produced by [`KRunnerAi::route`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum QueryRoute {
    /// Direct command or `.desktop` application launch (`firefox`, `konsole`, etc.).
    DirectCommand {
        command: String,
        args: Vec<String>,
        app: Option<DesktopAppEntry>,
        confidence: f32,
    },
    /// Query routed to a `PluginSlot::KRunnerProvider` plugin (`calc-convert`, `quick-notes`, `system-toggle`).
    PluginQuery {
        plugin_id: String,
        slot: PluginSlot,
        action: String,
        query: String,
        payload: Value,
    },
    /// Natural-language prompt decomposed into ordered MCP [`ToolCall`]s.
    NaturalLanguagePlan {
        original_prompt: String,
        tool_calls: Vec<ToolCall>,
        requires_confirmation: bool,
    },
}

/// Routed query wrapper including measured routing latency.
#[derive(Debug, Clone, PartialEq)]
pub struct RoutedQuery {
    pub route: QueryRoute,
    pub routing_time: Duration,
}

/// Theme-sourced color tokens for rendering `KRunnerAi` with zero hardcoded colors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KRunnerColorTokens {
    pub surface: String,
    pub panel: String,
    pub accent: String,
    pub text: String,
    pub border: String,
    pub highlight: String,
    pub shadow: String,
}

/// Theme-sourced typography tokens for `KRunnerAi` (zero hardcoded fonts).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KRunnerTypography {
    pub font_family: String,
    pub mono_family: String,
    pub base_font_px: f32,
    pub input_font_px: f32,
    pub hinting_mode: TextHintingMode,
}

/// Physical-pixel layout and visual style for `KRunnerAi`, derived exclusively from
/// [`theme_engine::ThemeManifest`] and [`theme_engine::RenderContext`].
#[derive(Debug, Clone, PartialEq)]
pub struct KRunnerLayout {
    pub scale_factor: f32,
    pub window_rect: RenderRect,
    pub input_rect: RenderRect,
    pub results_rect: Option<RenderRect>,
    pub row_height_px: u32,
    pub icon_size_px: u32,
    pub padding_px: u32,
    pub corner_radius_px: f32,
    pub border_width_px: f32,
    pub colors: KRunnerColorTokens,
    pub typography: KRunnerTypography,
    pub blur: BlurConfig,
}

/// Fast, theme-aware AI launcher (`Alt+F2` / `Super+Space`) for `krystal`.
#[derive(Debug, Clone)]
pub struct KRunnerAi {
    apps: Vec<DesktopAppEntry>,
    plugins: Vec<KRunnerPluginProvider>,
    manifest: ThemeManifest,
}

impl KRunnerAi {
    /// Creates a [`KRunnerAi`] instance pre-populated with default desktop apps and
    /// `PluginSlot::KRunnerProvider` plugins (`calc-convert`, `quick-notes`, `system-toggle`).
    pub fn with_defaults(manifest: ThemeManifest) -> Self {
        Self {
            apps: default_desktop_apps(),
            plugins: default_krunner_plugins(),
            manifest,
        }
    }

    /// Creates a [`KRunnerAi`] instance with custom app and plugin registries.
    pub fn new(
        manifest: ThemeManifest,
        apps: Vec<DesktopAppEntry>,
        plugins: Vec<KRunnerPluginProvider>,
    ) -> Self {
        Self {
            apps,
            plugins,
            manifest,
        }
    }

    /// Updates the active [`ThemeManifest`] on live theme reload.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.manifest = manifest;
    }

    /// Returns the active [`ThemeManifest`].
    #[must_use]
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Registers an additional `.desktop` application entry.
    pub fn register_app(&mut self, app: DesktopAppEntry) {
        self.apps.push(app);
    }

    /// Registers an additional `PluginSlot::KRunnerProvider` plugin.
    pub fn register_plugin(&mut self, plugin: KRunnerPluginProvider) {
        self.plugins.push(plugin);
    }

    /// Classifies `raw_query` in `< 50ms` into:
    /// 1. `PluginSlot::KRunnerProvider` plugin query (`calc-convert`, `quick-notes`, `system-toggle`)
    /// 2. Direct command / `.desktop` app match (`firefox`, `konsole`, etc.)
    /// 3. Multi-action natural language prompt decomposed into ordered MCP [`ToolCall`]s.
    pub fn route(&self, raw_query: &str) -> Result<RoutedQuery, KRunnerError> {
        let start = Instant::now();
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Err(KRunnerError::EmptyQuery);
        }

        // 1. Explicit command shell prefixes (`$ cmd`, `> cmd`, `run: cmd`).
        if let Some(route) = self.try_explicit_command(trimmed) {
            return Ok(RoutedQuery {
                route,
                routing_time: start.elapsed(),
            });
        }

        // 2. PluginSlot::KRunnerProvider routing (`calc-convert`, `quick-notes`, `system-toggle`).
        if let Some(route) = self.try_plugin_route(trimmed) {
            return Ok(RoutedQuery {
                route,
                routing_time: start.elapsed(),
            });
        }

        // 3. Multi-clause or natural-language action decomposition into MCP ToolCalls.
        if looks_like_natural_language(trimmed) {
            let tool_calls = decompose_natural_language(trimmed);
            if !tool_calls.is_empty() {
                let requires_confirmation = tool_calls
                    .iter()
                    .any(|call| call.name.starts_with("app_files.batch."));
                return Ok(RoutedQuery {
                    route: QueryRoute::NaturalLanguagePlan {
                        original_prompt: trimmed.to_string(),
                        tool_calls,
                        requires_confirmation,
                    },
                    routing_time: start.elapsed(),
                });
            }
        }

        // 4. Direct `.desktop` application match (e.g., `firefox`, `konsole`, `firefox https://...`).
        if let Some(route) = self.try_desktop_app_match(trimmed) {
            return Ok(RoutedQuery {
                route,
                routing_time: start.elapsed(),
            });
        }

        // 5. Fallback: try natural-language decomposition even for short imperative phrases.
        let tool_calls = decompose_natural_language(trimmed);
        if !tool_calls.is_empty() {
            let requires_confirmation = tool_calls
                .iter()
                .any(|call| call.name.starts_with("app_files.batch."));
            return Ok(RoutedQuery {
                route: QueryRoute::NaturalLanguagePlan {
                    original_prompt: trimmed.to_string(),
                    tool_calls,
                    requires_confirmation,
                },
                routing_time: start.elapsed(),
            });
        }

        Err(KRunnerError::UnrecognizedQuery(trimmed.to_string()))
    }

    /// Computes physical-pixel [`KRunnerLayout`] using [`ThemeManifest`] and [`RenderContext`].
    ///
    /// Zero colors, radii, fonts, or spacings are hardcoded; all values derive from `manifest`
    /// and are scaled by `ctx.scale_factor`.
    #[must_use]
    pub fn compute_layout(&self, ctx: &RenderContext, result_count: usize) -> KRunnerLayout {
        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let padding_px = metrics.padding.round().max(1.0) as u32;
        let icon_size_px = metrics.icon_medium.round().max(1.0) as u32;
        let input_height_px = (metrics.panel_height + metrics.padding).round().max(1.0) as u32;
        let row_height_px = (metrics.icon_medium + metrics.padding * 2.0)
            .max(metrics.titlebar_height)
            .round()
            .max(1.0) as u32;

        let visible_rows = result_count.min(MAX_VISIBLE_RESULTS) as u32;
        let results_height_px = if visible_rows > 0 {
            visible_rows * row_height_px + padding_px
        } else {
            0
        };

        let target_width_px = ctx.scale_px_rounded(DEFAULT_LOGICAL_WIDTH);
        let max_width_px = ctx.physical_width.saturating_sub(padding_px * 2).max(1);
        let window_width = target_width_px.min(max_width_px);

        let total_height = padding_px * 2
            + input_height_px
            + if visible_rows > 0 {
                padding_px + results_height_px
            } else {
                0
            };

        let x = ((ctx.physical_width.saturating_sub(window_width)) / 2) as i32;
        let top_anchor = (ctx.physical_height / 5) as i32;
        let max_y = ctx.physical_height.saturating_sub(total_height) as i32;
        let y = top_anchor.min(max_y.max(0));

        let inner_width = window_width.saturating_sub(padding_px * 2).max(1);
        let input_rect = RenderRect {
            x: x + padding_px as i32,
            y: y + padding_px as i32,
            width: inner_width,
            height: input_height_px,
        };

        let results_rect = if visible_rows > 0 {
            Some(RenderRect {
                x: input_rect.x,
                y: input_rect.y + input_height_px as i32 + padding_px as i32,
                width: inner_width,
                height: results_height_px,
            })
        } else {
            None
        };

        KRunnerLayout {
            scale_factor: ctx.scale_factor,
            window_rect: RenderRect {
                x,
                y,
                width: window_width,
                height: total_height,
            },
            input_rect,
            results_rect,
            row_height_px,
            icon_size_px,
            padding_px,
            corner_radius_px: metrics.corner_radius,
            border_width_px: metrics.border_width,
            colors: KRunnerColorTokens {
                surface: self.manifest.colors.surface.clone(),
                panel: self.manifest.colors.panel.clone(),
                accent: self.manifest.colors.accent.clone(),
                text: self.manifest.colors.text.clone(),
                border: self.manifest.colors.border.clone(),
                highlight: self.manifest.colors.highlight.clone(),
                shadow: self.manifest.colors.shadow.clone(),
            },
            typography: KRunnerTypography {
                font_family: self.manifest.text.font_family.clone(),
                mono_family: self.manifest.text.mono_family.clone(),
                base_font_px: metrics.base_font_px,
                input_font_px: (metrics.base_font_px * 1.15),
                hinting_mode: self.manifest.text.hinting_mode,
            },
            blur: self.manifest.blur,
        }
    }

    fn try_explicit_command(&self, trimmed: &str) -> Option<QueryRoute> {
        let cmd_str = trimmed
            .strip_prefix('$')
            .or_else(|| trimmed.strip_prefix('>'))
            .or_else(|| {
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("run:") {
                    Some(&trimmed[4..])
                } else {
                    None
                }
            })?
            .trim();

        if cmd_str.is_empty() {
            return None;
        }

        let mut parts = cmd_str.split_whitespace();
        let command = parts.next()?.to_string();
        let args: Vec<String> = parts.map(ToString::to_string).collect();
        let matched_app = self.find_best_app(&command.to_ascii_lowercase());

        Some(QueryRoute::DirectCommand {
            command,
            args,
            app: matched_app,
            confidence: 0.98,
        })
    }

    fn try_plugin_route(&self, trimmed: &str) -> Option<QueryRoute> {
        let lower = trimmed.to_ascii_lowercase();

        // 1. Check `quick-notes` prefixes (`nota:`, `note:`, `anotar:`).
        if let Some(provider) = self.find_plugin("quick-notes") {
            for prefix in &provider.prefixes {
                if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
                    let note_text = rest.trim();
                    return Some(QueryRoute::PluginQuery {
                        plugin_id: provider.plugin_id.clone(),
                        slot: provider.slot,
                        action: "create_note".to_string(),
                        query: note_text.to_string(),
                        payload: json!({ "text": note_text }),
                    });
                }
            }
        }

        // 2. Check `calc-convert` prefixes (`=`, `calc:`, `convert:`) or math/unit patterns.
        if let Some(provider) = self.find_plugin("calc-convert") {
            for prefix in &provider.prefixes {
                if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
                    let expr = rest.trim();
                    let action = if looks_like_conversion(expr) {
                        "convert"
                    } else {
                        "evaluate"
                    };
                    return Some(QueryRoute::PluginQuery {
                        plugin_id: provider.plugin_id.clone(),
                        slot: provider.slot,
                        action: action.to_string(),
                        query: expr.to_string(),
                        payload: json!({ "expression": expr }),
                    });
                }
            }

            if looks_like_math_expression(&lower) || looks_like_conversion(&lower) {
                let action = if looks_like_conversion(&lower) {
                    "convert"
                } else {
                    "evaluate"
                };
                return Some(QueryRoute::PluginQuery {
                    plugin_id: provider.plugin_id.clone(),
                    slot: provider.slot,
                    action: action.to_string(),
                    query: trimmed.to_string(),
                    payload: json!({ "expression": trimmed }),
                });
            }
        }

        // 3. Check `system-toggle` prefixes (`toggle:`, `sys:`) or exact toggle keywords.
        if let Some(provider) = self.find_plugin("system-toggle") {
            for prefix in &provider.prefixes {
                if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
                    let target = rest.trim();
                    return Some(QueryRoute::PluginQuery {
                        plugin_id: provider.plugin_id.clone(),
                        slot: provider.slot,
                        action: "toggle".to_string(),
                        query: target.to_string(),
                        payload: json!({ "target": normalize_toggle_target(target) }),
                    });
                }
            }

            if provider
                .keywords
                .iter()
                .any(|kw| lower == kw.to_ascii_lowercase())
            {
                return Some(QueryRoute::PluginQuery {
                    plugin_id: provider.plugin_id.clone(),
                    slot: provider.slot,
                    action: "toggle".to_string(),
                    query: trimmed.to_string(),
                    payload: json!({ "target": normalize_toggle_target(&lower) }),
                });
            }
        }

        None
    }

    fn try_desktop_app_match(&self, trimmed: &str) -> Option<QueryRoute> {
        let mut parts = trimmed.split_whitespace();
        let head = parts.next()?.to_ascii_lowercase();
        let args: Vec<String> = parts.map(ToString::to_string).collect();

        // Only treat multi-word queries as app launches if the first token is an exact app match.
        let app = if args.is_empty() {
            self.find_best_app(&head)?
        } else {
            self.apps
                .iter()
                .find(|a| {
                    a.exec.to_ascii_lowercase() == head || a.name.to_ascii_lowercase() == head
                })
                .cloned()?
        };

        let confidence = app.match_score(&head).unwrap_or(60) as f32 / 100.0;
        Some(QueryRoute::DirectCommand {
            command: app.exec.clone(),
            args,
            app: Some(app),
            confidence,
        })
    }

    fn find_best_app(&self, query_lower: &str) -> Option<DesktopAppEntry> {
        self.apps
            .iter()
            .filter_map(|app| app.match_score(query_lower).map(|score| (score, app)))
            .max_by_key(|(score, _)| *score)
            .map(|(_, app)| app.clone())
    }

    fn find_plugin(&self, plugin_id: &str) -> Option<&KRunnerPluginProvider> {
        self.plugins.iter().find(|p| p.plugin_id == plugin_id)
    }
}

/// Strips `prefix` case-insensitively from `input`, returning the remaining slice.
fn strip_prefix_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let input_lower = input.to_ascii_lowercase();
    let prefix_lower = prefix.to_ascii_lowercase();
    if input_lower.starts_with(&prefix_lower) {
        Some(&input[prefix.len()..])
    } else {
        None
    }
}

fn looks_like_math_expression(lower: &str) -> bool {
    let has_digit = lower.chars().any(|c| c.is_ascii_digit());
    let has_op = lower
        .chars()
        .any(|c| matches!(c, '+' | '-' | '*' | '/' | '^' | '%'));
    let only_math_chars = lower.chars().all(|c| {
        c.is_ascii_digit() || matches!(c, '+' | '-' | '*' | '/' | '^' | '%' | '.' | '(' | ')' | ' ')
    });
    has_digit && has_op && only_math_chars
}

fn looks_like_conversion(lower: &str) -> bool {
    let has_digit = lower.chars().any(|c| c.is_ascii_digit());
    if !has_digit {
        return false;
    }
    let has_connector = lower.contains(" to ")
        || lower.contains(" in ")
        || lower.contains(" para ")
        || lower.contains(" em ");
    let units = [
        "usd", "brl", "eur", "gbp", "km", "m", "cm", "mm", "mi", "kg", "g", "lb", "mb", "gb", "tb",
        "c", "f", "k",
    ];
    has_connector
        && units.iter().any(|u| {
            lower
                .split_whitespace()
                .any(|tok| tok.trim_end_matches(|c: char| !c.is_ascii_alphanumeric()) == *u)
        })
}

fn normalize_toggle_target(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wifi" | "wi-fi" => "wifi".to_string(),
        "bluetooth" | "bt" => "bluetooth".to_string(),
        "night light" | "luz noturna" => "night_light".to_string(),
        "dark mode" | "modo escuro" => "dark_mode".to_string(),
        "dnd" | "não perturbe" | "nao perturbe" | "do not disturb" => "do_not_disturb".to_string(),
        "blur" => "compositor_blur".to_string(),
        "mute" | "mudo" => "audio_mute".to_string(),
        other => other.replace(' ', "_"),
    }
}

fn looks_like_natural_language(trimmed: &str) -> bool {
    let lower = trimmed.to_ascii_lowercase();
    let word_count = trimmed.split_whitespace().count();
    if word_count >= 3 {
        return true;
    }
    let nl_markers = [
        "diminui",
        "aumenta",
        "volume",
        "troca",
        "tema",
        "abre",
        "abrir",
        "open",
        "switch",
        "set ",
        "play ",
        "toca ",
        "notifica",
        "workspace",
        "screenshot",
        "apaga",
        "deleta",
    ];
    nl_markers.iter().any(|m| lower.contains(m))
}

/// Decomposes a single- or multi-action natural-language prompt into ordered MCP [`ToolCall`]s.
fn decompose_natural_language(prompt: &str) -> Vec<ToolCall> {
    let clauses = split_clauses(prompt);
    let mut calls = Vec::new();

    for clause in clauses {
        let trimmed = clause.trim();
        if trimmed.is_empty() {
            continue;
        }
        let call_id = format!("krunner_call_{}", calls.len() + 1);
        if let Some(call) = parse_clause_to_tool_call(&call_id, trimmed) {
            calls.push(call);
        }
    }

    calls
}

/// Splits a prompt on `,`, `;`, ` e `, ` and `, ` then `, ` depois ` while preserving order.
fn split_clauses(prompt: &str) -> Vec<String> {
    let mut result = Vec::new();
    for segment in prompt.split([',', ';']) {
        let mut current = String::new();
        let tokens: Vec<&str> = segment.split_whitespace().collect();
        let mut idx = 0;
        while idx < tokens.len() {
            let tok_lower = tokens[idx].to_ascii_lowercase();
            let is_conjunction = matches!(tok_lower.as_str(), "e" | "and" | "then" | "depois");
            if is_conjunction && !current.trim().is_empty() && idx + 1 < tokens.len() {
                result.push(current.trim().to_string());
                current.clear();
            } else {
                if !current.is_empty() {
                    current.push(' ');
                }
                current.push_str(tokens[idx]);
            }
            idx += 1;
        }
        if !current.trim().is_empty() {
            result.push(current.trim().to_string());
        }
    }
    result
}

fn parse_clause_to_tool_call(call_id: &str, clause: &str) -> Option<ToolCall> {
    let lower = clause.to_ascii_lowercase();

    // 1. Volume / audio control
    if lower.contains("volume") || lower.contains("som") || lower.contains("audio") {
        if lower.contains("mudo") || lower.contains("mute") {
            return Some(ToolCall::new(
                call_id,
                "system.audio.set_mute",
                json!({ "muted": true }),
            ));
        }
        if let Some(level) = extract_first_percentage_or_int(&lower) {
            let clamped = level.min(100);
            return Some(ToolCall::new(
                call_id,
                "system.audio.set_volume",
                json!({ "level": clamped }),
            ));
        }
    }

    // 2. Theme switch (`theme_engine.theme.set`)
    if (lower.contains("tema") || lower.contains("theme"))
        && let Some(theme_id) = extract_theme_id(&lower)
    {
        return Some(ToolCall::new(
            call_id,
            "theme_engine.theme.set",
            json!({ "theme_id": theme_id, "sync_external": true }),
        ));
    }

    // 3. Destructive / batch filesystem proposal (`app_files.batch.propose` - AGENTS.md Rule #4)
    if lower.contains("apaga")
        || lower.contains("deleta")
        || lower.contains("delete")
        || lower.contains("remove")
        || lower.contains("renomeia")
        || lower.contains("rename")
    {
        let root_path = extract_known_folder_path(&lower).unwrap_or_else(|| "~".to_string());
        let op = if lower.contains("renomeia") || lower.contains("rename") {
            "rename"
        } else {
            "delete"
        };
        return Some(ToolCall::new(
            call_id,
            "app_files.batch.propose",
            json!({
                "root_path": root_path,
                "summary": clause,
                "operations": [{ "op": op, "path": root_path }]
            }),
        ));
    }

    // 4. Open folder / path in `app-files` (`app_files.path.open`)
    if (lower.contains("pasta")
        || lower.contains("folder")
        || lower.contains("diretório")
        || lower.contains("diretorio")
        || lower.contains("directory")
        || lower.contains("~/")
        || lower.contains('/'))
        && let Some(path) = extract_known_folder_path(&lower)
    {
        return Some(ToolCall::new(
            call_id,
            "app_files.path.open",
            json!({ "path": path, "new_tab": false }),
        ));
    }

    // 5. Music playback (`app_amarok.playback.control` / `app_amarok.playlist.queue_mood`)
    if lower.contains("toca")
        || lower.contains("play")
        || lower.contains("kadenza")
        || lower.contains("amarok")
    {
        let action = if lower.contains("pause") || lower.contains("pausa") {
            "pause"
        } else if lower.contains("next") || lower.contains("próxima") || lower.contains("proxima")
        {
            "next"
        } else {
            "play"
        };
        return Some(ToolCall::new(
            call_id,
            "app_amarok.playback.control",
            json!({ "action": action }),
        ));
    }

    // 6. Workspace switch (`compositor.workspace.switch`)
    if (lower.contains("workspace")
        || lower.contains("área de trabalho")
        || lower.contains("area de trabalho"))
        && let Some(ws) = extract_first_percentage_or_int(&lower)
    {
        return Some(ToolCall::new(
            call_id,
            "compositor.workspace.switch",
            json!({ "workspace": ws.max(1) }),
        ));
    }

    // 7. Screenshot (`compositor.screenshot.capture`)
    if lower.contains("screenshot") || lower.contains("print") || lower.contains("captura") {
        let mode = if lower.contains("window") || lower.contains("janela") {
            "window"
        } else if lower.contains("area") || lower.contains("área") || lower.contains("região") {
            "area"
        } else {
            "full"
        };
        return Some(ToolCall::new(
            call_id,
            "compositor.screenshot.capture",
            json!({ "mode": mode, "copy_to_clipboard": true }),
        ));
    }

    // 8. Blur toggle (`compositor.blur.set`)
    if lower.contains("blur") || lower.contains("desfoque") {
        let enabled =
            !(lower.contains("desliga") || lower.contains("disable") || lower.contains("off"));
        return Some(ToolCall::new(
            call_id,
            "compositor.blur.set",
            json!({ "enabled": enabled }),
        ));
    }

    None
}

fn extract_first_percentage_or_int(lower: &str) -> Option<u32> {
    for token in lower.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit());
        if !cleaned.is_empty()
            && let Ok(val) = cleaned.parse::<u32>()
        {
            return Some(val);
        }
    }
    None
}

fn extract_theme_id(lower: &str) -> Option<String> {
    if lower.contains("frutiger") {
        Some("frutiger-aero".to_string())
    } else if lower.contains("plastik") {
        Some("plastik-2026".to_string())
    } else if lower.contains("liquid") || lower.contains("glass") {
        Some("liquid-glass".to_string())
    } else if lower.contains("aqua") || lower.contains("fruit") {
        Some("aqua-fruit-2000".to_string())
    } else {
        None
    }
}

fn extract_known_folder_path(lower: &str) -> Option<String> {
    for token in lower.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '"' | '\''));
        if cleaned.starts_with("~/") || cleaned.starts_with('/') {
            return Some(cleaned.to_string());
        }
    }
    if lower.contains("música") || lower.contains("musica") || lower.contains("music") {
        Some("~/Music".to_string())
    } else if lower.contains("download") {
        Some("~/Downloads".to_string())
    } else if lower.contains("documento") || lower.contains("document") {
        Some("~/Documents".to_string())
    } else if lower.contains("imagem") || lower.contains("imagens") || lower.contains("picture") {
        Some("~/Pictures".to_string())
    } else if lower.contains("vídeo") || lower.contains("video") {
        Some("~/Videos".to_string())
    } else if lower.contains("home") || lower.contains("pessoal") {
        Some("~".to_string())
    } else {
        None
    }
}

fn default_desktop_apps() -> Vec<DesktopAppEntry> {
    vec![
        DesktopAppEntry::new("org.mozilla.firefox", "Firefox", "firefox", "firefox")
            .with_keywords(["browser", "web", "navegador"])
            .with_desktop_file("/usr/share/applications/firefox.desktop"),
        DesktopAppEntry::new(
            "org.kde.konsole",
            "Konsole",
            "konsole",
            "utilities-terminal",
        )
        .with_keywords(["terminal", "shell", "bash", "zsh"])
        .with_desktop_file("/usr/share/applications/org.kde.konsole.desktop"),
        DesktopAppEntry::new("org.krystal.krate", "Krate", "krate", "system-file-manager")
            .with_keywords(["krate", "arquivos", "files", "file-manager", "konqueror"])
            .with_desktop_file("/usr/share/applications/org.krystal.krate.desktop"),
        DesktopAppEntry::new("org.krystal.kadenza", "Kadenza", "kadenza", "amarok")
            .with_keywords(["kadenza", "music", "música", "player", "audio", "amarok"])
            .with_desktop_file("/usr/share/applications/org.krystal.kadenza.desktop"),
    ]
}

fn default_krunner_plugins() -> Vec<KRunnerPluginProvider> {
    vec![
        KRunnerPluginProvider::new(
            "calc-convert",
            "Calculator & Unit Converter",
            ["=", "calc:", "convert:"],
            ["math", "currency", "units", "converter"],
        ),
        KRunnerPluginProvider::new(
            "quick-notes",
            "Quick Notes",
            ["nota:", "note:", "anotar:"],
            ["memo", "scratchpad", "note"],
        ),
        KRunnerPluginProvider::new(
            "system-toggle",
            "System Toggles",
            ["toggle:", "sys:"],
            [
                "wifi",
                "wi-fi",
                "bluetooth",
                "night light",
                "luz noturna",
                "dark mode",
                "modo escuro",
                "dnd",
                "mute",
                "blur",
            ],
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_latency_is_under_50ms() {
        let krunner = KRunnerAi::with_defaults(ThemeManifest::plastik_2026());
        let queries = [
            "firefox",
            "konsole",
            "= 42 * 12",
            "100 usd to brl",
            "nota: revisar PR do compositor",
            "toggle: wifi",
            "diminui o volume pra 30%, troca pro tema Frutiger Aero e abre minha pasta de músicas",
        ];

        for query in queries {
            let routed = krunner.route(query).expect("query should route");
            assert!(
                routed.routing_time < Duration::from_millis(50),
                "query `{query}` took {:?} (>= 50ms)",
                routed.routing_time
            );
        }
    }

    #[test]
    fn classifies_direct_command_and_desktop_app_matches() {
        let krunner = KRunnerAi::with_defaults(ThemeManifest::plastik_2026());

        let firefox = krunner.route("firefox").expect("route firefox");
        match firefox.route {
            QueryRoute::DirectCommand {
                command,
                args,
                app,
                confidence,
            } => {
                assert_eq!(command, "firefox");
                assert!(args.is_empty());
                assert_eq!(
                    app.as_ref().map(|a| a.id.as_str()),
                    Some("org.mozilla.firefox")
                );
                assert!(confidence >= 0.9);
            }
            other => panic!("expected DirectCommand, got {other:?}"),
        }

        let konsole_with_args = krunner
            .route("konsole -e htop")
            .expect("route konsole with args");
        match konsole_with_args.route {
            QueryRoute::DirectCommand {
                command, args, app, ..
            } => {
                assert_eq!(command, "konsole");
                assert_eq!(args, vec!["-e".to_string(), "htop".to_string()]);
                assert_eq!(app.as_ref().map(|a| a.id.as_str()), Some("org.kde.konsole"));
            }
            other => panic!("expected DirectCommand, got {other:?}"),
        }
    }

    #[test]
    fn routes_krunner_provider_plugins_calc_notes_and_toggle() {
        let krunner = KRunnerAi::with_defaults(ThemeManifest::plastik_2026());

        let calc = krunner.route("= 2 + 2 * 5").expect("route calc");
        match calc.route {
            QueryRoute::PluginQuery {
                plugin_id,
                slot,
                action,
                query,
                ..
            } => {
                assert_eq!(plugin_id, "calc-convert");
                assert_eq!(slot, PluginSlot::KRunnerProvider);
                assert_eq!(action, "evaluate");
                assert_eq!(query, "2 + 2 * 5");
            }
            other => panic!("expected PluginQuery for calc, got {other:?}"),
        }

        let convert = krunner.route("100 usd to brl").expect("route unit convert");
        match convert.route {
            QueryRoute::PluginQuery {
                plugin_id,
                slot,
                action,
                ..
            } => {
                assert_eq!(plugin_id, "calc-convert");
                assert_eq!(slot, PluginSlot::KRunnerProvider);
                assert_eq!(action, "convert");
            }
            other => panic!("expected PluginQuery for convert, got {other:?}"),
        }

        let note = krunner
            .route("nota: comprar café e pão")
            .expect("route quick-notes");
        match note.route {
            QueryRoute::PluginQuery {
                plugin_id,
                slot,
                action,
                query,
                payload,
            } => {
                assert_eq!(plugin_id, "quick-notes");
                assert_eq!(slot, PluginSlot::KRunnerProvider);
                assert_eq!(action, "create_note");
                assert_eq!(query, "comprar café e pão");
                assert_eq!(payload["text"], "comprar café e pão");
            }
            other => panic!("expected PluginQuery for quick-notes, got {other:?}"),
        }

        let toggle = krunner.route("wifi").expect("route system-toggle");
        match toggle.route {
            QueryRoute::PluginQuery {
                plugin_id,
                slot,
                action,
                payload,
                ..
            } => {
                assert_eq!(plugin_id, "system-toggle");
                assert_eq!(slot, PluginSlot::KRunnerProvider);
                assert_eq!(action, "toggle");
                assert_eq!(payload["target"], "wifi");
            }
            other => panic!("expected PluginQuery for system-toggle, got {other:?}"),
        }
    }

    #[test]
    fn decomposes_multi_action_natural_language_into_ordered_mcp_tool_calls() {
        let krunner = KRunnerAi::with_defaults(ThemeManifest::plastik_2026());
        let prompt =
            "diminui o volume pra 30%, troca pro tema Frutiger Aero e abre minha pasta de músicas";

        let routed = krunner.route(prompt).expect("route multi-action prompt");
        match routed.route {
            QueryRoute::NaturalLanguagePlan {
                original_prompt,
                tool_calls,
                requires_confirmation,
            } => {
                assert_eq!(original_prompt, prompt);
                assert!(!requires_confirmation);
                assert_eq!(tool_calls.len(), 3);

                assert_eq!(tool_calls[0].name, "system.audio.set_volume");
                assert_eq!(tool_calls[0].arguments["level"], 30);

                assert_eq!(tool_calls[1].name, "theme_engine.theme.set");
                assert_eq!(tool_calls[1].arguments["theme_id"], "frutiger-aero");
                assert_eq!(tool_calls[1].arguments["sync_external"], true);

                assert_eq!(tool_calls[2].name, "app_files.path.open");
                assert_eq!(tool_calls[2].arguments["path"], "~/Music");
            }
            other => panic!("expected NaturalLanguagePlan, got {other:?}"),
        }
    }

    #[test]
    fn destructive_file_prompt_requires_diff_confirmation_proposal() {
        let krunner = KRunnerAi::with_defaults(ThemeManifest::plastik_2026());
        let routed = krunner
            .route("apaga os arquivos temporários da pasta downloads")
            .expect("route destructive prompt");

        match routed.route {
            QueryRoute::NaturalLanguagePlan {
                tool_calls,
                requires_confirmation,
                ..
            } => {
                assert!(requires_confirmation);
                assert_eq!(tool_calls.len(), 1);
                assert_eq!(tool_calls[0].name, "app_files.batch.propose");
                assert_eq!(tool_calls[0].arguments["root_path"], "~/Downloads");
            }
            other => panic!("expected NaturalLanguagePlan, got {other:?}"),
        }
    }

    #[test]
    fn layout_sources_all_tokens_from_theme_manifest_and_scales_with_dpi() {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.colors.surface = "#102030".to_string();
        manifest.colors.accent = "#00AABB".to_string();
        manifest.text.font_family = "Liberation Sans".to_string();
        manifest.text.mono_family = "Fira Code".to_string();

        let krunner = KRunnerAi::with_defaults(manifest.clone());
        let ctx_1x = RenderContext::new(1.0, 1920, 1080);
        let ctx_2x = RenderContext::new(2.0, 3840, 2160);

        let layout_1x = krunner.compute_layout(&ctx_1x, 4);
        let layout_2x = krunner.compute_layout(&ctx_2x, 4);

        assert_eq!(layout_1x.colors.surface, manifest.colors.surface);
        assert_eq!(layout_1x.colors.accent, manifest.colors.accent);
        assert_eq!(layout_1x.typography.font_family, "Liberation Sans");
        assert_eq!(layout_1x.typography.mono_family, "Fira Code");

        assert_eq!(layout_2x.window_rect.width, layout_1x.window_rect.width * 2);
        assert_eq!(layout_2x.row_height_px, layout_1x.row_height_px * 2);
        assert_eq!(layout_2x.icon_size_px, layout_1x.icon_size_px * 2);
        assert!((layout_2x.corner_radius_px - layout_1x.corner_radius_px * 2.0).abs() < 0.01);
        assert!(layout_1x.results_rect.is_some());
    }
}
