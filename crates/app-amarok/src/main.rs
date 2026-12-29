use std::path::Path;

use anyhow::Result;
use app_amarok::AmarokUiState;
use theme_engine::ThemeManifest;
use tracing::info;

fn load_default_theme() -> ThemeManifest {
    let path = Path::new("themes/plastik.toml");
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(manifest) = ThemeManifest::from_toml_str(&raw)
    {
        return manifest;
    }
    ThemeManifest::plastik_2026()
}

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let manifest = load_default_theme();
    let mut ui = AmarokUiState::with_default_demo(manifest, 1.0);
    let pixmap = ui.render_offscreen()?;

    info!(
        theme = %ui.manifest().name,
        width = pixmap.width(),
        height = pixmap.height(),
        tracks = ui.playlist.len(),
        plugin_slots = ui.plugin_panels.len(),
        "rendered app-amarok 3-pane UI offscreen"
    );

    Ok(())
}
