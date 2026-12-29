//! Non-blocking Unix domain socket JSON-RPC 2.0 IPC server for `compositor`.

use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use krystal_protocol::{
    TileDirection,
    ipc::{IpcError, IpcNotification, IpcRequest, IpcResponse, error_codes},
    security::{current_uid, verify_peer_uid},
};
use serde::Deserialize;
use serde_json::json;
use smithay::{
    output::Mode as OutputMode,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{Rectangle, Transform as SmithayTransform},
};
use theme_engine::{ThemeLoader, ThemeManifest};
use tracing::{debug, info, warn};

use crate::{
    events::{DesktopEvent, EventStreamServer},
    state::CompositorState,
};

/// Non-blocking JSON-RPC 2.0 Unix socket server for compositor control and testing.
pub struct IpcServer {
    socket_path: PathBuf,
    listener: UnixListener,
    event_stream: EventStreamServer,
}

impl IpcServer {
    /// Resolves the default compositor socket path (`$XDG_RUNTIME_DIR/krystal/compositor.sock`).
    #[must_use]
    pub fn default_socket_path() -> PathBuf {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(runtime_dir)
                .join("krystal")
                .join("compositor.sock")
        } else {
            PathBuf::from("/tmp/krystal-compositor.sock")
        }
    }

    /// Binds a non-blocking Unix socket listener at `socket_path`.
    pub fn bind(socket_path: PathBuf) -> Result<Self> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create IPC socket directory {}", parent.display()))?;
        }
        if socket_path.exists() {
            fs::remove_file(&socket_path)
                .with_context(|| format!("remove stale IPC socket {}", socket_path.display()))?;
        }

        let listener = UnixListener::bind(&socket_path)
            .with_context(|| format!("bind IPC socket {}", socket_path.display()))?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)).with_context(
            || {
                format!(
                    "set 0600 permissions on IPC socket {}",
                    socket_path.display()
                )
            },
        )?;
        listener
            .set_nonblocking(true)
            .context("set IPC listener non-blocking")?;

        let events_path = EventStreamServer::socket_path_for_ipc(&socket_path);
        let event_stream = EventStreamServer::bind(events_path)?;

        info!(path = %socket_path.display(), "compositor IPC socket listening");
        Ok(Self {
            socket_path,
            listener,
            event_stream,
        })
    }

    /// Returns the bound socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the bound `events.sock` path.
    #[must_use]
    pub fn events_socket_path(&self) -> &Path {
        self.event_stream.socket_path()
    }

    /// Returns a reference to the underlying [`EventStreamServer`].
    #[must_use]
    pub fn event_stream(&self) -> &EventStreamServer {
        &self.event_stream
    }

    /// Returns a mutable reference to the underlying [`EventStreamServer`].
    pub fn event_stream_mut(&mut self) -> &mut EventStreamServer {
        &mut self.event_stream
    }

    /// Polls for incoming IPC connections, processes JSON-RPC requests, and broadcasts queued [`DesktopEvent`]s.
    pub fn poll(&mut self, state: &mut CompositorState) {
        self.event_stream.accept_pending();
        let expected_uid = current_uid();
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    if let Err(err) = verify_ipc_peer(&stream, expected_uid) {
                        warn!(%err, expected_uid, "rejecting unauthorized IPC connection");
                        let _ = reject_unauthorized_connection(stream, &err.to_string());
                        continue;
                    }
                    if let Err(err) = handle_connection(stream, state) {
                        warn!(?err, "failed to handle IPC connection");
                    }
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) => {
                    warn!(?err, "IPC accept error");
                    break;
                }
            }
        }
        let events = state.take_events();
        self.event_stream.broadcast_all(&events);
    }
}

fn verify_ipc_peer(
    stream: &UnixStream,
    expected_uid: u32,
) -> Result<u32, krystal_protocol::security::SecurityError> {
    verify_peer_uid(stream, expected_uid)
}

