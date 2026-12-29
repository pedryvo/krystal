use thiserror::Error;

use crate::manifest::PluginRuntime;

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

    /// I/O error while scanning plugin directories or communicating with a plugin process.
    #[error("plugin I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Invalid manifest or plugin configuration.
    #[error("invalid plugin configuration: {0}")]
    InvalidConfig(String),

    /// Requested plugin was not found in the registry or running hosts.
    #[error("plugin not found: {0}")]
    NotFound(String),

    /// Plugin uses a runtime not supported by this host.
    #[error("unsupported runtime {runtime:?} for plugin '{plugin_id}'")]
    UnsupportedRuntime {
        plugin_id: String,
        runtime: PluginRuntime,
    },

    /// Plugin process timed out while responding to an RPC call.
    #[error("plugin '{plugin_id}' timed out after {timeout_ms}ms calling '{method}'")]
    Timeout {
        plugin_id: String,
        method: String,
        timeout_ms: u64,
    },

    /// Isolated plugin process crashed or terminated unexpectedly.
    #[error("plugin '{plugin_id}' crashed: {reason}")]
    ProcessCrashed { plugin_id: String, reason: String },

    /// Plugin returned a JSON-RPC error response.
    #[error("plugin '{plugin_id}' RPC error ({code}): {message}")]
    RpcError {
        plugin_id: String,
        code: i32,
        message: String,
    },

    /// Plugin violated its declared sandbox permissions.
    #[error("sandbox policy violation: {0}")]
    SandboxViolation(String),
}
