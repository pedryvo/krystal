//! Non-blocking Unix domain socket JSON-RPC 2.0 IPC server for `compositor`.

use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use kde35_protocol::ipc::{IpcError, IpcRequest, IpcResponse, error_codes};
use serde::Deserialize;
use serde_json::json;
use smithay::{output::Mode as OutputMode, utils::Transform as SmithayTransform};
use tracing::{debug, info, warn};

use crate::state::CompositorState;

/// Non-blocking JSON-RPC 2.0 Unix socket server for compositor control and testing.
pub struct IpcServer {
    socket_path: PathBuf,
    listener: UnixListener,
}

impl IpcServer {
    /// Resolves the default compositor socket path (`$XDG_RUNTIME_DIR/kde35/compositor.sock`).
    #[must_use]
    pub fn default_socket_path() -> PathBuf {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(runtime_dir).join("kde35").join("compositor.sock")
        } else {
            PathBuf::from("/tmp/kde35-compositor.sock")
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
        listener
            .set_nonblocking(true)
            .context("set IPC listener non-blocking")?;

        info!(path = %socket_path.display(), "compositor IPC socket listening");
        Ok(Self {
            socket_path,
            listener,
        })
    }

    /// Returns the bound socket path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Polls for incoming IPC connections and processes available JSON-RPC requests.
    pub fn poll(&self, state: &mut CompositorState) {
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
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
    }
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
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut writer = stream;
    let mut line = String::new();

    while reader.read_line(&mut line)? > 0 {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            let response = match serde_json::from_str::<IpcRequest>(trimmed) {
                Ok(req) => match req.validate() {
                    Ok(()) => handle_request(state, &req),
                    Err(err) => IpcResponse::err(
                        Some(req.id),
                        IpcError::new(error_codes::INVALID_REQUEST, err.to_string()),
                    ),
                },
                Err(err) => IpcResponse::err(
                    None,
                    IpcError::new(error_codes::PARSE_ERROR, format!("invalid JSON: {err}")),
                ),
            };

            let encoded = serde_json::to_string(&response)?;
            writer.write_all(encoded.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
        line.clear();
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
                let Some(parsed) = crate::virtual_desktops::DesktopSwitchAnimation::from_cli_str(&anim_str) else {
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
            if params.width <= 0 || params.height <= 0 || !params.scale_factor.is_finite() || params.scale_factor <= 0.0 {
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
            "org.kde35.Files",
            "Files",
            Rectangle::new((0, 0).into(), (800, 600).into()),
        );

        let list_req = IpcRequest::new(1, "compositor.window.list", Value::Null);
        let list_resp = handle_request(&mut state, &list_req);
        let result = list_resp.result.expect("window.list result");
        assert_eq!(result["windows"].as_array().unwrap().len(), 1);
        assert_eq!(result["windows"][0]["id"], id);

        let switch_req = IpcRequest::new(2, "compositor.workspace.switch", json!({ "workspace": 3 }));
        let switch_resp = handle_request(&mut state, &switch_req);
        let sw_res = switch_resp.result.unwrap();
        assert_eq!(sw_res["previous"], 1);
        assert_eq!(sw_res["current"], 3);

        let anim_req = IpcRequest::new(3, "compositor.desktop.animation", json!({ "animation": "cube" }));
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
}
