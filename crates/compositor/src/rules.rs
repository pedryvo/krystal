//! Configurable window rules (`WindowRuleEngine`), TOML + Hyprland `.conf` parsers,
//! and config-reload error banner generation (`ConfigErrorBanner`).

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use krystal_protocol::{NotificationSignal, NotificationUrgency};
use serde::Deserialize;

/// Pattern used to match a window's `app_id` or `title`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchPattern {
    Exact(String),
    Prefix(String),
    Glob(String),
}

impl MatchPattern {
    /// Parses a pattern string into an [`Exact`], [`Prefix`], or [`Glob`] matcher.
    ///
    /// Supports:
    /// - Explicit prefixes: `exact:...`, `prefix:...`, `glob:...`
    /// - Hyprland regex-style anchors: `^(foo)$` -> exact `foo`, `^(foo-.*)$` -> prefix `foo-`
    /// - Trailing wildcard: `foo-*` -> prefix `foo-`
    /// - General wildcards (`*`, `?`): glob matching
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if let Some(rest) = trimmed.strip_prefix("exact:") {
            return Self::Exact(rest.to_string());
        }
        if let Some(rest) = trimmed.strip_prefix("prefix:") {
            return Self::Prefix(rest.to_string());
        }
        if let Some(rest) = trimmed.strip_prefix("glob:") {
            return Self::Glob(rest.to_string());
        }

        // Normalize Hyprland-style anchors like `^(krystal-calc)$` or `^(krystal-.*)$`.
        let normalized = if let Some(inner) = trimmed
            .strip_prefix("^(")
            .and_then(|s| s.strip_suffix(")$"))
        {
            inner.replace(".*", "*")
        } else if let Some(inner) = trimmed.strip_prefix('^').and_then(|s| s.strip_suffix('$')) {
            inner.replace(".*", "*")
        } else if let Some(inner) = trimmed.strip_prefix('^') {
            let prefix = inner.replace(".*", "*");
            if !prefix.contains('*') && !prefix.contains('?') {
                return Self::Prefix(prefix);
            }
            format!("{prefix}*")
        } else {
            trimmed.to_string()
        };

        if let Some(prefix) = normalized.strip_suffix('*')
            && !prefix.contains('*')
            && !prefix.contains('?')
        {
            return Self::Prefix(prefix.to_string());
        }

        if normalized.contains('*') || normalized.contains('?') {
            Self::Glob(normalized)
        } else {
            Self::Exact(normalized)
        }
    }

    /// Returns `true` if `value` satisfies this pattern.
    #[must_use]
    pub fn matches(&self, value: &str) -> bool {
        match self {
            Self::Exact(expected) => value == expected,
            Self::Prefix(prefix) => value.starts_with(prefix),
            Self::Glob(pattern) => glob_matches(pattern, value),
        }
    }
}

/// Non-backtracking two-pointer glob matcher supporting `*` (0+ chars) and `?` (1 char).
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_pi, mut match_ti) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_pi = Some(pi);
            match_ti = ti;
            pi += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            match_ti += 1;
            ti = match_ti;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

/// A single window rule with match criteria and optional window state overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRule {
    pub app_id: Option<MatchPattern>,
    pub title: Option<MatchPattern>,
    pub floating: Option<bool>,
    pub center: Option<bool>,
    pub desktop: Option<u32>,
    pub size: Option<(u32, u32)>,
    pub opacity: Option<f32>,
    pub no_ssd: Option<bool>,
}

impl WindowRule {
    /// Returns `true` if this rule matches the given window metadata.
    #[must_use]
    pub fn matches(&self, app_id: Option<&str>, title: Option<&str>) -> bool {
        if self.app_id.is_none() && self.title.is_none() {
            return false;
        }
        if let Some(pat) = &self.app_id
            && !app_id.is_some_and(|id| pat.matches(id))
        {
            return false;
        }
        if let Some(pat) = &self.title
            && !title.is_some_and(|t| pat.matches(t))
        {
            return false;
        }
        true
    }
}

