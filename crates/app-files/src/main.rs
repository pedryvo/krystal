use std::path::PathBuf;

use anyhow::Result;
use app_files::{FileManagerRenderer, FileManagerState};
use theme_engine::{RenderContext, ThemeManifest};
use tracing::info;

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let manifest = ThemeManifest::plastik_2026();
    let state = FileManagerState::from_filesystem(&home).unwrap_or_else(|_| {
        FileManagerState::new(home.clone())
    });

    let mut renderer = FileManagerRenderer::new(manifest);
    let ctx = RenderContext::new(1.0, 1280, 800);
    let pixmap = renderer.render_offscreen(&state, &ctx)?;

    info!(
        width = pixmap.width(),
        height = pixmap.height(),
        tabs = state.tabs().len(),
        active_path = %state.active_tab().current_path.display(),
        "app-files initialized"
    );

    Ok(())
}
