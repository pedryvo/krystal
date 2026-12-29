use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tracing::{debug, error, info, warn};

use crate::error::PluginError;
use crate::manifest::{FilesystemPermission, PluginManifest, PluginRuntime, PluginSlot};
use crate::rpc::{PluginRpcRequest, PluginRpcResponse, RpcId};
use crate::widget::WidgetNode;

/// Default timeout applied to NDJSON RPC requests sent to out-of-process plugins.
pub const DEFAULT_RPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Runtime lifecycle state of a managed plugin process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginStatus {
    Stopped,
    Running,
    Crashed,
}

/// A validated plugin discovered in a `plugins/` directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPlugin {
    pub manifest: PluginManifest,
    pub root_dir: PathBuf,
    pub enabled: bool,
}

impl RegisteredPlugin {
    /// Resolves `extension.entrypoint` relative to `root_dir` unless it is already absolute.
    pub fn entrypoint_path(&self) -> PathBuf {
        let ep = Path::new(&self.manifest.extension.entrypoint);
        if ep.is_absolute() {
            ep.to_path_buf()
        } else {
            self.root_dir.join(ep)
        }
    }
}

/// Registry that discovers, loads, and validates `*/plugin.toml` manifests from a plugins directory.
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, RegisteredPlugin>,
}

impl PluginRegistry {
    /// Creates an empty `PluginRegistry`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a `PluginRegistry` and scans `plugins_dir` for `*/plugin.toml` manifests.
    pub fn load_from_dir(plugins_dir: impl AsRef<Path>) -> Result<Self, PluginError> {
        let mut registry = Self::new();
        registry.scan_dir(plugins_dir)?;
        Ok(registry)
    }

    /// Scans `plugins_dir` for immediate subdirectories containing `plugin.toml`,
    /// validates `[plugin]`, `[extension]`, and `[permissions]`, and registers them.
    pub fn scan_dir(&mut self, plugins_dir: impl AsRef<Path>) -> Result<usize, PluginError> {
        let dir = plugins_dir.as_ref();
        if !dir.exists() {
            return Err(PluginError::NotFound(format!(
                "plugins directory does not exist: {}",
                dir.display()
            )));
        }

        let mut loaded = 0usize;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }

            let manifest_path = path.join("plugin.toml");
            if !manifest_path.is_file() {
                continue;
            }

            let raw = std::fs::read_to_string(&manifest_path)?;
            let manifest = PluginManifest::from_toml_str(&raw)?;
            let id = manifest.plugin.id.clone();

            if self.plugins.contains_key(&id) {
                return Err(PluginError::InvalidConfig(format!(
                    "duplicate plugin id '{id}' in {}",
                    manifest_path.display()
                )));
            }

            debug!(
                plugin_id = %id,
                slot = ?manifest.extension.slot,
                runtime = ?manifest.extension.runtime,
                "registered plugin manifest"
            );

            self.plugins.insert(
                id,
                RegisteredPlugin {
                    manifest,
                    root_dir: path,
                    enabled: true,
                },
            );
            loaded += 1;
        }

        Ok(loaded)
    }

    /// Returns a registered plugin by ID.
    pub fn get(&self, plugin_id: &str) -> Option<&RegisteredPlugin> {
        self.plugins.get(plugin_id)
    }

    /// Returns a mutable reference to a registered plugin by ID.
    pub fn get_mut(&mut self, plugin_id: &str) -> Option<&mut RegisteredPlugin> {
        self.plugins.get_mut(plugin_id)
    }

    /// Lists all registered plugins in deterministic ID order.
    pub fn list(&self) -> Vec<&RegisteredPlugin> {
        self.plugins.values().collect()
    }

    /// Lists registered plugins bound to a specific `PluginSlot`.
    pub fn list_by_slot(&self, slot: PluginSlot) -> Vec<&RegisteredPlugin> {
        self.plugins
            .values()
            .filter(|p| p.manifest.extension.slot == slot)
            .collect()
    }

    /// Returns the number of registered plugins.
    pub fn len(&self) -> usize {
        self.plugins.len()
    }

    /// Returns `true` if no plugins are registered.
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Resolves the entrypoint path for a registered plugin.
    pub fn resolve_entrypoint(&self, plugin_id: &str) -> Result<PathBuf, PluginError> {
        let plugin = self
            .plugins
            .get(plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_string()))?;
        Ok(plugin.entrypoint_path())
    }
}