fn reject_unauthorized_connection(mut stream: UnixStream, message: &str) -> Result<()> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_write_timeout(Some(Duration::from_millis(50)));
    let response = IpcResponse::err(
        None,
        IpcError::new(error_codes::PERMISSION_DENIED, message.to_string()),
    );
    let encoded = serde_json::to_string(&response)?;
    stream.write_all(encoded.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(())
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        if self.socket_path.exists() {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

fn handle_connection(stream: UnixStream, state: &mut CompositorState) -> Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut line = String::new();

    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(err)
                if err.kind() == ErrorKind::WouldBlock || err.kind() == ErrorKind::TimedOut =>
            {
                break;
            }
            Err(err) => return Err(err.into()),
        }
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            if let Ok(req) = serde_json::from_str::<IpcRequest>(trimmed) {
                let response = match req.validate() {
                    Ok(()) => handle_request(state, &req),
                    Err(err) => IpcResponse::err(
                        Some(req.id),
                        IpcError::new(error_codes::INVALID_REQUEST, err.to_string()),
                    ),
                };

                let encoded = serde_json::to_string(&response)?;
                writer.write_all(encoded.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            } else if let Ok(notif) = serde_json::from_str::<IpcNotification>(trimmed) {
                handle_notification(state, &notif);
            } else {
                let response = IpcResponse::err(
                    None,
                    IpcError::new(error_codes::PARSE_ERROR, "invalid JSON-RPC payload"),
                );
                let encoded = serde_json::to_string(&response)?;
                writer.write_all(encoded.as_bytes())?;
                writer.write_all(b"\n")?;
                writer.flush()?;
            }
        }
    }

    Ok(())
}