/// Effective rule state computed for a window by merging all matching [`WindowRule`]s.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ResolvedWindowRule {
    pub floating: bool,
    pub center: bool,
    pub desktop: Option<u32>,
    pub size: Option<(u32, u32)>,
    pub opacity: Option<f32>,
    pub no_ssd: bool,
}

impl ResolvedWindowRule {
    fn apply(&mut self, rule: &WindowRule) {
        if let Some(floating) = rule.floating {
            self.floating = floating;
        }
        if let Some(center) = rule.center {
            self.center = center;
        }
        if let Some(desktop) = rule.desktop {
            self.desktop = Some(desktop);
        }
        if let Some(size) = rule.size {
            self.size = Some(size);
        }
        if let Some(opacity) = rule.opacity {
            self.opacity = Some(opacity);
        }
        if let Some(no_ssd) = rule.no_ssd {
            self.no_ssd = no_ssd;
        }
    }
}

/// A single syntax or validation error encountered while parsing a config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigParseError {
    pub source: String,
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for ConfigParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(line) => write!(f, "{}:{line}: {}", self.source, self.message),
            None => write!(f, "{}: {}", self.source, self.message),
        }
    }
}

/// Collects syntax/parse errors on config reload and produces a high-priority
/// [`krystal_protocol::NotificationSignal`] error banner payload.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigErrorBanner {
    errors: Vec<ConfigParseError>,
}

impl ConfigErrorBanner {
    /// Creates an empty [`ConfigErrorBanner`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a single parse error.
    pub fn push(
        &mut self,
        source: impl Into<String>,
        line: Option<usize>,
        message: impl Into<String>,
    ) {
        self.errors.push(ConfigParseError {
            source: source.into(),
            line,
            message: message.into(),
        });
    }

    /// Appends multiple parse errors.
    pub fn extend(&mut self, errors: impl IntoIterator<Item = ConfigParseError>) {
        self.errors.extend(errors);
    }

    /// Returns `true` if no errors were recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    /// Returns the number of recorded errors.
    #[must_use]
    pub fn len(&self) -> usize {
        self.errors.len()
    }

    /// Returns all recorded errors.
    #[must_use]
    pub fn errors(&self) -> &[ConfigParseError] {
        &self.errors
    }

    /// Clears all recorded errors.
    pub fn clear(&mut self) {
        self.errors.clear();
    }

    /// Builds a high-priority [`NotificationSignal`] error banner payload if any errors exist.
    #[must_use]
    pub fn to_notification_signal(&self, id: u64) -> Option<NotificationSignal> {
        if self.errors.is_empty() {
            return None;
        }

        let summary = if self.errors.len() == 1 {
            "Config reload failed (1 error)".to_string()
        } else {
            format!("Config reload failed ({} errors)", self.errors.len())
        };

        let body = self
            .errors
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");

        Some(NotificationSignal {
            id,
            app_name: "krystal-config".to_string(),
            summary,
            body,
            urgency: NotificationUrgency::Critical,
            timeout_ms: None,
        })
    }
}

/// Evaluates window rules loaded from TOML (`[[rule]]`) or Hyprland-style `.conf`
/// (`windowrule` / `windowrulev2`).
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRuleEngine {
    rules: Vec<WindowRule>,
}

impl Default for WindowRuleEngine {
    fn default() -> Self {
        Self::defaults()
    }
}

impl WindowRuleEngine {
    /// Creates an empty [`WindowRuleEngine`] with no rules.
    #[must_use]
    pub fn empty() -> Self {
        Self { rules: Vec::new() }
    }

    /// Creates a [`WindowRuleEngine`] populated with Krystal's default window rules.
    #[must_use]
    pub fn defaults() -> Self {
        let mut engine = Self::empty();
        for app_id in [
            "krystal-calc",
            "krystal-colors",
            "krystal-shot",
            "krystal-audio",
            "krystal-displays",
        ] {
            engine.add_rule(WindowRule {
                app_id: Some(MatchPattern::Exact(app_id.to_string())),
                title: None,
                floating: Some(true),
                center: Some(true),
                desktop: None,
                size: None,
                opacity: None,
                no_ssd: None,
            });
        }
        engine
    }

    /// Appends a [`WindowRule`] to the engine.
    pub fn add_rule(&mut self, rule: WindowRule) {
        self.rules.push(rule);
    }

