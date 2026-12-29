use thiserror::Error;

/// Errors returned by `theme-engine` manifest parsing, loading, validation, and rendering operations.
#[derive(Debug, Error)]
pub enum ThemeError {
    /// Failed to read or inspect a theme file or directory.
    #[error("theme I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// Failed to deserialize a `ThemeManifest` from TOML.
    #[error("failed to parse theme manifest TOML: {0}")]
    TomlParse(#[from] toml::de::Error),

    /// Failed to serialize a `ThemeManifest` to TOML.
    #[error("failed to serialize theme manifest TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),

    /// Theme manifest failed schema or semantic validation.
    #[error("invalid theme manifest: {0}")]
    Validation(String),

    /// Filesystem watcher error for theme hot-reload.
    #[error("theme watcher error: {0}")]
    Watcher(#[from] notify::Error),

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