#[derive(Debug, Deserialize)]
struct WindowListParams {
    workspace: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct WindowIdParams {
    window_id: u64,
}

#[derive(Debug, Deserialize)]
struct WindowTileParams {
    window_id: u64,
    direction: TileDirection,
}

#[derive(Debug, Deserialize)]
struct WorkspaceSwitchParams {
    workspace: u32,
}

#[derive(Debug, Deserialize, Default)]
struct DesktopAnimationParams {
    #[serde(default)]
    animation: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DispatchParams {
    action: String,
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct OutputConfigureParams {
    name: String,
    width: i32,
    height: i32,
    refresh_mhz: i32,
    logical_x: i32,
    logical_y: i32,
    scale_factor: f64,
    #[serde(default)]
    transform: Option<String>,
    #[serde(default)]
    vrr_enabled: Option<bool>,
    #[serde(default)]
    primary: Option<bool>,
    #[serde(default)]
    mirror_of: Option<String>,
}

fn parse_smithay_transform(raw: Option<&str>) -> SmithayTransform {
    match raw.unwrap_or("normal") {
        "rotate_90" | "90" => SmithayTransform::_90,
        "rotate_180" | "180" => SmithayTransform::_180,
        "rotate_270" | "270" => SmithayTransform::_270,
        _ => SmithayTransform::Normal,
    }
}

#[derive(Debug, Deserialize, Default)]
struct EffectsSetParams {
    #[serde(default)]
    effect: Option<String>,
    #[serde(default)]
    preset: Option<String>,
    #[serde(default)]
    stiffness: Option<f32>,
    #[serde(default)]
    friction: Option<f32>,
    #[serde(default)]
    max_offset_px: Option<f32>,
}

#[derive(Debug, Deserialize, Default)]
struct ThemeReloadedParams {
    #[serde(default)]
    theme_id: Option<String>,
    #[serde(default)]
    theme_name: Option<String>,
    #[serde(default)]
    revision: Option<u64>,
    #[serde(default)]
    manifest_path: Option<PathBuf>,
}

fn load_theme_manifest_for_reload(
    theme_id: &str,
    manifest_path: Option<&Path>,
) -> Option<ThemeManifest> {
    if let Some(path) = manifest_path
        && path.is_file()
        && let Ok(manifest) = ThemeLoader::load_from_file(path)
    {
        return Some(manifest);
    }

    let mut candidates = Vec::new();
    let filename = format!("{theme_id}.toml");
    if let Ok(xdg_config) = std::env::var("XDG_CONFIG_HOME") {
        candidates.push(
            PathBuf::from(xdg_config)
                .join("krystal/themes")
                .join(&filename),
        );
    }
    if let Ok(home) = std::env::var("HOME") {
        let home = PathBuf::from(home);
        candidates.push(home.join(".config/krystal/themes").join(&filename));
        candidates.push(home.join(".local/share/krystal/themes").join(&filename));
    }
    if let Ok(xdg_data) = std::env::var("XDG_DATA_HOME") {
        candidates.push(
            PathBuf::from(xdg_data)
                .join("krystal/themes")
                .join(&filename),
        );
    }
    candidates.push(PathBuf::from("/usr/share/krystal/themes").join(&filename));
    candidates.push(PathBuf::from("assets/themes").join(&filename));
    candidates.push(PathBuf::from("themes").join(&filename));

    for path in candidates {
        if path.is_file() {
            match ThemeLoader::load_from_file(&path) {
                Ok(manifest) => return Some(manifest),
                Err(err) => {
                    warn!(path = %path.display(), %err, "failed to load ThemeManifest on reload");
                }
            }
        }
    }

    None
}

fn handle_notification(state: &mut CompositorState, notif: &IpcNotification) {
    if notif.method == "theme.reloaded" {
        let params: ThemeReloadedParams =
            serde_json::from_value(notif.params.clone().unwrap_or(serde_json::Value::Null))
                .unwrap_or_default();
        let revision = params
            .revision
            .unwrap_or_else(|| state.theme_revision.saturating_add(1));
        state.theme_revision = revision;
        let requested_id = params
            .theme_id
            .clone()
            .unwrap_or_else(|| state.theme.id.clone());

        if let Some(manifest) =
            load_theme_manifest_for_reload(&requested_id, params.manifest_path.as_deref())
        {
            info!(
                theme_id = %manifest.id,
                theme_name = %manifest.name,
                revision,
                "reloaded ThemeManifest in compositor state"
            );
            state.theme = manifest;
        } else if requested_id != state.theme.id {
            state.theme.id = requested_id.clone();
            if let Some(name) = &params.theme_name {
                state.theme.name = name.clone();
            }
        }

        let theme_id = params.theme_id.unwrap_or_else(|| state.theme.id.clone());
        let theme_name = params.theme_name.unwrap_or_else(|| {
            if state.theme.id == theme_id {
                state.theme.name.clone()
            } else {
                theme_id.clone()
            }
        });
        state.push_event(DesktopEvent::ThemeReloaded {
            theme_id,
            theme_name,
            revision,
        });
    }
}

/// Dispatches a validated JSON-RPC 2.0 request against [`CompositorState`].
pub fn handle_request(state: &mut CompositorState, req: &IpcRequest) -> IpcResponse {
    debug!(method = %req.method, "dispatching compositor IPC request");

    match req.method.as_str() {
        "compositor.health.ping" => IpcResponse::ok(
            req.id.clone(),
            json!({
                "status": "ok",
                "active_workspace": state.active_workspace,
                "window_count": state.windows.len(),
                "output_count": state.outputs.len(),
            }),
        ),
        "compositor.shutdown" => {
            state.running = false;
            IpcResponse::ok(req.id.clone(), json!({ "shutting_down": true }))
        }
        "compositor.window.list" => {
            let params: WindowListParams = if req.params.is_null() {
                WindowListParams { workspace: None }
            } else {
                match serde_json::from_value(req.params.clone()) {
                    Ok(p) => p,
                    Err(err) => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                        );
                    }
                }
            };
            let windows = state.list_windows(params.workspace);
            IpcResponse::ok(req.id.clone(), json!({ "windows": windows }))
        }
        "compositor.window.focus" => {
            let params: WindowIdParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let focused = state.focus_window(params.window_id);
            IpcResponse::ok(
                req.id.clone(),
                json!({ "focused": focused, "window_id": params.window_id }),
            )
        }
        "compositor.window.close" => {
            let params: WindowIdParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let closed = state.close_window(params.window_id);
            IpcResponse::ok(
                req.id.clone(),
                json!({ "closed": closed, "window_id": params.window_id }),
            )
        }
        "compositor.window.tile" => {
            let params: WindowTileParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let Some((output_w, output_h)) = state
                .outputs
                .first()
                .and_then(|o| o.current_mode().map(|m| (m.size.w, m.size.h)))
                .or(Some((1920, 1080)))
            else {
                unreachable!()
            };
            let scale = state.primary_scale_factor().max(0.5);
            let logical_w = ((f64::from(output_w) / scale).round() as i32).max(2);
            let logical_h = ((f64::from(output_h) / scale).round() as i32).max(2);

            let rect = match params.direction {
                TileDirection::Left => {
                    Rectangle::new((0, 0).into(), (logical_w / 2, logical_h).into())
                }
                TileDirection::Right => Rectangle::new(
                    (logical_w / 2, 0).into(),
                    (logical_w - logical_w / 2, logical_h).into(),
                ),
                TileDirection::Up => {
                    Rectangle::new((0, 0).into(), (logical_w, logical_h / 2).into())
                }
                TileDirection::Down => Rectangle::new(
                    (0, logical_h / 2).into(),
                    (logical_w, logical_h - logical_h / 2).into(),
                ),
                TileDirection::Grid | TileDirection::MasterStack => {
                    Rectangle::new((0, 0).into(), (logical_w / 2, logical_h).into())
                }
            };

            let tiled_info =
                if let Some(win) = state.windows.iter_mut().find(|w| w.id == params.window_id) {
                    win.floating = false;
                    win.geometry = rect;
                    let wl_win = win.window.clone();
                    let info = win.to_window_info(state.focused_window_id == Some(win.id), scale);
                    if let Some(wl_win) = wl_win {
                        state.space.map_element(wl_win.clone(), rect.loc, false);
                        if let Some(toplevel) = wl_win.toplevel() {
                            toplevel.with_pending_state(|s| {
                                s.size = Some(rect.size);
                                s.states.set(xdg_toplevel::State::TiledLeft);
                            });
                            toplevel.send_pending_configure();
                        }
                    }
                    Some(info)
                } else {
                    None
                };

            IpcResponse::ok(
                req.id.clone(),
                json!({
                    "tiled": tiled_info.is_some(),
                    "window_id": params.window_id,
                    "direction": params.direction,
                    "window": tiled_info,
                }),
            )
        }
        "compositor.workspace.switch" => {
            let params: WorkspaceSwitchParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let (previous, current) = state.switch_workspace(params.workspace);
            IpcResponse::ok(
                req.id.clone(),
                json!({
                    "previous": previous,
                    "current": current,
                    "animation": state.desktop_switch_animation.as_str(),
                }),
            )
        }
        "compositor.desktop.animation" => {
            let params: DesktopAnimationParams = if req.params.is_null() {
                DesktopAnimationParams::default()
            } else {
                match serde_json::from_value(req.params.clone()) {
                    Ok(p) => p,
                    Err(err) => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                        );
                    }
                }
            };
            if let Some(anim_str) = params.animation {
                let Some(parsed) =
                    crate::virtual_desktops::DesktopSwitchAnimation::from_cli_str(&anim_str)
                else {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(
                            error_codes::INVALID_PARAMS,
                            format!("unknown desktop switch animation: {anim_str}"),
                        ),
                    );
                };
                state.desktop_switch_animation = parsed;
            }
            IpcResponse::ok(
                req.id.clone(),
                json!({
                    "animation": state.desktop_switch_animation.as_str(),
                    "label": state.desktop_switch_animation.label(),
                }),
            )
        }
        "compositor.effects.set" => {
            let params: EffectsSetParams = if req.params.is_null() {
                EffectsSetParams::default()
            } else {
                match serde_json::from_value(req.params.clone()) {
                    Ok(p) => p,
                    Err(err) => {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                        );
                    }
                }
            };
            if let Some(effect_str) = params.effect {
                let Some(parsed) = crate::wobbly::WindowEffectStyle::from_cli_str(&effect_str)
                else {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(
                            error_codes::INVALID_PARAMS,
                            format!("unknown window effect style: {effect_str}"),
                        ),
                    );
                };
                state.wobbly_manager.set_effect_style(parsed);
            }
            if let Some(preset_str) = params.preset {
                if let Some(parsed) = crate::wobbly::WobblyPreset::from_cli_str(&preset_str) {
                    state.wobbly_manager.set_preset(parsed);
                } else if preset_str.trim().eq_ignore_ascii_case("custom") {
                    let current = state.wobbly_manager.preset().params();
                    state
                        .wobbly_manager
                        .set_preset(crate::wobbly::WobblyPreset::Custom {
                            stiffness: params.stiffness.unwrap_or(current.stiffness),
                            friction: params.friction.unwrap_or(current.friction),
                            max_offset_px: params.max_offset_px.unwrap_or(current.max_offset_px),
                        });
                } else {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(
                            error_codes::INVALID_PARAMS,
                            format!("unknown wobbly preset: {preset_str}"),
                        ),
                    );
                }
            }
            if params.stiffness.is_some()
                || params.friction.is_some()
                || params.max_offset_px.is_some()
            {
                let current = state.wobbly_manager.preset().params();
                state
                    .wobbly_manager
                    .set_preset(crate::wobbly::WobblyPreset::Custom {
                        stiffness: params.stiffness.unwrap_or(current.stiffness),
                        friction: params.friction.unwrap_or(current.friction),
                        max_offset_px: params.max_offset_px.unwrap_or(current.max_offset_px),
                    });
            }
            let active_params = state.wobbly_manager.preset().params();
            IpcResponse::ok(
                req.id.clone(),
                json!({
                    "effect": state.wobbly_manager.effect_style().as_str(),
                    "label": state.wobbly_manager.effect_style().label(),
                    "enabled": state.wobbly_manager.enabled(),
                    "preset": state.wobbly_manager.preset().as_str(),
                    "preset_label": state.wobbly_manager.preset().label(),
                    "stiffness": active_params.stiffness,
                    "friction": active_params.friction,
                    "max_offset_px": active_params.max_offset_px,
                }),
            )
        }
        "compositor.output.configure" => {
            let params: OutputConfigureParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            if params.width <= 0
                || params.height <= 0
                || !params.scale_factor.is_finite()
                || params.scale_factor <= 0.0
            {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        "output width, height, and scale_factor must be positive",
                    ),
                );
            }
            let transform = parse_smithay_transform(params.transform.as_deref());
            let mode = OutputMode {
                size: (params.width, params.height).into(),
                refresh: params.refresh_mhz,
            };
            let output = state.configure_output(
                &params.name,
                mode,
                params.scale_factor,
                transform,
                (params.logical_x, params.logical_y).into(),
            );
            IpcResponse::ok(
                req.id.clone(),
                json!({
                    "configured": true,
                    "name": output.name(),
                    "logical_x": params.logical_x,
                    "logical_y": params.logical_y,
                    "scale_factor": params.scale_factor,
                    "vrr_enabled": params.vrr_enabled.unwrap_or(false),
                    "primary": params.primary.unwrap_or(false),
                    "mirror_of": params.mirror_of,
                }),
            )
        }
        "compositor.dispatch" => {
            let params: DispatchParams = match serde_json::from_value(req.params.clone()) {
                Ok(p) => p,
                Err(err) => {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INVALID_PARAMS, err.to_string()),
                    );
                }
            };
            let action = params.action.trim().to_ascii_lowercase().replace('-', "_");
            match action.as_str() {
                "toggle_scratchpad" | "togglespecialworkspace" | "scratchpad_toggle" => {
                    let visible = state.scratchpad.toggle_scratchpad();
                    IpcResponse::ok(
                        req.id.clone(),
                        json!({
                            "dispatched": true,
                            "action": action,
                            "visible": visible,
                            "active_desktop": state.scratchpad.active_desktop(),
                            "windows": state.scratchpad.windows(),
                        }),
                    )
                }
                "move_to_scratchpad" | "movetoscratchpad" | "scratchpad_move" => {
                    let target_id = if let Some(raw_id) = params.args.first() {
                        match raw_id.parse::<u64>() {
                            Ok(id) => Some(id),
                            Err(err) => {
                                return IpcResponse::err(
                                    Some(req.id.clone()),
                                    IpcError::new(
                                        error_codes::INVALID_PARAMS,
                                        format!("invalid window_id '{raw_id}': {err}"),
                                    ),
                                );
                            }
                        }
                    } else {
                        state.focused_window_id
                    };
                    let Some(window_id) = target_id else {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(
                                error_codes::INVALID_PARAMS,
                                "no window_id provided and no focused window",
                            ),
                        );
                    };
                    let added = state.scratchpad.move_window_to_scratchpad(window_id);
                    IpcResponse::ok(
                        req.id.clone(),
                        json!({
                            "dispatched": true,
                            "action": action,
                            "window_id": window_id,
                            "added": added,
                            "windows": state.scratchpad.windows(),
                        }),
                    )
                }
                "workspace" | "switch_desktop" => {
                    let Some(raw_ws) = params.args.first() else {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(error_codes::INVALID_PARAMS, "workspace id required"),
                        );
                    };
                    let Ok(ws) = raw_ws.parse::<u32>() else {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(
                                error_codes::INVALID_PARAMS,
                                format!("invalid workspace id '{raw_ws}'"),
                            ),
                        );
                    };
                    let (previous, current) = state.switch_workspace(ws);
                    IpcResponse::ok(
                        req.id.clone(),
                        json!({
                            "dispatched": true,
                            "action": action,
                            "previous": previous,
                            "current": current,
                        }),
                    )
                }
                "close_window" | "killactive" => {
                    let target_id = params
                        .args
                        .first()
                        .and_then(|s| s.parse::<u64>().ok())
                        .or(state.focused_window_id);
                    let closed = target_id.is_some_and(|id| state.close_window(id));
                    IpcResponse::ok(
                        req.id.clone(),
                        json!({
                            "dispatched": true,
                            "action": action,
                            "closed": closed,
                            "window_id": target_id,
                        }),
                    )
                }
                "focus_window" => {
                    let Some(raw_id) = params.args.first() else {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(error_codes::INVALID_PARAMS, "window_id required"),
                        );
                    };
                    let Ok(id) = raw_id.parse::<u64>() else {
                        return IpcResponse::err(
                            Some(req.id.clone()),
                            IpcError::new(
                                error_codes::INVALID_PARAMS,
                                format!("invalid window_id '{raw_id}'"),
                            ),
                        );
                    };
                    let focused = state.focus_window(id);
                    IpcResponse::ok(
                        req.id.clone(),
                        json!({
                            "dispatched": true,
                            "action": action,
                            "focused": focused,
                            "window_id": id,
                        }),
                    )
                }
                other => IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("unknown dispatch action '{other}'"),
                    ),
                ),
            }
        }
        _ => IpcResponse::err(
            Some(req.id.clone()),
            IpcError::new(
                error_codes::METHOD_NOT_FOUND,
                format!("unknown compositor method '{}'", req.method),
            ),
        ),
    }
}