    /// Returns all configured rules in evaluation order.
    #[must_use]
    pub fn rules(&self) -> &[WindowRule] {
        &self.rules
    }

    /// Evaluates all matching rules for a window and returns the merged [`ResolvedWindowRule`].
    #[must_use]
    pub fn evaluate(&self, app_id: Option<&str>, title: Option<&str>) -> ResolvedWindowRule {
        let mut resolved = ResolvedWindowRule::default();
        for rule in &self.rules {
            if rule.matches(app_id, title) {
                resolved.apply(rule);
            }
        }
        resolved
    }

    /// Parses a TOML (`[[rule]]`) configuration string on top of [`WindowRuleEngine::defaults()`].
    pub fn from_toml_str(input: &str) -> Result<Self> {
        let mut engine = Self::defaults();
        let banner = engine.reload_from_toml_str("rules.toml", input);
        if !banner.is_empty() {
            let messages = banner
                .errors()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            bail!("{messages}");
        }
        Ok(engine)
    }

    /// Parses a Hyprland-style `.conf` string on top of [`WindowRuleEngine::defaults()`].
    pub fn from_conf_str(input: &str) -> Result<Self> {
        let mut engine = Self::defaults();
        let banner = engine.reload_from_conf_str("rules.conf", input);
        if !banner.is_empty() {
            let messages = banner
                .errors()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            bail!("{messages}");
        }
        Ok(engine)
    }

    /// Loads a `.toml` or `.conf` rules file on top of [`WindowRuleEngine::defaults()`].
    pub fn from_file(path: &Path) -> Result<Self> {
        let mut engine = Self::defaults();
        let banner = engine.reload_from_file(path);
        if !banner.is_empty() {
            let messages = banner
                .errors()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ");
            bail!("{messages}");
        }
        Ok(engine)
    }

    /// Reloads rules from a TOML string. If any syntax/validation errors occur, the existing
    /// rules remain unchanged and the errors are returned in [`ConfigErrorBanner`].
    pub fn reload_from_toml_str(&mut self, source: &str, input: &str) -> ConfigErrorBanner {
        let mut banner = ConfigErrorBanner::new();
        let mut next = Self::defaults();
        parse_toml_rules(source, input, &mut next, &mut banner);
        if banner.is_empty() {
            *self = next;
        }
        banner
    }

    /// Reloads rules from a Hyprland `.conf` string. If any syntax/validation errors occur,
    /// the existing rules remain unchanged and the errors are returned in [`ConfigErrorBanner`].
    pub fn reload_from_conf_str(&mut self, source: &str, input: &str) -> ConfigErrorBanner {
        let mut banner = ConfigErrorBanner::new();
        let mut next = Self::defaults();
        parse_conf_rules(source, input, &mut next, &mut banner);
        if banner.is_empty() {
            *self = next;
        }
        banner
    }

    /// Reloads rules from a `.toml` or `.conf` file. On I/O or parse failure, the existing
    /// rules remain unchanged and the errors are returned in [`ConfigErrorBanner`].
    pub fn reload_from_file(&mut self, path: &Path) -> ConfigErrorBanner {
        let source = path.display().to_string();
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) => {
                let mut banner = ConfigErrorBanner::new();
                banner.push(source, None, format!("failed to read file: {err}"));
                return banner;
            }
        };

        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if ext.eq_ignore_ascii_case("toml") {
            self.reload_from_toml_str(&source, &content)
        } else {
            self.reload_from_conf_str(&source, &content)
        }
    }

    /// Returns the default user config candidate paths (`rules.toml`, `rules.conf`)
    /// under `~/.config/krystal/`.
    #[must_use]
    pub fn default_user_config_paths() -> Vec<PathBuf> {
        let Some(home) = std::env::var_os("HOME") else {
            return Vec::new();
        };
        let krystal_dir = PathBuf::from(home).join(".config").join("krystal");
        vec![
            krystal_dir.join("rules.toml"),
            krystal_dir.join("rules.conf"),
        ]
    }
}

