//! `kde35-displays` — HyprMonFG-inspired Multi-Monitor Arrangement & HiDPI Configurator.

use std::{fs, path::PathBuf};

use anyhow::{Context, Result, bail};
use compositor::displays::{DisplayConfigManager, DisplayManagerWindow};
use theme_engine::{ThemeManifest, WindowHost};
use tracing::info;

#[derive(Debug)]
struct CliArgs {
    headless: bool,
    scale: f32,
    theme: Option<PathBuf>,
    config: Option<PathBuf>,
    ipc_socket: Option<PathBuf>,
}

impl CliArgs {
    fn parse() -> Result<Self> {
        let mut headless = false;
        let mut scale = 1.0_f32;
        let mut theme = None;
        let mut config = None;
        let mut ipc_socket = None;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--headless" => headless = true,
                "--scale" => {
                    let raw = args.next().context("missing value for --scale")?;
                    scale = raw.parse::<f32>().context("invalid --scale float")?;
                    if !scale.is_finite() || scale <= 0.0 {
                        bail!("--scale must be positive");
                    }
                }
                "--theme" => {
                    let raw = args.next().context("missing path for --theme")?;
                    theme = Some(PathBuf::from(raw));
                }
                "--config" => {
                    let raw = args.next().context("missing path for --config")?;
                    config = Some(PathBuf::from(raw));
                }
                "--ipc-socket" => {
                    let raw = args.next().context("missing path for --ipc-socket")?;
                    ipc_socket = Some(PathBuf::from(raw));
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: kde35-displays [--headless] [--scale FACTOR] [--theme PATH] [--config PATH] [--ipc-socket PATH]"
                    );
                    std::process::exit(0);
                }
                other => bail!("unknown argument '{other}'"),
            }
        }

        Ok(Self {
            headless,
            scale,
            theme,
            config,
            ipc_socket,
        })
    }
}

fn load_manifest(path: Option<&PathBuf>) -> Result<ThemeManifest> {
    if let Some(p) = path {
        let raw = fs::read_to_string(p).with_context(|| format!("read theme {}", p.display()))?;
        return ThemeManifest::from_toml_str(&raw)
            .with_context(|| format!("parse theme {}", p.display()));
    }
    Ok(ThemeManifest::plastik_2026())
}

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = CliArgs::parse()?;

    let manifest = load_manifest(cli.theme.as_ref())?;
    let cfg_path = cli
        .config
        .clone()
        .unwrap_or_else(DisplayConfigManager::default_config_path);

    let manager = if cfg_path.exists() {
        DisplayConfigManager::load_from_path(&cfg_path).unwrap_or_else(|_| {
            DisplayConfigManager::demo_dual_setup()
        })
    } else {
        DisplayConfigManager::demo_dual_setup()
    };

    let mut window = DisplayManagerWindow::new(manager, manifest);
    window.set_paths(cli.ipc_socket, Some(cfg_path));

    if cli.headless {
        let pixmap = WindowHost::render_once_headless(&mut window, 960, 680, cli.scale)?;
        println!(
            "{{\"status\":\"ok\",\"width\":{},\"height\":{},\"scale\":{},\"monitors\":{}}}",
            pixmap.width(),
            pixmap.height(),
            cli.scale,
            window.manager().monitors().len()
        );
        return Ok(());
    }

    info!("kde35-displays launching Wayland WindowHost");
    WindowHost::run(window)?;
    Ok(())
}