/// Parses a `#RRGGBB` or `#RRGGBBAA` hex color token into `[f32; 4]` RGBA components.
#[must_use]
pub fn parse_hex_color(hex: &str) -> [f32; 4] {
    let stripped = hex.trim_start_matches('#');
    let parse_byte = |range: std::ops::Range<usize>| -> f32 {
        stripped
            .get(range)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .map_or(0.0, |v| f32::from(v) / 255.0)
    };
    match stripped.len() {
        6 => [parse_byte(0..2), parse_byte(2..4), parse_byte(4..6), 1.0],
        8 => [
            parse_byte(0..2),
            parse_byte(2..4),
            parse_byte(4..6),
            parse_byte(6..8),
        ],
        _ => [0.0, 0.0, 0.0, 1.0],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use smithay::reexports::wayland_server::Display;
    use smithay::utils::Rectangle;

    #[test]
    fn ipc_window_list_and_workspace_switch() {
        let display: Display<CompositorState> = Display::new().unwrap();
        let mut state = CompositorState::new(&display.handle());
        let id = state.register_headless_window(
            "org.krystal.Files",
            "Files",
            Rectangle::new((0, 0).into(), (800, 600).into()),
        );

        let list_req = IpcRequest::new(1, "compositor.window.list", Value::Null);
        let list_resp = handle_request(&mut state, &list_req);
        let result = list_resp.result.expect("window.list result");
        assert_eq!(result["windows"].as_array().unwrap().len(), 1);
        assert_eq!(result["windows"][0]["id"], id);

        let switch_req =
            IpcRequest::new(2, "compositor.workspace.switch", json!({ "workspace": 3 }));
        let switch_resp = handle_request(&mut state, &switch_req);
        let sw_res = switch_resp.result.unwrap();
        assert_eq!(sw_res["previous"], 1);
        assert_eq!(sw_res["current"], 3);

        let anim_req = IpcRequest::new(
            3,
            "compositor.desktop.animation",
            json!({ "animation": "cube" }),
        );
        let anim_resp = handle_request(&mut state, &anim_req);
        assert_eq!(anim_resp.result.unwrap()["animation"], "cube_rotate");

        let move_sp_req = IpcRequest::new(
            4,
            "compositor.dispatch",
            json!({ "action": "move_to_scratchpad", "args": [id.to_string()] }),
        );
        let move_sp_resp = handle_request(&mut state, &move_sp_req);
        let move_sp_res = move_sp_resp.result.unwrap();
        assert_eq!(move_sp_res["dispatched"], true);
        assert_eq!(move_sp_res["added"], true);

        let toggle_sp_req = IpcRequest::new(
            5,
            "compositor.dispatch",
            json!({ "action": "toggle_scratchpad", "args": [] }),
        );
        let toggle_sp_resp = handle_request(&mut state, &toggle_sp_req);
        assert_eq!(toggle_sp_resp.result.unwrap()["visible"], true);
    }

    #[test]
    fn ipc_server_poll_broadcasts_state_and_theme_events_to_events_sock() {
        let dir = std::env::temp_dir().join(format!("krystal-ipc-events-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ipc_sock = dir.join("compositor.sock");

        let display: Display<CompositorState> = Display::new().unwrap();
        let mut state = CompositorState::new(&display.handle());
        let mut server = IpcServer::bind(ipc_sock.clone()).expect("bind IpcServer");

        let sub = UnixStream::connect(server.events_socket_path()).expect("connect events.sock");
        sub.set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        server.poll(&mut state);

        // Trigger window open, workspace switch, and theme.reloaded notification via IPC.
        let id = state.register_headless_window(
            "org.krystal.Amarok",
            "Amarok",
            Rectangle::new((0, 0).into(), (1000, 700).into()),
        );
        state.switch_workspace(2);
        state.close_window(id);

        let mut client = UnixStream::connect(&ipc_sock).expect("connect compositor.sock");
        let notif = IpcNotification::new(
            "theme.reloaded",
            Some(
                json!({ "theme_id": "frutiger-aero", "theme_name": "Frutiger Aero", "revision": 5 }),
            ),
        );
        let encoded = serde_json::to_string(&notif).unwrap();
        client.write_all(encoded.as_bytes()).unwrap();
        client.write_all(b"\n").unwrap();
        client.flush().unwrap();
        drop(client);

        server.poll(&mut state);

        let mut reader = BufReader::new(sub);
        let mut received = Vec::new();
        for _ in 0..5 {
            let mut line = String::new();
            let n = reader.read_line(&mut line).expect("read event line");
            assert!(n > 0);
            let ev: DesktopEvent = serde_json::from_str(line.trim()).unwrap();
            received.push(ev);
        }

        assert!(matches!(received[0], DesktopEvent::WindowOpened { .. }));
        assert!(matches!(received[1], DesktopEvent::WindowFocused { .. }));
        assert!(matches!(
            received[2],
            DesktopEvent::DesktopSwitched {
                previous: 1,
                current: 2,
                ..
            }
        ));
        assert!(matches!(received[3], DesktopEvent::WindowClosed { .. }));
        assert_eq!(
            received[4],
            DesktopEvent::ThemeReloaded {
                theme_id: "frutiger-aero".to_string(),
                theme_name: "Frutiger Aero".to_string(),
                revision: 5,
            }
        );

        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_window_tile_and_theme_reloaded_manifest() {
        let display: Display<CompositorState> = Display::new().unwrap();
        let mut state = CompositorState::new(&display.handle());
        state.add_output(
            "TEST-1",
            OutputMode {
                size: (1920, 1080).into(),
                refresh: 60_000,
            },
            1.0,
            (0, 0).into(),
        );
        let id = state.register_headless_window(
            "org.krystal.Term",
            "Terminal",
            Rectangle::new((10, 10).into(), (800, 600).into()),
        );

        let tile_req = IpcRequest::new(
            10,
            "compositor.window.tile",
            json!({ "window_id": id, "direction": "right" }),
        );
        let tile_resp = handle_request(&mut state, &tile_req);
        let tile_res = tile_resp.result.expect("window.tile result");
        assert_eq!(tile_res["tiled"], true);
        assert_eq!(tile_res["window"]["x"], 960);
        assert_eq!(tile_res["window"]["width"], 960);
        assert_eq!(tile_res["window"]["height"], 1080);

        let dir = std::env::temp_dir().join(format!("krystal-ipc-theme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let manifest_path = dir.join("custom-test.toml");
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.id = "custom-test".to_string();
        manifest.name = "Custom Test".to_string();
        fs::write(&manifest_path, manifest.to_toml_string().unwrap()).unwrap();

        let notif = IpcNotification::new(
            "theme.reloaded",
            Some(json!({
                "theme_id": "custom-test",
                "manifest_path": manifest_path,
                "revision": 42
            })),
        );
        handle_notification(&mut state, &notif);
        assert_eq!(state.theme.id, "custom-test");
        assert_eq!(state.theme.name, "Custom Test");
        assert_eq!(state.theme_revision, 42);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_handle_connection_times_out_on_idle_client() {
        let dir = std::env::temp_dir().join(format!("krystal-ipc-timeout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let ipc_sock = dir.join("compositor.sock");

        let display: Display<CompositorState> = Display::new().unwrap();
        let mut state = CompositorState::new(&display.handle());
        let mut server = IpcServer::bind(ipc_sock.clone()).expect("bind IpcServer");

        // Connect and stay open without sending anything; poll must return quickly.
        let _idle_client = UnixStream::connect(&ipc_sock).expect("connect idle client");
        let start = std::time::Instant::now();
        server.poll(&mut state);
        assert!(start.elapsed() < Duration::from_secs(1));

        drop(server);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ipc_so_peercred_accepts_owner_and_rejects_foreign_uid() {
        let (server_stream, client_stream) = UnixStream::pair().expect("unix stream pair");
        let uid = current_uid();
        assert_eq!(
            verify_ipc_peer(&server_stream, uid).expect("owner uid accepted"),
            uid
        );

        let foreign_uid = uid.saturating_add(1);
        let err = verify_ipc_peer(&server_stream, foreign_uid).expect_err("foreign uid rejected");
        reject_unauthorized_connection(server_stream, &err.to_string())
            .expect("write permission denied response");

        let mut reader = BufReader::new(client_stream);
        let mut line = String::new();
        reader.read_line(&mut line).expect("read rejection line");
        let resp: IpcResponse = serde_json::from_str(line.trim()).expect("parse IpcResponse");
        let ipc_err = resp.error.expect("error payload present");
        assert_eq!(ipc_err.code, error_codes::PERMISSION_DENIED);
    }
}
