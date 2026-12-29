//! `krystal-audio` — PipeWire Audio Mixer & 10-Band Graphic Equalizer window.

use std::path::PathBuf;

use anyhow::Result;
use app_amarok::mixer::{
    AudioControlBackend, AudioMixerWindow, MockAudioBackend, PipeWireBackend, load_theme_manifest,
};
use theme_engine::{WindowApp, WindowHost};
use tracing::info;

struct CliArgs {
    headless: bool,
    once: bool,
    use_mock: bool,
    theme_path: Option<PathBuf>,
    scale_factor: f32,
}

fn parse_args() -> Result<CliArgs> {
    let mut headless = false;
    let mut once = false;
    let mut use_mock = false;
    let mut theme_path = None;
    let mut scale_factor = 1.0_f32;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--once" => once = true,
            "--mock" => use_mock = true,
            "--theme" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--theme requires a file path"))?;
                theme_path = Some(PathBuf::from(val));
            }
            "--scale" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--scale requires a float value"))?;
                scale_factor = val
                    .parse::<f32>()
                    .map_err(|e| anyhow::anyhow!("invalid --scale value '{val}': {e}"))?;
            }
            other => anyhow::bail!("unknown argument: {other}"),
        }
    }

    Ok(CliArgs {
        headless,
        once,
        use_mock,
        theme_path,
        scale_factor,
    })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let cli = parse_args()?;
    let manifest = load_theme_manifest(cli.theme_path.as_deref());
    let backend: Box<dyn AudioControlBackend> = if cli.use_mock || cli.headless {
        Box::new(MockAudioBackend::new())
    } else {
        Box::new(PipeWireBackend::new())
    };

    let mut app = AudioMixerWindow::new(manifest, backend);
    let (w, h) = app.initial_size();

    if cli.headless || cli.once {
        let pixmap = WindowHost::render_once_headless(&mut app, w, h, cli.scale_factor)?;
        info!(
            theme = %app.manifest().name,
            width = pixmap.width(),
            height = pixmap.height(),
            scale = cli.scale_factor,
            sinks = app.sinks().len(),
            sources = app.sources().len(),
            "krystal-audio headless frame rendered"
        );
        return Ok(());
    }

    info!(theme = %app.manifest().name, "krystal-audio launching Wayland WindowHost");
    WindowHost::run(app)?;
    Ok(())
}
