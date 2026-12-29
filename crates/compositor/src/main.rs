//! `krystal` Wayland compositor binary.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result, bail};
use compositor::{
    backend_drm, backend_winit,
    ipc::IpcServer,
    state::{ClientState, CompositorState},
};
use smithay::{output::Mode as OutputMode, reexports::wayland_server::Display};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BackendMode {
    Winit,
    Headless,
    Drm,
}

#[derive(Debug)]
struct CliArgs {
    backend: BackendMode,
    ipc_socket: Option<PathBuf>,
    max_ticks: Option<u64>,
}

fn parse_args() -> Result<CliArgs> {
    let mut backend = BackendMode::Winit;
    let mut ipc_socket = None;
    let mut max_ticks = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--backend" => {
                let value = args.next().context(
                    "missing value for --backend (expected 'winit', 'headless', or 'drm')",
                )?;
                backend = match value.as_str() {
                    "winit" => BackendMode::Winit,
                    "headless" => BackendMode::Headless,
                    "drm" => BackendMode::Drm,
                    other => bail!(
                        "unsupported backend '{other}' (expected 'winit', 'headless', or 'drm')"
                    ),
                };
            }
            "--headless" => {
                backend = BackendMode::Headless;
            }
            "--ipc-socket" => {
                let path = args.next().context("missing path for --ipc-socket")?;
                ipc_socket = Some(PathBuf::from(path));
            }
            "--max-ticks" => {
                let raw = args.next().context("missing value for --max-ticks")?;
                max_ticks = Some(raw.parse::<u64>().context("invalid --max-ticks integer")?);
            }
            "--help" | "-h" => {
                println!(
                    "Usage: compositor [--backend winit|headless|drm] [--headless] [--ipc-socket PATH] [--max-ticks N]"
                );
                std::process::exit(0);
            }
            other => bail!("unknown argument '{other}'"),
        }
    }

    Ok(CliArgs {
        backend,
        ipc_socket,
        max_ticks,
    })
}

fn run_headless(ipc_socket_path: Option<PathBuf>, max_ticks: Option<u64>) -> Result<()> {
    let mut display: Display<CompositorState> = Display::new().context("create Wayland display")?;
    let dh = display.handle();

    let mut state = CompositorState::new(&dh);
    state.add_output(
        "HEADLESS-1",
        OutputMode {
            size: (1920, 1080).into(),
            refresh: 60_000,
        },
        1.0,
        (0, 0).into(),
    );

    let (listener, socket_name) = compositor::state::bind_wayland_socket()?;
    info!(wayland_display = %socket_name, "headless Wayland compositor socket bound");

    let ipc_path = ipc_socket_path.unwrap_or_else(IpcServer::default_socket_path);
    let mut ipc_server = IpcServer::bind(ipc_path)?;

    let mut ticks: u64 = 0;
    while state.running {
        if let Some(limit) = max_ticks
            && ticks >= limit
        {
            break;
        }
        ticks += 1;

        while let Some(stream) = listener.accept()? {
            if let Err(err) = display
                .handle()
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                warn!(?err, "failed to insert headless Wayland client");
            }
        }

        ipc_server.poll(&mut state);
        display.dispatch_clients(&mut state)?;
        state.send_frames(0);
        state.fulfill_screencopy_requests(0);
        state.space.refresh();
        display.flush_clients()?;

        std::thread::sleep(Duration::from_millis(16));
    }

    Ok(())
}

fn main() -> Result<()> {
    std::panic::set_hook(Box::new(|info| {
        eprintln!("FATAL PANIC in krystal-compositor: {info}");
    }));

    tracing_subscriber::fmt()
        .with_target(true)
        .with_ansi(false)
        .init();

    let cli = parse_args()?;
    info!(
        backend = ?cli.backend,
        wayland_display = ?std::env::var("WAYLAND_DISPLAY").ok(),
        xdg_runtime_dir = ?std::env::var("XDG_RUNTIME_DIR").ok(),
        xdg_seat = ?std::env::var("XDG_SEAT").ok(),
        xdg_vtnr = ?std::env::var("XDG_VTNR").ok(),
        libseat_backend = ?std::env::var("LIBSEAT_BACKEND").ok(),
        "starting krystal-compositor"
    );

    let result = match cli.backend {
        BackendMode::Winit => backend_winit::run_winit(cli.ipc_socket),
        BackendMode::Headless => run_headless(cli.ipc_socket, cli.max_ticks),
        BackendMode::Drm => backend_drm::run_drm(cli.ipc_socket),
    };
    if let Err(ref err) = result {
        tracing::error!(error = ?err, "krystal-compositor exited with fatal error");
    }
    result
}