// --- TOML parsing ---

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlRulesFile {
    #[serde(default)]
    rule: Vec<TomlRuleEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum TomlSize {
    Pair([u32; 2]),
    Text(String),
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlRuleEntry {
    app_id: Option<String>,
    class: Option<String>,
    title: Option<String>,
    floating: Option<bool>,
    float: Option<bool>,
    center: Option<bool>,
    desktop: Option<u32>,
    size: Option<TomlSize>,
    opacity: Option<f32>,
    no_ssd: Option<bool>,
}

fn parse_toml_rules(
    source: &str,
    input: &str,
    engine: &mut WindowRuleEngine,
    banner: &mut ConfigErrorBanner,
) {
    let parsed: TomlRulesFile = match toml::from_str(input) {
        Ok(doc) => doc,
        Err(err) => {
            let line = err
                .span()
                .map(|span| line_number_at_offset(input, span.start));
            banner.push(source, line, format!("TOML syntax error: {err}"));
            return;
        }
    };

    for (idx, entry) in parsed.rule.into_iter().enumerate() {
        let rule_label = format!("[[rule]] #{}", idx + 1);
        let app_id = entry
            .app_id
            .or(entry.class)
            .map(|pat| MatchPattern::parse(&pat));
        let title = entry.title.map(|pat| MatchPattern::parse(&pat));

        if app_id.is_none() && title.is_none() {
            banner.push(
                source,
                None,
                format!("{rule_label}: rule must specify at least `app_id`, `class`, or `title`"),
            );
            continue;
        }

        if let Some(desktop) = entry.desktop
            && desktop == 0
        {
            banner.push(
                source,
                None,
                format!("{rule_label}: `desktop` must be >= 1, got 0"),
            );
            continue;
        }

        if let Some(opacity) = entry.opacity
            && (!opacity.is_finite() || !(0.0..=1.0).contains(&opacity))
        {
            banner.push(
                source,
                None,
                format!("{rule_label}: `opacity` must be between 0.0 and 1.0, got {opacity}"),
            );
            continue;
        }

        let size = match entry.size {
            Some(TomlSize::Pair([w, h])) => {
                if w == 0 || h == 0 {
                    banner.push(
                        source,
                        None,
                        format!("{rule_label}: `size` dimensions must be > 0, got {w}x{h}"),
                    );
                    continue;
                }
                Some((w, h))
            }
            Some(TomlSize::Text(ref raw)) => match parse_size_pair(raw) {
                Ok(pair) => Some(pair),
                Err(msg) => {
                    banner.push(source, None, format!("{rule_label}: invalid `size`: {msg}"));
                    continue;
                }
            },
            None => None,
        };

        engine.add_rule(WindowRule {
            app_id,
            title,
            floating: entry.floating.or(entry.float),
            center: entry.center,
            desktop: entry.desktop,
            size,
            opacity: entry.opacity,
            no_ssd: entry.no_ssd,
        });
    }
}

// --- Hyprland `.conf` parsing ---

fn parse_conf_rules(
    source: &str,
    input: &str,
    engine: &mut WindowRuleEngine,
    banner: &mut ConfigErrorBanner,
) {
    let mut vars: HashMap<String, String> = HashMap::new();

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_conf_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }

        if let Some((var_name, var_val)) = parse_var_assignment(line) {
            let expanded = expand_vars(var_val, &vars);
            vars.insert(var_name.to_string(), expanded);
            continue;
        }

        let Some((key, value)) = line.split_once('=') else {
            banner.push(
                source,
                Some(line_no),
                format!("expected `key = value`, got `{line}`"),
            );
            continue;
        };

        let key = key.trim();
        let value = expand_vars(value.trim(), &vars);

        match key {
            "windowrule" => match parse_conf_windowrule(&value, false) {
                Ok(rule) => engine.add_rule(rule),
                Err(msg) => banner.push(source, Some(line_no), msg),
            },
            "windowrulev2" => match parse_conf_windowrule(&value, true) {
                Ok(rule) => engine.add_rule(rule),
                Err(msg) => banner.push(source, Some(line_no), msg),
            },
            other => {
                banner.push(
                    source,
                    Some(line_no),
                    format!("unknown directive `{other}` in window rules config"),
                );
            }
        }
    }
}

