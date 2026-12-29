//! Internationalization (`En` / `PtBr`) and semantic accessibility (`A11yNode`) support.

use serde::{Deserialize, Serialize};

/// Supported UI locales for `krystal` desktop components.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Locale {
    #[default]
    En,
    PtBr,
}

impl Locale {
    /// Parses a POSIX/BCP-47 locale string such as `pt_BR.UTF-8`, `pt`, `pt-BR`, or `en_US.UTF-8`.
    pub fn from_env_str(raw: &str) -> Self {
        let base = raw
            .trim()
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .replace('-', "_");

        if base == "pt" || base.starts_with("pt_") {
            Self::PtBr
        } else {
            Self::En
        }
    }

    /// Detects the active locale from `LC_ALL`, `LC_MESSAGES`, or `LANG` environment variables.
    pub fn from_env() -> Self {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(var) {
                let trimmed = value.trim();
                if !trimmed.is_empty() {
                    return Self::from_env_str(trimmed);
                }
            }
        }
        Self::En
    }

    /// Returns the canonical BCP-47 language tag for this locale.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::PtBr => "pt-BR",
        }
    }
}

/// Typed message keys shared across `krystal` shell, apps, AI hub, and CLI tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MsgKey {
    // shell-kicker
    KickerMenuButton,
    KickerPowerUserMenu,
    KickerLogout,
    KickerLockScreen,
    KickerRunCommand,

    // app-files
    FilesBack,
    FilesForward,
    FilesUp,
    FilesTrash,
    FilesDiffApply,
    FilesDiffCancel,
    FilesDiffTitle,

    // app-amarok
    AmarokPlay,
    AmarokPause,
    AmarokCollection,
    AmarokContext,
    AmarokPlaylist,

    // ai-hub
    AiExplain,
    AiTranslate,
    AiSummarize,
    AiRefactor,
    AiSaveNote,

    // krystal-cli
    CliThemeApplied,
    CliPluginEnabled,
    CliPluginDisabled,
    CliDoctorOk,
    CliDoctorFailed,
}

impl MsgKey {
    /// Complete slice of all message keys for parity checks and catalog enumeration.
    pub const ALL: &'static [MsgKey] = &[
        Self::KickerMenuButton,
        Self::KickerPowerUserMenu,
        Self::KickerLogout,
        Self::KickerLockScreen,
        Self::KickerRunCommand,
        Self::FilesBack,
        Self::FilesForward,
        Self::FilesUp,
        Self::FilesTrash,
        Self::FilesDiffApply,
        Self::FilesDiffCancel,
        Self::FilesDiffTitle,
        Self::AmarokPlay,
        Self::AmarokPause,
        Self::AmarokCollection,
        Self::AmarokContext,
        Self::AmarokPlaylist,
        Self::AiExplain,
        Self::AiTranslate,
        Self::AiSummarize,
        Self::AiRefactor,
        Self::AiSaveNote,
        Self::CliThemeApplied,
        Self::CliPluginEnabled,
        Self::CliPluginDisabled,
        Self::CliDoctorOk,
        Self::CliDoctorFailed,
    ];
}

/// Static translation catalog bound to an active [`Locale`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct I18nCatalog {
    locale: Locale,
}

impl I18nCatalog {
    /// Creates a catalog for the given [`Locale`].
    pub const fn new(locale: Locale) -> Self {
        Self { locale }
    }

    /// Creates a catalog using [`Locale::from_env`].
    pub fn from_env() -> Self {
        Self::new(Locale::from_env())
    }

    /// Returns the active [`Locale`].
    pub const fn locale(self) -> Locale {
        self.locale
    }

