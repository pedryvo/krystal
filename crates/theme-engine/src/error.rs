use thiserror::Error;

/// Errors returned by `theme-engine` manifest parsing and rendering operations.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Failed to deserialize a `ThemeManifest` from TOML.
    #[error("failed to parse theme manifest TOML: {0}")]
    TomlParse(#[from] toml::de::Error),

    /// Failed to serialize a `ThemeManifest` to TOML.
    #[error("failed to serialize theme manifest TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),

    /// Invalid render context or metric value.
    #[error("invalid render context: {0}")]
    InvalidContext(String),

    /// Rendering failure in a backend implementation.
    #[error("render error: {0}")]
    Render(String),

    /// Filesystem I/O error while reading or syncing theme files.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