fn parse_conf_windowrule(value: &str, is_v2: bool) -> std::result::Result<WindowRule, String> {
    let tokens: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();

    if tokens.is_empty() {
        return Err("empty windowrule directive".to_string());
    }

    let mut rule = WindowRule {
        app_id: None,
        title: None,
        floating: None,
        center: None,
        desktop: None,
        size: None,
        opacity: None,
        no_ssd: None,
    };

    for token in tokens {
        if let Some(pat) =
            strip_matcher_prefix(token, &["match:app_id", "match:class", "app_id", "class"])
        {
            if pat.is_empty() {
                return Err(format!("empty app_id/class matcher in `{token}`"));
            }
            rule.app_id = Some(MatchPattern::parse(pat));
            continue;
        }

        if let Some(pat) = strip_matcher_prefix(token, &["match:title", "title"]) {
            if pat.is_empty() {
                return Err(format!("empty title matcher in `{token}`"));
            }
            rule.title = Some(MatchPattern::parse(pat));
            continue;
        }

        if let Some(rest) = token.strip_prefix("match:") {
            return Err(format!("unknown match target `match:{rest}`"));
        }

        match token {
            "float" | "floating" => rule.floating = Some(true),
            "tile" | "tiling" => rule.floating = Some(false),
            "center" => rule.center = Some(true),
            "no_ssd" | "nossd" | "noborder" => rule.no_ssd = Some(true),
            "ssd" => rule.no_ssd = Some(false),
            _ if token.starts_with("desktop ") || token.starts_with("workspace ") => {
                let (_, arg) = token.split_once(' ').expect("checked prefix");
                let desktop = arg
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| format!("invalid desktop number `{arg}`"))?;
                if desktop == 0 {
                    return Err("desktop number must be >= 1".to_string());
                }
                rule.desktop = Some(desktop);
            }
            _ if token.starts_with("size ") => {
                let (_, arg) = token.split_once(' ').expect("checked prefix");
                rule.size = Some(parse_size_pair(arg)?);
            }
            _ if token.starts_with("opacity ") => {
                let (_, arg) = token.split_once(' ').expect("checked prefix");
                let opacity = arg
                    .trim()
                    .parse::<f32>()
                    .map_err(|_| format!("invalid opacity `{arg}`"))?;
                if !opacity.is_finite() || !(0.0..=1.0).contains(&opacity) {
                    return Err(format!("opacity must be between 0.0 and 1.0, got `{arg}`"));
                }
                rule.opacity = Some(opacity);
            }
            _ if !is_v2 && (token.starts_with('^') || token.contains('*')) => {
                rule.app_id = Some(MatchPattern::parse(token));
            }
            other => {
                return Err(format!("unknown windowrule token `{other}`"));
            }
        }
    }

    if rule.app_id.is_none() && rule.title.is_none() {
        return Err(
            "windowrule must include at least one `app_id`, `class`, or `title` matcher"
                .to_string(),
        );
    }

    Ok(rule)
}

fn strip_matcher_prefix<'a>(token: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    for prefix in prefixes {
        if let Some(rest) = token.strip_prefix(prefix) {
            if let Some(pat) = rest.strip_prefix(':') {
                return Some(pat.trim());
            }
            if let Some(pat) = rest.strip_prefix(' ') {
                return Some(pat.trim());
            }
        }
    }
    None
}

fn parse_size_pair(raw: &str) -> std::result::Result<(u32, u32), String> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = if trimmed.contains('x') {
        trimmed.split('x').map(str::trim).collect()
    } else {
        trimmed.split_whitespace().collect()
    };

    if parts.len() != 2 {
        return Err(format!(
            "expected `<width> <height>` or `<width>x<height>`, got `{raw}`"
        ));
    }

    let w = parts[0]
        .parse::<u32>()
        .map_err(|_| format!("invalid width `{}`", parts[0]))?;
    let h = parts[1]
        .parse::<u32>()
        .map_err(|_| format!("invalid height `{}`", parts[1]))?;

    if w == 0 || h == 0 {
        return Err(format!("size dimensions must be > 0, got {w}x{h}"));
    }

    Ok((w, h))
}