    /// Updates the active [`Locale`].
    pub fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// Looks up the localized string for `key` in the catalog's active locale.
    pub const fn get(self, key: MsgKey) -> &'static str {
        Self::lookup(self.locale, key)
    }

    /// Looks up the localized string for `key` in an explicit `locale`.
    pub const fn lookup(locale: Locale, key: MsgKey) -> &'static str {
        match (locale, key) {
            // shell-kicker
            (Locale::En, MsgKey::KickerMenuButton) => "K-Menu",
            (Locale::PtBr, MsgKey::KickerMenuButton) => "Menu K",
            (Locale::En, MsgKey::KickerPowerUserMenu) => "Power User Menu",
            (Locale::PtBr, MsgKey::KickerPowerUserMenu) => "Menu Avançado",
            (Locale::En, MsgKey::KickerLogout) => "Logout",
            (Locale::PtBr, MsgKey::KickerLogout) => "Encerrar Sessão",
            (Locale::En, MsgKey::KickerLockScreen) => "Lock Screen",
            (Locale::PtBr, MsgKey::KickerLockScreen) => "Bloquear Tela",
            (Locale::En, MsgKey::KickerRunCommand) => "Run Command...",
            (Locale::PtBr, MsgKey::KickerRunCommand) => "Executar Comando...",

            // app-files
            (Locale::En, MsgKey::FilesBack) => "Back",
            (Locale::PtBr, MsgKey::FilesBack) => "Voltar",
            (Locale::En, MsgKey::FilesForward) => "Forward",
            (Locale::PtBr, MsgKey::FilesForward) => "Avançar",
            (Locale::En, MsgKey::FilesUp) => "Up",
            (Locale::PtBr, MsgKey::FilesUp) => "Subir",
            (Locale::En, MsgKey::FilesTrash) => "Trash",
            (Locale::PtBr, MsgKey::FilesTrash) => "Lixeira",
            (Locale::En, MsgKey::FilesDiffApply) => "Apply Changes",
            (Locale::PtBr, MsgKey::FilesDiffApply) => "Aplicar Alterações",
            (Locale::En, MsgKey::FilesDiffCancel) => "Cancel",
            (Locale::PtBr, MsgKey::FilesDiffCancel) => "Cancelar",
            (Locale::En, MsgKey::FilesDiffTitle) => "Confirm AI Changes",
            (Locale::PtBr, MsgKey::FilesDiffTitle) => "Confirmar Alterações de IA",

            // app-amarok
            (Locale::En, MsgKey::AmarokPlay) => "Play",
            (Locale::PtBr, MsgKey::AmarokPlay) => "Reproduzir",
            (Locale::En, MsgKey::AmarokPause) => "Pause",
            (Locale::PtBr, MsgKey::AmarokPause) => "Pausar",
            (Locale::En, MsgKey::AmarokCollection) => "Collection",
            (Locale::PtBr, MsgKey::AmarokCollection) => "Coleção",
            (Locale::En, MsgKey::AmarokContext) => "Context",
            (Locale::PtBr, MsgKey::AmarokContext) => "Contexto",
            (Locale::En, MsgKey::AmarokPlaylist) => "Playlist",
            (Locale::PtBr, MsgKey::AmarokPlaylist) => "Lista de Reprodução",

            // ai-hub
            (Locale::En, MsgKey::AiExplain) => "Explain",
            (Locale::PtBr, MsgKey::AiExplain) => "Explicar",
            (Locale::En, MsgKey::AiTranslate) => "Translate",
            (Locale::PtBr, MsgKey::AiTranslate) => "Traduzir",
            (Locale::En, MsgKey::AiSummarize) => "Summarize",
            (Locale::PtBr, MsgKey::AiSummarize) => "Resumir",
            (Locale::En, MsgKey::AiRefactor) => "Refactor",
            (Locale::PtBr, MsgKey::AiRefactor) => "Refatorar",
            (Locale::En, MsgKey::AiSaveNote) => "Save Note",
            (Locale::PtBr, MsgKey::AiSaveNote) => "Salvar Nota",

            // krystal-cli
            (Locale::En, MsgKey::CliThemeApplied) => "Theme applied",
            (Locale::PtBr, MsgKey::CliThemeApplied) => "Tema aplicado",
            (Locale::En, MsgKey::CliPluginEnabled) => "Plugin enabled",
            (Locale::PtBr, MsgKey::CliPluginEnabled) => "Plugin ativado",
            (Locale::En, MsgKey::CliPluginDisabled) => "Plugin disabled",
            (Locale::PtBr, MsgKey::CliPluginDisabled) => "Plugin desativado",
            (Locale::En, MsgKey::CliDoctorOk) => "Environment check passed",
            (Locale::PtBr, MsgKey::CliDoctorOk) => "Verificação de ambiente aprovada",
            (Locale::En, MsgKey::CliDoctorFailed) => "Environment check failed",
            (Locale::PtBr, MsgKey::CliDoctorFailed) => "Falha na verificação de ambiente",
        }
    }
}

/// Semantic accessibility roles for desktop surfaces and widgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum A11yRole {
    Window,
    Panel,
    Button,
    Menu,
    MenuItem,
    Tree,
    List,
    TextInput,
    ProgressBar,
    Dialog,
}

/// Physical-pixel bounding box for an accessible UI node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct A11yBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Semantic accessibility tree node with builder helpers and JSON export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct A11yNode {
    pub id: String,
    pub role: A11yRole,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bounds: Option<A11yBounds>,
    pub enabled: bool,
    pub focused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<A11yNode>,
}