struct ChildHandle {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

struct ManagedProcess {
    status: PluginStatus,
    last_error: Option<String>,
    handle: Option<ChildHandle>,
}

/// Crash-isolated host for `PluginRuntime::Process` plugins communicating over NDJSON stdio.
pub struct ProcessPluginHost {
    processes: HashMap<String, ManagedProcess>,
    next_rpc_id: u64,
    timeout: Duration,
}

impl Default for ProcessPluginHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessPluginHost {
    /// Creates a new `ProcessPluginHost` with `DEFAULT_RPC_TIMEOUT`.
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_RPC_TIMEOUT)
    }

    /// Creates a new `ProcessPluginHost` with a custom per-request RPC timeout.
    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            processes: HashMap::new(),
            next_rpc_id: 1,
            timeout,
        }
    }

    /// Spawns a `PluginRuntime::Process` plugin and tracks its lifecycle.
    pub fn spawn(&mut self, plugin: &RegisteredPlugin) -> Result<(), PluginError> {
        self.spawn_with_args(plugin, &[])
    }

    /// Spawns a `PluginRuntime::Process` plugin with additional command-line arguments.
    pub fn spawn_with_args(
        &mut self,
        plugin: &RegisteredPlugin,
        args: &[String],
    ) -> Result<(), PluginError> {
        let plugin_id = &plugin.manifest.plugin.id;
        if plugin.manifest.extension.runtime != PluginRuntime::Process {
            return Err(PluginError::UnsupportedRuntime {
                plugin_id: plugin_id.clone(),
                runtime: plugin.manifest.extension.runtime,
            });
        }
        if !plugin.enabled {
            return Err(PluginError::InvalidConfig(format!(
                "plugin '{plugin_id}' is disabled"
            )));
        }

        let entrypoint = plugin.entrypoint_path();
        let policy =
            crate::sandbox::PluginSandboxPolicy::from_permissions(&plugin.manifest.permissions);
        let mut cmd = Command::new(&entrypoint);
        policy.scrub_tokio_command(&mut cmd);
        cmd.args(args)
            .current_dir(&plugin.root_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .env("KRYSTAL_PLUGIN_ID", plugin_id)
            .env("KRYSTAL_PLUGIN_DIR", &plugin.root_dir)
            .env(
                "KRYSTAL_PERM_NETWORK",
                if plugin.manifest.permissions.network {
                    "1"
                } else {
                    "0"
                },
            )
            .env(
                "KRYSTAL_PERM_IPC",
                if plugin.manifest.permissions.ipc {
                    "1"
                } else {
                    "0"
                },
            );

        if let FilesystemPermission::Paths(paths) = &plugin.manifest.permissions.filesystem {
            cmd.env("KRYSTAL_PERM_FS_PATHS", paths.join(":"));
        }

        let mut child = cmd.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            PluginError::InvalidConfig(format!("failed to capture stdin for '{plugin_id}'"))
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            PluginError::InvalidConfig(format!("failed to capture stdout for '{plugin_id}'"))
        })?;

        info!(plugin_id = %plugin_id, pid = ?child.id(), "spawned process plugin");

        self.processes.insert(
            plugin_id.clone(),
            ManagedProcess {
                status: PluginStatus::Running,
                last_error: None,
                handle: Some(ChildHandle {
                    child,
                    stdin,
                    stdout: BufReader::new(stdout),
                }),
            },
        );

        Ok(())
    }

    /// Returns the current `PluginStatus` of a managed plugin, if known.
    pub fn status(&self, plugin_id: &str) -> Option<PluginStatus> {
        self.processes.get(plugin_id).map(|p| p.status)
    }

    /// Returns the last recorded crash/error message for a plugin, if any.
    pub fn last_error(&self, plugin_id: &str) -> Option<&str> {
        self.processes
            .get(plugin_id)
            .and_then(|p| p.last_error.as_deref())
    }

    /// Returns the OS process ID of a running plugin, if available.
    pub fn pid(&self, plugin_id: &str) -> Option<u32> {
        self.processes
            .get(plugin_id)
            .and_then(|p| p.handle.as_ref())
            .and_then(|h| h.child.id())
    }

    /// Sends a JSON-RPC 2.0 request over NDJSON stdio and awaits the response with timeout.
    ///
    /// If the child process crashes (e.g. `SIGKILL`) or closes stdout unexpectedly, this method
    /// marks the plugin as `PluginStatus::Crashed`, reaps and cleans up the child handle, and
    /// returns `Err(PluginError::ProcessCrashed { .. })` without panicking.
    pub async fn call(
        &mut self,
        plugin_id: &str,
        method: &str,
        params: Value,
    ) -> Result<PluginRpcResponse, PluginError> {
        let req_id = self.next_rpc_id;
        self.next_rpc_id = self.next_rpc_id.wrapping_add(1);

        let timeout = self.timeout;
        let entry = self
            .processes
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_string()))?;

        if entry.status == PluginStatus::Crashed {
            let reason = entry
                .last_error
                .clone()
                .unwrap_or_else(|| "process previously crashed".to_string());
            return Err(PluginError::ProcessCrashed {
                plugin_id: plugin_id.to_string(),
                reason,
            });
        }

        let Some(handle) = entry.handle.as_mut() else {
            return Err(PluginError::InvalidConfig(format!(
                "plugin '{plugin_id}' is not running"
            )));
        };

        // Detect if the child died before this RPC call.
        match handle.child.try_wait() {
            Ok(Some(exit_status)) => {
                let reason = format!("process exited unexpectedly ({exit_status})");
                warn!(plugin_id = %plugin_id, %reason, "plugin process dead before RPC");
                entry.status = PluginStatus::Crashed;
                entry.last_error = Some(reason.clone());
                entry.handle = None;
                return Err(PluginError::ProcessCrashed {
                    plugin_id: plugin_id.to_string(),
                    reason,
                });
            }
            Ok(None) => {}
            Err(err) => {
                let reason = format!("failed to poll child process: {err}");
                entry.status = PluginStatus::Crashed;
                entry.last_error = Some(reason.clone());
                entry.handle = None;
                return Err(PluginError::ProcessCrashed {
                    plugin_id: plugin_id.to_string(),
                    reason,
                });
            }
        }

        let req = PluginRpcRequest::new(RpcId::Number(req_id), method, params);
        let mut payload = serde_json::to_string(&req)?;
        payload.push('\n');

        let io_result = tokio::time::timeout(timeout, async {
            handle.stdin.write_all(payload.as_bytes()).await?;
            handle.stdin.flush().await?;
            let mut line = String::new();
            let bytes = handle.stdout.read_line(&mut line).await?;
            Ok::<(usize, String), std::io::Error>((bytes, line))
        })
        .await;

        match io_result {
            Err(_elapsed) => {
                warn!(
                    plugin_id = %plugin_id,
                    method = %method,
                    timeout_ms = timeout.as_millis() as u64,
                    "plugin RPC timed out; terminating child"
                );
                let _ = handle.child.kill().await;
                let _ = handle.child.wait().await;
                let reason = format!(
                    "RPC '{method}' timed out after {}ms",
                    timeout.as_millis() as u64
                );
                entry.status = PluginStatus::Crashed;
                entry.last_error = Some(reason);
                entry.handle = None;
                Err(PluginError::Timeout {
                    plugin_id: plugin_id.to_string(),
                    method: method.to_string(),
                    timeout_ms: timeout.as_millis() as u64,
                })
            }
            Ok(Err(err)) => {
                let exit_detail = match handle.child.wait().await {
                    Ok(status) => format!("I/O error ({err}); exit status: {status}"),
                    Err(_) => format!("I/O error ({err})"),
                };
                error!(plugin_id = %plugin_id, reason = %exit_detail, "plugin process crashed during RPC I/O");
                entry.status = PluginStatus::Crashed;
                entry.last_error = Some(exit_detail.clone());
                entry.handle = None;
                Err(PluginError::ProcessCrashed {
                    plugin_id: plugin_id.to_string(),
                    reason: exit_detail,
                })
            }
            Ok(Ok((0, _))) => {
                // EOF on stdout: child terminated or was killed (e.g. SIGKILL) mid-flight.
                let exit_detail = match handle.child.wait().await {
                    Ok(status) => format!("unexpected EOF; child exited with {status}"),
                    Err(e) => format!("unexpected EOF; wait failed: {e}"),
                };
                error!(plugin_id = %plugin_id, reason = %exit_detail, "plugin process crashed (EOF)");
                entry.status = PluginStatus::Crashed;
                entry.last_error = Some(exit_detail.clone());
                entry.handle = None;
                Err(PluginError::ProcessCrashed {
                    plugin_id: plugin_id.to_string(),
                    reason: exit_detail,
                })
            }
            Ok(Ok((_bytes, line))) => {
                let resp: PluginRpcResponse = serde_json::from_str(line.trim())?;
                if let Some(rpc_err) = &resp.error {
                    return Err(PluginError::RpcError {
                        plugin_id: plugin_id.to_string(),
                        code: rpc_err.code,
                        message: rpc_err.message.clone(),
                    });
                }
                Ok(resp)
            }
        }
    }

    /// Convenience helper that calls `"render_widget"` and deserializes the `result` into `WidgetNode`.
    pub async fn render_widget(
        &mut self,
        plugin_id: &str,
        params: Value,
    ) -> Result<WidgetNode, PluginError> {
        let resp = self.call(plugin_id, "render_widget", params).await?;
        let result = resp.result.ok_or_else(|| {
            PluginError::InvalidConfig(format!(
                "plugin '{plugin_id}' returned empty result for render_widget"
            ))
        })?;
        Ok(serde_json::from_value(result)?)
    }

    /// Stops and reaps a running plugin process, marking its status `PluginStatus::Stopped`.
    pub async fn stop(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        let entry = self
            .processes
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::NotFound(plugin_id.to_string()))?;

        if let Some(mut handle) = entry.handle.take() {
            let _ = handle.child.kill().await;
            let _ = handle.child.wait().await;
        }
        entry.status = PluginStatus::Stopped;
        Ok(())
    }

    /// Stops and reaps all managed plugin processes.
    pub async fn stop_all(&mut self) {
        let ids: Vec<String> = self.processes.keys().cloned().collect();
        for id in ids {
            let _ = self.stop(&id).await;
        }
    }
}