fn strip_conf_comment(line: &str) -> &str {
    match line.find('#') {
        Some(idx) => &line[..idx],
        None => line,
    }
}

fn parse_var_assignment(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix('$')?;
    let (name, val) = rest.split_once('=')?;
    let name = name.trim();
    if name.is_empty() || name.contains(char::is_whitespace) {
        return None;
    }
    Some((name, val.trim()))
}

fn expand_vars(input: &str, vars: &HashMap<String, String>) -> String {
    let mut out = input.to_string();
    for (name, val) in vars {
        let needle = format!("${name}");
        if out.contains(&needle) {
            out = out.replace(&needle, val);
        }
    }
    out
}

fn line_number_at_offset(text: &str, offset: usize) -> usize {
    let clamped = offset.min(text.len());
    text[..clamped].bytes().filter(|&b| b == b'\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rules_float_and_center_krystal_utilities() {
        let engine = WindowRuleEngine::defaults();
        for app_id in [
            "krystal-calc",
            "krystal-colors",
            "krystal-shot",
            "krystal-audio",
            "krystal-displays",
        ] {
            let resolved = engine.evaluate(Some(app_id), None);
            assert!(resolved.floating, "{app_id} should be floating");
            assert!(resolved.center, "{app_id} should be centered");
        }

        let terminal = engine.evaluate(Some("ghostty"), Some("zsh"));
        assert!(!terminal.floating);
        assert!(!terminal.center);
    }

    #[test]
    fn loads_repo_default_rules_toml() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root");
        let rules_toml = repo_root.join("config/rules.toml");
        let engine = WindowRuleEngine::from_file(&rules_toml).expect("parse config/rules.toml");

        for app_id in [
            "krystal-calc",
            "krystal-colors",
            "krystal-shot",
            "krystal-audio",
            "krystal-displays",
        ] {
            let resolved = engine.evaluate(Some(app_id), None);
            assert!(resolved.floating, "{app_id} should float");
            assert!(resolved.center, "{app_id} should center");
        }
    }

    #[test]
    fn match_pattern_supports_exact_prefix_and_glob_on_app_id_and_title() {
        let exact = MatchPattern::parse("krystal-calc");
        assert_eq!(exact, MatchPattern::Exact("krystal-calc".to_string()));
        assert!(exact.matches("krystal-calc"));
        assert!(!exact.matches("krystal-calc-2"));

        let hypr_exact = MatchPattern::parse("^(krystal-calc)$");
        assert_eq!(hypr_exact, MatchPattern::Exact("krystal-calc".to_string()));
        assert!(hypr_exact.matches("krystal-calc"));
        assert!(!hypr_exact.matches("other-krystal-calc"));

        let prefix = MatchPattern::parse("krystal-*");
        assert_eq!(prefix, MatchPattern::Prefix("krystal-".to_string()));
        assert!(prefix.matches("krystal-calc"));
        assert!(prefix.matches("krystal-shot"));
        assert!(!prefix.matches("app-files"));

        let hypr_prefix = MatchPattern::parse("^(krystal-.*)$");
        assert_eq!(hypr_prefix, MatchPattern::Prefix("krystal-".to_string()));
        assert!(hypr_prefix.matches("krystal-audio"));

        let glob = MatchPattern::parse("*Picture-in-Picture*");
        assert_eq!(glob, MatchPattern::Glob("*Picture-in-Picture*".to_string()));
        assert!(glob.matches("Firefox - Picture-in-Picture"));
        assert!(!glob.matches("Firefox - Settings"));

        let question_glob = MatchPattern::parse("krystal-?-tool");
        assert!(question_glob.matches("krystal-a-tool"));
        assert!(!question_glob.matches("krystal-ab-tool"));
    }

    #[test]
    fn parses_toml_rules_with_all_actions() {
        let toml_cfg = r#"
[[rule]]
app_id = "app-amarok"
title = "*Amarok*"
floating = true
center = true
desktop = 2
size = [900, 600]
opacity = 0.92
no_ssd = true

[[rule]]
class = "krystal-*"
size = "480x320"
"#;
        let engine = WindowRuleEngine::from_toml_str(toml_cfg).expect("valid TOML");
        let amarok = engine.evaluate(Some("app-amarok"), Some("Now Playing - Amarok"));
        assert!(amarok.floating);
        assert!(amarok.center);
        assert_eq!(amarok.desktop, Some(2));
        assert_eq!(amarok.size, Some((900, 600)));
        assert_eq!(amarok.opacity, Some(0.92));
        assert!(amarok.no_ssd);

        // Title mismatch should not apply the amarok rule.
        let wrong_title = engine.evaluate(Some("app-amarok"), Some("Other"));
        assert!(!wrong_title.floating);
        assert_eq!(wrong_title.desktop, None);

        // Prefix rule overrides size on krystal-calc while keeping default float/center.
        let calc = engine.evaluate(Some("krystal-calc"), None);
        assert!(calc.floating);
        assert!(calc.center);
        assert_eq!(calc.size, Some((480, 320)));
    }

    #[test]
    fn parses_hyprland_conf_windowrule_and_windowrulev2_syntax() {
        let conf = r#"
$term = ghostty

windowrulev2 = float, class:^(krystal-calc)$
windowrule = match:app_id $term, float, center, desktop 2, size 900 600, opacity 0.92, no_ssd
windowrulev2 = float, no_ssd, title:*Picture-in-Picture*
"#;
        let engine = WindowRuleEngine::from_conf_str(conf).expect("valid conf");

        let ghostty = engine.evaluate(Some("ghostty"), None);
        assert!(ghostty.floating);
        assert!(ghostty.center);
        assert_eq!(ghostty.desktop, Some(2));
        assert_eq!(ghostty.size, Some((900, 600)));
        assert_eq!(ghostty.opacity, Some(0.92));
        assert!(ghostty.no_ssd);

        let pip = engine.evaluate(Some("firefox"), Some("Video - Picture-in-Picture"));
        assert!(pip.floating);
        assert!(pip.no_ssd);
        assert!(!pip.center);
    }

    #[test]
    fn config_error_banner_collects_conf_errors_and_preserves_engine() {
        let mut engine = WindowRuleEngine::defaults();
        let bad_conf = r#"
windowrule = match:app_id ghostty, float, bogus_token
windowrulev2 = float, opacity 1.5, class:^(krystal-calc)$
unknown_key = 123
"#;
        let banner = engine.reload_from_conf_str("~/.config/krystal/rules.conf", bad_conf);
        assert_eq!(banner.len(), 3);
        assert!(!banner.is_empty());

        let signal = banner
            .to_notification_signal(42)
            .expect("error banner notification");
        assert_eq!(signal.id, 42);
        assert_eq!(signal.app_name, "krystal-config");
        assert_eq!(signal.urgency, NotificationUrgency::Critical);
        assert_eq!(signal.timeout_ms, None);
        assert!(signal.summary.contains("3 errors"));
        assert!(signal.body.contains("bogus_token"));
        assert!(signal.body.contains("opacity"));
        assert!(signal.body.contains("unknown_key"));

        // Existing default rules remain intact after failed reload.
        assert!(engine.evaluate(Some("krystal-calc"), None).floating);
    }

    #[test]
    fn config_error_banner_collects_toml_syntax_and_validation_errors() {
        let mut engine = WindowRuleEngine::defaults();

        let bad_syntax = "[[rule]\napp_id = 'broken'";
        let banner = engine.reload_from_toml_str("rules.toml", bad_syntax);
        assert_eq!(banner.len(), 1);
        let sig = banner.to_notification_signal(7).expect("banner");
        assert_eq!(sig.urgency, NotificationUrgency::Critical);
        assert!(sig.summary.contains("1 error"));
        assert!(sig.body.contains("TOML syntax error"));

        let missing_matcher = "[[rule]]\nfloating = true\n";
        let banner2 = engine.reload_from_toml_str("rules.toml", missing_matcher);
        assert_eq!(banner2.len(), 1);
        assert!(
            banner2.errors()[0]
                .message
                .contains("must specify at least")
        );

        let empty_banner = ConfigErrorBanner::new();
        assert!(empty_banner.to_notification_signal(1).is_none());
    }
}