impl A11yNode {
    /// Creates an enabled, unfocused accessibility node with the given identifier, role, and label.
    pub fn new(id: impl Into<String>, role: A11yRole, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role,
            name: name.into(),
            description: None,
            shortcut: None,
            bounds: None,
            enabled: true,
            focused: false,
            children: Vec::new(),
        }
    }

    /// Sets an accessible description for screen readers.
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the keyboard shortcut associated with this node.
    pub fn with_shortcut(mut self, shortcut: impl Into<String>) -> Self {
        self.shortcut = Some(shortcut.into());
        self
    }

    /// Sets the bounding box in physical pixels.
    pub fn with_bounds(mut self, x: i32, y: i32, width: u32, height: u32) -> Self {
        self.bounds = Some(A11yBounds {
            x,
            y,
            width,
            height,
        });
        self
    }

    /// Sets whether the node is interactive/enabled.
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Sets whether the node currently holds keyboard focus.
    pub fn with_focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Appends a single child node using builder chaining.
    pub fn with_child(mut self, child: A11yNode) -> Self {
        self.children.push(child);
        self
    }

    /// Appends multiple child nodes using builder chaining.
    pub fn with_children<I>(mut self, children: I) -> Self
    where
        I: IntoIterator<Item = A11yNode>,
    {
        self.children.extend(children);
        self
    }

    /// Appends a child node in place.
    pub fn push_child(&mut self, child: A11yNode) {
        self.children.push(child);
    }

    /// Counts the total number of nodes in this subtree (including `self`).
    pub fn node_count(&self) -> usize {
        1 + self.children.iter().map(Self::node_count).sum::<usize>()
    }

    /// Finds the first node in this subtree matching `id`.
    pub fn find_by_id(&self, id: &str) -> Option<&A11yNode> {
        if self.id == id {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.find_by_id(id) {
                return Some(found);
            }
        }
        None
    }

    /// Serializes this accessibility subtree to pretty-printed JSON.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// Serializes this accessibility subtree to compact single-line JSON.
    pub fn to_compact_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_from_env_str_parses_variants() {
        assert_eq!(Locale::from_env_str("pt_BR.UTF-8"), Locale::PtBr);
        assert_eq!(Locale::from_env_str("pt-BR"), Locale::PtBr);
        assert_eq!(Locale::from_env_str("pt"), Locale::PtBr);
        assert_eq!(Locale::from_env_str("PT_PT.utf8@euro"), Locale::PtBr);

        assert_eq!(Locale::from_env_str("en_US.UTF-8"), Locale::En);
        assert_eq!(Locale::from_env_str("en-GB"), Locale::En);
        assert_eq!(Locale::from_env_str("C"), Locale::En);
        assert_eq!(Locale::from_env_str("POSIX"), Locale::En);
        assert_eq!(Locale::from_env_str(""), Locale::En);

        assert_eq!(Locale::En.code(), "en");
        assert_eq!(Locale::PtBr.code(), "pt-BR");
    }

    #[test]
    fn i18n_catalog_en_and_pt_br_parity() {
        let en = I18nCatalog::new(Locale::En);
        let pt = I18nCatalog::new(Locale::PtBr);

        for &key in MsgKey::ALL {
            let en_str = en.get(key);
            let pt_str = pt.get(key);
            assert!(!en_str.is_empty(), "empty En string for {key:?}");
            assert!(!pt_str.is_empty(), "empty PtBr string for {key:?}");
            assert_ne!(
                en_str, pt_str,
                "En and PtBr strings should be distinct for {key:?}"
            );
        }
    }

    #[test]
    fn a11y_node_tree_builder_and_json_export() {
        let catalog = I18nCatalog::new(Locale::PtBr);
        let tree = A11yNode::new("kicker-panel", A11yRole::Panel, "Kicker")
            .with_bounds(0, 1032, 1920, 48)
            .with_child(
                A11yNode::new(
                    "kicker-menu-btn",
                    A11yRole::Button,
                    catalog.get(MsgKey::KickerMenuButton),
                )
                .with_shortcut("Super")
                .with_focused(true),
            )
            .with_child(
                A11yNode::new(
                    "kicker-power-menu",
                    A11yRole::Menu,
                    catalog.get(MsgKey::KickerPowerUserMenu),
                )
                .with_children([
                    A11yNode::new(
                        "kicker-lock",
                        A11yRole::MenuItem,
                        catalog.get(MsgKey::KickerLockScreen),
                    ),
                    A11yNode::new(
                        "kicker-logout",
                        A11yRole::MenuItem,
                        catalog.get(MsgKey::KickerLogout),
                    )
                    .with_enabled(false),
                ]),
            );

        assert_eq!(tree.node_count(), 5);
        assert_eq!(
            tree.find_by_id("kicker-menu-btn").map(|n| n.name.as_str()),
            Some("Menu K")
        );
        assert_eq!(
            tree.find_by_id("kicker-logout").map(|n| n.enabled),
            Some(false)
        );
        assert!(tree.find_by_id("missing").is_none());

        let json = tree.to_json_string().expect("serialize A11yNode tree");
        let parsed: A11yNode = serde_json::from_str(&json).expect("deserialize A11yNode tree");
        assert_eq!(parsed, tree);

        let compact = tree
            .to_compact_json_string()
            .expect("serialize compact A11yNode tree");
        assert!(!compact.contains('\n'));
    }
}
