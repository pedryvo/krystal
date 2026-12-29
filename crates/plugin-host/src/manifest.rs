use serde::{Deserialize, Serialize};

use crate::error::PluginError;

/// Target UI or system slot where a plugin integrates into `kde35-rs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginSlot {
    KickerApplet,
    #[serde(rename = "krunner_provider")]
    KRunnerProvider,
    FilesAction,
    AmarokPanel,
    AiTool,
}

/// Execution sandbox runtime for a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    Process,
    Wasm,
    Dbus,
}

/// `[plugin]` metadata section of `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginMetadata {
    pub id: String,
    pub name: String,
    pub version: String,
    pub icon: String,
    pub description: String,
}

/// `[extension]` binding section of `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginExtension {
    pub slot: PluginSlot,
    pub runtime: PluginRuntime,
    pub entrypoint: String,
}

/// Filesystem access declaration: either a boolean toggle or explicit allowed path prefixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilesystemPermission {
    Enabled(bool),
    Paths(Vec<String>),
}

impl Default for FilesystemPermission {
    fn default() -> Self {
        Self::Enabled(false)
    }
}

/// `[permissions]` sandbox capability section of `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PluginPermissions {
    #[serde(default)]
    pub network: bool,
    #[serde(default)]
    pub filesystem: FilesystemPermission,
    #[serde(default)]
    pub ipc: bool,
}

/// Declarative `plugin.toml` manifest contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub plugin: PluginMetadata,
    pub extension: PluginExtension,
    #[serde(default)]
    pub permissions: PluginPermissions,
}

impl PluginManifest {
    /// Parses a `PluginManifest` from a `plugin.toml` string and validates all sections.
    pub fn from_toml_str(input: &str) -> Result<Self, PluginError> {
        let manifest: Self = toml::from_str(input)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// Validates `[plugin]`, `[extension]`, and `[permissions]` sections.
    pub fn validate(&self) -> Result<(), PluginError> {
        let id = self.plugin.id.trim();
        if id.is_empty() {
            return Err(PluginError::InvalidConfig(
                "plugin.id must not be empty".to_string(),
            ));
        }
        if id.contains('/') || id.contains('\\') || id.contains("..") {
            return Err(PluginError::InvalidConfig(format!(
                "plugin.id '{id}' contains invalid path characters"
            )));
        }
        if self.plugin.name.trim().is_empty() {
            return Err(PluginError::InvalidConfig(
                "plugin.name must not be empty".to_string(),
            ));
        }
        if self.plugin.version.trim().is_empty() {
            return Err(PluginError::InvalidConfig(
                "plugin.version must not be empty".to_string(),
            ));
        }
        if self.extension.entrypoint.trim().is_empty() {
            return Err(PluginError::InvalidConfig(
                "extension.entrypoint must not be empty".to_string(),
            ));
        }
        if let FilesystemPermission::Paths(paths) = &self.permissions.filesystem
            && paths.iter().any(|p| p.trim().is_empty())
        {
            return Err(PluginError::InvalidConfig(
                "permissions.filesystem paths must not contain empty entries".to_string(),
            ));
        }
        Ok(())
    }

    /// Serializes this `PluginManifest` to a pretty-formatted TOML string.
    pub fn to_toml_string(&self) -> Result<String, PluginError> {
        Ok(toml::to_string_pretty(self)?)
    }
}
