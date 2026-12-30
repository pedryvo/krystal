use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, bail};
use app_files::live::{HeadlessSummary, LiveFileManager, serve_ipc_socket};
use theme_engine::{RenderContext, ThemeManifest, WindowHost};
use tokio::sync::Mutex;
use tracing::info;

#[derive(Debug)]
struct CliArgs {
    headless: bool,
    ipc_only: bool,
    root: PathBuf,
    ipc_socket: Option<PathBuf>,
    plugins_dir: Option<PathBuf>,
    scale: f32,
}

impl CliArgs {
    fn parse() -> Result<Self> {
        let mut headless = false;
        let mut ipc_only = false;
        let mut root = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        let mut ipc_socket = None;
        let mut plugins_dir = None;
        let mut scale = 1.0_f32;

        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--headless" => headless = true,
                "--ipc-only" => ipc_only = true,
                "--root" => {
                    let val = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing value for --root"))?;
                    root = PathBuf::from(val);
                }
                "--ipc-socket" => {
                    let val = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing value for --ipc-socket"))?;
                    ipc_socket = Some(PathBuf::from(val));
                }
                "--plugins-dir" => {
                    let val = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing value for --plugins-dir"))?;
                    plugins_dir = Some(PathBuf::from(val));
                }
                "--scale" => {
                    let val = args
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing value for --scale"))?;
                    scale = val.parse::<f32>()?;
                    if scale <= 0.0 {
                        bail!("--scale must be positive");
                    }
                }
                "--help" | "-h" => {
                    println!(
                        "Usage: krate [--headless] [--ipc-only] [--root PATH] [--ipc-socket PATH] [--plugins-dir PATH] [--scale FACTOR]"
                    );
                    std::process::exit(0);
                }
                other => bail!("unknown argument: {other}"),
            }
        }

        Ok(Self {
            headless,
            ipc_only,
            root,
            ipc_socket,
            plugins_dir,
            scale,
        })
    }
}

fn default_ipc_socket_path() -> PathBuf {
    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = runtime_dir.join("krystal");
    let _ = std::fs::create_dir_all(&dir);
    dir.join("app-files.sock")
}

fn load_default_manifest() -> ThemeManifest {
    ThemeManifest::load_active_or_aero()
}

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();
    let cli = CliArgs::parse()?;

    let manifest = load_default_manifest();
    let ctx = RenderContext::new(cli.scale, 1280, 800);
    let mut manager = LiveFileManager::new(&cli.root, manifest, ctx)?;
    if let Some(dir) = cli.plugins_dir {
        manager.set_plugins_dir(dir);
    }

    if cli.headless {
        let pixmap = manager.render_offscreen()?;
        let summary = HeadlessSummary {
            width: pixmap.width(),
            height: pixmap.height(),
            tabs: manager.state.tabs().len(),
            active_path: manager.state.active_tab().current_path.clone(),
            entries: manager.state.active_tab().entries.len(),
        };
        info!(
            width = summary.width,
            height = summary.height,
            tabs = summary.tabs,
            active_path = %summary.active_path.display(),
            entries = summary.entries,
            "app-files headless render succeeded"
        );
        return Ok(());
    }

    if !cli.ipc_only {
        info!(
            active_path = %cli.root.display(),
            "app-files launching Wayland WindowHost"
        );
        WindowHost::run(manager)?;
        return Ok(());
    }

    let socket_path = cli.ipc_socket.unwrap_or_else(default_ipc_socket_path);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async move {
        let shared = Arc::new(Mutex::new(manager));

        // Poll FsWatcher events periodically in IPC-only daemon mode.
        let watcher_mgr = Arc::clone(&shared);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
            loop {
                interval.tick().await;
                let mut guard = watcher_mgr.lock().await;
                let _ = guard.poll_fs_events();
            }
        });

        info!(
            active_path = %cli.root.display(),
            socket = %socket_path.display(),
            "app-files IPC controller running"
        );

        tokio::select! {
            res = serve_ipc_socket(Arc::clone(&shared), &socket_path) => {
                res?;
            }
            _ = tokio::signal::ctrl_c() => {
                info!("app-files shutting down on Ctrl-C");
            }
        }

        Ok::<(), anyhow::Error>(())
    })
}
