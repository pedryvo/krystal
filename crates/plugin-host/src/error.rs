use thiserror::Error;

/// Errors returned by `plugin-host` manifest loading, widget validation, and JSON-RPC transport.
#[derive(Debug, Error)]
pub enum PluginError {
    /// Failed to parse `plugin.toml`.
    #[error("failed to parse plugin.toml: {0}")]
    ManifestParse(#[from] toml::de::Error),

    /// Failed to serialize `plugin.toml`.
    #[error("failed to serialize plugin.toml: {0}")]
    ManifestSerialize(#[from] toml::ser::Error),

    /// Failed to serialize or deserialize a JSON-RPC message or `WidgetNode`.
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    /// Invalid manifest or plugin configuration.
    #[error("invalid plugin configuration: {0}")]
    InvalidConfig(String),
}
