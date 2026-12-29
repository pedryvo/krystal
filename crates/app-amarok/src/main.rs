use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::Result;
use app_amarok::db::MusicLibrary;
use app_amarok::live::{LiveAmarokApp, default_socket_path, serve_ipc_socket};
use theme_engine::{ThemeManifest, WindowHost};
use tokio::sync::{Mutex, watch};
use tracing::{info, warn};

fn load_default_theme() -> ThemeManifest {
    let path = Path::new("themes/plastik.toml");
    if let Ok(raw) = std::fs::read_to_string(path)
        && let Ok(manifest) = ThemeManifest::from_toml_str(&raw)
    {
        return manifest;
    }
    ThemeManifest::plastik_2026()
}

struct CliArgs {
    headless: bool,
    once: bool,
    ipc_only: bool,
    music_dir: Option<PathBuf>,
    db_path: Option<PathBuf>,
    plugins_dir: Option<PathBuf>,
    socket_path: PathBuf,
}

fn parse_args() -> Result<CliArgs> {
    let mut headless = false;
    let mut once = false;
    let mut ipc_only = false;
    let mut music_dir = None;
    let mut db_path = None;
    let mut plugins_dir = Path::new("plugins")
        .is_dir()
        .then(|| PathBuf::from("plugins"));
    let mut socket_path = default_socket_path();

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--once" => once = true,
            "--ipc-only" => ipc_only = true,
            "--music-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--music-dir requires a path"))?;
                music_dir = Some(PathBuf::from(val));
            }
            "--db-path" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--db-path requires a path"))?;
                db_path = Some(PathBuf::from(val));
            }
            "--plugins-dir" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--plugins-dir requires a path"))?;
                plugins_dir = Some(PathBuf::from(val));
            }
            "--socket" => {
                let val = args
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--socket requires a path"))?;
                socket_path = PathBuf::from(val);
            }
            other => {
                anyhow::bail!("unknown argument: {other}");
            }
        }
    }

    Ok(CliArgs {
        headless,
        once,
        ipc_only,
        music_dir,
        db_path,
        plugins_dir,
        socket_path,
    })
}

fn main() -> Result<()> {
    tracing_subscriber::fmt::init();

    let cli = parse_args()?;
    let manifest = load_default_theme();

    let mut library = match &cli.db_path {
        Some(path) => MusicLibrary::open(path)?,
        None => {
            let default_db = std::env::var_os("XDG_DATA_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
                .map(|d| d.join("kadenza").join("library.db"));
            if let Some(db_path) = default_db {
                if let Some(parent) = db_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                MusicLibrary::open(&db_path).or_else(|_| MusicLibrary::open_in_memory())?
            } else {
                MusicLibrary::open_in_memory()?
            }
        }
    };

    if let Some(dir) = &cli.music_dir {
        let summary = library.scan_directory(dir)?;
        info!(
            dir = %dir.display(),
            scanned = summary.scanned_files,
            indexed = summary.indexed_tracks,
            skipped = summary.skipped_files,
            "scanned music directory into SQLite library"
        );
    }

    let mut app = if cli.headless {
        let mut app = LiveAmarokApp::new_headless(library, manifest, 1.0);
        if let Some(dir) = &cli.plugins_dir
            && let Err(err) = app.init_plugins(dir)
        {
            warn!(error = %err, dir = %dir.display(), "failed to initialize amarok plugins");
        }
        app
    } else {
        LiveAmarokApp::new(library, manifest, 1.0, cli.plugins_dir.as_deref())
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(app.refresh_context_panels());
    let pixmap = app.ui.render_offscreen()?;

    info!(
        theme = %app.ui.manifest().name,
        headless = cli.headless,
        width = pixmap.width(),
        height = pixmap.height(),
        tracks = app.ui.playlist.len(),
        plugin_slots = app.ui.plugin_panels.len(),
        socket = %cli.socket_path.display(),
        "app-amarok live runtime initialized"
    );

    if cli.headless || cli.once {
        return Ok(());
    }

    if !cli.ipc_only {
        drop(runtime);
        info!("app-amarok launching Wayland WindowHost");
        WindowHost::run(app)?;
        return Ok(());
    }

    let app = Rc::new(Mutex::new(app));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let local = tokio::task::LocalSet::new();
    runtime.block_on(local.run_until(async move {
        let server_app = Rc::clone(&app);
        let socket_path = cli.socket_path.clone();
        let server_handle = tokio::task::spawn_local(async move {
            if let Err(err) = serve_ipc_socket(server_app, &socket_path, shutdown_rx).await {
                warn!(error = %err, "app-amarok IPC server exited with error");
            }
        });

        tokio::signal::ctrl_c().await?;
        info!("shutting down app-amarok");
        let _ = shutdown_tx.send(true);
        let _ = server_handle.await;
        Ok::<(), anyhow::Error>(())
    }))?;

    Ok(())
}
