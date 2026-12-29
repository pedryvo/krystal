//! Command execution handlers for `krystal`.

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ai_hub::dictation::{DictationStatus, SuperwhisperClient};
use anyhow::{Context, Result, bail};
use krystal_protocol::domain::{PluginSlot as ProtocolPluginSlot, TileDirection, WindowInfo};
use krystal_protocol::ipc::{IpcNotification, IpcRequest, IpcResponse};
use plugin_host::{PluginManifest, PluginRegistry, PluginSlot as HostPluginSlot};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use theme_engine::{ExternalSyncGenerator, ThemeLoader, ThemeManifest};

use crate::cli::{
    AiCommand, CliArgs, Command, DictationCommand, PluginCommand, ThemeCommand, WindowCommand,
    WorkspaceCommand,
};
use crate::doctor::{DoctorReport, run_doctor};

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);
const IPC_TIMEOUT: Duration = Duration::from_secs(5);

/// Filesystem and IPC socket locations used by `krystal` commands.
#[derive(Debug, Clone)]
pub struct CliContext {
    pub themes_dir: PathBuf,
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub plugins_dir: PathBuf,
    pub snapshots_dir: PathBuf,
    pub runtime_dir: PathBuf,
}

impl CliContext {
    /// Resolves `CliContext` from environment variables and XDG defaults.
    pub fn from_env() -> Result<Self> {
        let home = env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;

        let config_dir = env::var_os("KRYSTAL_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
            .unwrap_or_else(|| home.join(".config"));

        let xdg_data = env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));

        let data_dir = env::var_os("KRYSTAL_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| xdg_data.join("krystal"));

        let themes_dir = env::var_os("KRYSTAL_THEMES_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let local_themes = PathBuf::from("themes");
                if local_themes.is_dir() {
                    local_themes
                } else {
                    let user_themes = data_dir.join("themes");
                    if user_themes.is_dir() {
                        user_themes
                    } else {
                        PathBuf::from("/usr/share/krystal/themes")
                    }
                }
            });

        let plugins_dir = env::var_os("KRYSTAL_PLUGINS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("plugins"));

        let snapshots_dir = env::var_os("KRYSTAL_SNAPSHOTS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("snapshots"));

        let runtime_dir = env::var_os("KRYSTAL_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                env::var_os("XDG_RUNTIME_DIR")
                    .map(|d| PathBuf::from(d).join("krystal"))
                    .unwrap_or_else(|| PathBuf::from("/tmp/krystal"))
            });

        Ok(Self {
            themes_dir,
            config_dir,
            data_dir,
            plugins_dir,
            snapshots_dir,
            runtime_dir,
        })
    }
}

/// Structured output returned by every `krystal` command.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandOutput {
    ThemeList {
        active_theme: Option<String>,
        themes: Vec<ThemeSummary>,
    },
    ThemeSet(ThemeSetReport),
    PluginList {
        plugins: Vec<PluginSummary>,
    },
    PluginInstall(PluginInstallReport),
    WindowList {
        windows: Vec<WindowInfo>,
    },
    WindowTile {
        tiled: bool,
        window_id: u64,
        direction: TileDirection,
        window: Option<WindowInfo>,
    },
    WorkspaceSwitch {
        previous: u32,
        current: u32,
        animation: String,
    },
    WorkspaceAnim {
        animation: String,
        label: String,
    },
    Dispatch {
        action: String,
        args: Vec<String>,
        result: Value,
    },
    AiAsk {
        prompt: String,
        response: Value,
    },
    DictationStatus {
        action: String,
        status: DictationStatus,
    },
    DictationRead {
        text: Option<String>,
    },
    DictationTranscribe {
        file: PathBuf,
        text: String,
    },
    ControlLaunch {
        program: String,
        args: Vec<String>,
        section: Option<String>,
        dry_run: bool,
        pid: Option<u32>,
    },
    Update(UpdateReport),
    SnapshotCreate(SnapshotManifest),
    SnapshotList {
        snapshots: Vec<SnapshotManifest>,
    },
    Rollback(RollbackReport),
    Doctor(DoctorReport),
}

impl CommandOutput {
    /// Formats the output for human-readable terminal display.
    #[must_use]
    pub fn format_human(&self) -> String {
        match self {
            Self::ThemeList {
                active_theme,
                themes,
            } => {
                if themes.is_empty() {
                    return "No theme presets found.".to_string();
                }
                let mut lines = Vec::with_capacity(themes.len());
                for t in themes {
                    let marker = if active_theme.as_deref() == Some(t.id.as_str()) {
                        "*"
                    } else {
                        " "
                    };
                    lines.push(format!(
                        "{marker} {:<20} {} (by {})",
                        t.id, t.name, t.author
                    ));
                }
                lines.join("\n")
            }
            Self::ThemeSet(r) => {
                let ipc_note = if r.notified_services.is_empty() {
                    "no running IPC daemons notified".to_string()
                } else {
                    format!("notified: {}", r.notified_services.join(", "))
                };
                format!(
                    "Applied theme '{}' ({}) — synced {} file(s); {}",
                    r.theme_id,
                    r.theme_name,
                    r.synced_files.len(),
                    ipc_note
                )
            }
            Self::PluginList { plugins } => {
                if plugins.is_empty() {
                    return "No plugins installed.".to_string();
                }
                plugins
                    .iter()
                    .map(|p| {
                        let state = if p.enabled { "enabled" } else { "disabled" };
                        format!("{} v{} [{}] ({})", p.id, p.version, state, p.name)
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Self::PluginInstall(r) => format!(
                "Installed plugin '{}' v{} into {}",
                r.id,
                r.version,
                r.install_dir.display()
            ),
            Self::WindowList { windows } => {
                if windows.is_empty() {
                    return "No open windows.".to_string();
                }
                windows
                    .iter()
                    .map(|w| {
                        let focus = if w.focused { "*" } else { " " };
                        format!(
                            "{focus} [{}] ws:{} {} ({}x{}) {}",
                            w.id, w.workspace, w.app_id, w.width, w.height, w.title
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Self::WindowTile {
                tiled,
                window_id,
                direction,
                ..
            } => format!(
                "Window {window_id} tile {:?}: {}",
                direction,
                if *tiled { "ok" } else { "unchanged" }
            ),
            Self::WorkspaceSwitch {
                previous,
                current,
                animation,
            } => format!("Switched desktop {previous} -> {current} (animation: {animation})"),
            Self::WorkspaceAnim { animation, label } => {
                format!("Desktop switch animation set to '{animation}' ({label})")
            }
            Self::Dispatch { action, args, .. } => {
                if args.is_empty() {
                    format!("Dispatched '{action}': ok")
                } else {
                    format!("Dispatched '{action} {}': ok", args.join(" "))
                }
            }
            Self::AiAsk { response, .. } => {
                if let Some(text) = response.get("answer").and_then(Value::as_str) {
                    text.to_string()
                } else if let Some(text) = response.as_str() {
                    text.to_string()
                } else {
                    serde_json::to_string_pretty(response).unwrap_or_else(|_| response.to_string())
                }
            }
            Self::DictationStatus { action, status } => {
                let last = status
                    .last_dictation
                    .as_deref()
                    .map(|t| format!(" | last: {t}"))
                    .unwrap_or_default();
                format!(
                    "dictation {action}: phase={} ready={}{last}",
                    status.phase, status.ready
                )
            }
            Self::DictationRead { text } => match text {
                Some(t) => t.clone(),
                None => "No recent dictation.".to_string(),
            },
            Self::DictationTranscribe { file, text } => {
                format!("{}: {text}", file.display())
            }
            Self::ControlLaunch {
                program,
                args,
                dry_run,
                pid,
                ..
            } => {
                let cmdline = if args.is_empty() {
                    program.clone()
                } else {
                    format!("{program} {}", args.join(" "))
                };
                if *dry_run {
                    format!("Control launch plan (dry-run): {cmdline}")
                } else if let Some(pid) = pid {
                    format!("Launched {cmdline} (pid {pid})")
                } else {
                    format!("Launched {cmdline}")
                }
            }
            Self::Update(report) => {
                let header = if report.dry_run {
                    "Update plan (dry-run):"
                } else {
                    "Update complete:"
                };
                let mut lines = vec![header.to_string()];
                for step in &report.steps {
                    lines.push(format!(
                        "  [{}] {}: {} ({})",
                        step.status, step.target, step.action, step.detail
                    ));
                }
                lines.join("\n")
            }
            Self::SnapshotCreate(m) => format!(
                "Created snapshot '{}' ({} file(s)) at {}",
                m.id,
                m.files.len(),
                m.snapshot_dir.display()
            ),
            Self::SnapshotList { snapshots } => {
                if snapshots.is_empty() {
                    return "No snapshots found.".to_string();
                }
                snapshots
                    .iter()
                    .map(|s| {
                        let theme = s.active_theme.as_deref().unwrap_or("none");
                        format!("{}  theme={}  files={}", s.id, theme, s.files.len())
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            Self::Rollback(r) => format!(
                "Rolled back to snapshot '{}' ({} file(s) restored)",
                r.snapshot_id,
                r.restored_files.len()
            ),
            Self::Doctor(report) => report.format_human(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ThemeSummary {
    pub id: String,
    pub name: String,
    pub preset: String,
    pub author: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThemeSetReport {
    pub theme_id: String,
    pub theme_name: String,
    pub revision: u64,
    pub synced_files: Vec<PathBuf>,
    pub notified_services: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginSummary {
    pub id: String,
    pub name: String,
    pub version: String,
    pub slot: HostPluginSlot,
    pub enabled: bool,
    pub root_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct PluginInstallReport {
    pub id: String,
    pub name: String,
    pub version: String,
    pub slot: HostPluginSlot,
    pub enabled: bool,
    pub install_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateStep {
    pub target: String,
    pub action: String,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub dry_run: bool,
    pub steps: Vec<UpdateStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveThemeState {
    pub theme_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotManifest {
    pub id: String,
    pub created_at_epoch_ms: u64,
    pub active_theme: Option<String>,
    pub files: Vec<String>,
    #[serde(skip)]
    pub snapshot_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize)]
pub struct RollbackReport {
    pub snapshot_id: String,
    pub restored_files: Vec<PathBuf>,
    pub active_theme: Option<String>,
}

/// Dispatches a parsed `CliArgs` command against `ctx`.
pub fn execute(args: &CliArgs, ctx: &CliContext) -> Result<CommandOutput> {
    match &args.command {
        Command::Theme(cmd) => execute_theme(cmd, ctx),
        Command::Plugin(cmd) => execute_plugin(cmd, ctx),
        Command::Window(cmd) => execute_window(cmd, ctx),
        Command::Workspace(cmd) => execute_workspace(cmd, ctx),
        Command::Dispatch { action, args } => execute_dispatch(action, args, ctx),
        Command::Ai(cmd) => execute_ai(cmd, ctx),
        Command::Dictation(cmd) => execute_dictation(cmd),
        Command::Control { section, dry_run } => execute_control(section.as_deref(), *dry_run),
        Command::Update { dry_run } => execute_update(*dry_run, ctx),
        Command::Snapshot { dir, list } => {
            let snapshots_dir = dir.as_deref().unwrap_or(&ctx.snapshots_dir);
            if *list {
                list_snapshots(snapshots_dir)
            } else {
                create_snapshot(ctx, snapshots_dir)
            }
        }
        Command::Rollback { id, dir } => {
            let snapshots_dir = dir.as_deref().unwrap_or(&ctx.snapshots_dir);
            rollback_snapshot(ctx, snapshots_dir, id.as_deref())
        }
        Command::Doctor => Ok(CommandOutput::Doctor(run_doctor(ctx))),
    }
}

/// Builds the launch plan for `krystal-control` and spawns it unless `dry_run` is true.
pub fn execute_control(section: Option<&str>, dry_run: bool) -> Result<CommandOutput> {
    let program = env::var("KRYSTAL_CONTROL_BIN").unwrap_or_else(|_| "krystal-control".to_string());
    let mut args = Vec::new();
    if let Some(sec) = section {
        args.push("--section".to_string());
        args.push(sec.to_string());
    }

    if dry_run || env::var_os("KRYSTAL_CLI_DRY_RUN").is_some() {
        return Ok(CommandOutput::ControlLaunch {
            program,
            args,
            section: section.map(ToOwned::to_owned),
            dry_run: true,
            pid: None,
        });
    }

    let child = ProcessCommand::new(&program)
        .args(&args)
        .spawn()
        .with_context(|| format!("failed to launch '{program}'"))?;

    Ok(CommandOutput::ControlLaunch {
        program,
        args,
        section: section.map(ToOwned::to_owned),
        dry_run: false,
        pid: Some(child.id()),
    })
}

fn execute_theme(cmd: &ThemeCommand, ctx: &CliContext) -> Result<CommandOutput> {
    match cmd {
        ThemeCommand::List => {
            let manifests = ThemeLoader::load_preset_dir(&ctx.themes_dir).with_context(|| {
                format!("failed to load themes from {}", ctx.themes_dir.display())
            })?;
            let active_theme = read_active_theme(&ctx.data_dir).map(|s| s.theme_id);
            let themes = manifests
                .into_iter()
                .map(|m| ThemeSummary {
                    id: m.id,
                    name: m.name,
                    preset: m.preset,
                    author: m.author,
                })
                .collect();
            Ok(CommandOutput::ThemeList {
                active_theme,
                themes,
            })
        }
        ThemeCommand::Set { preset } => apply_theme(preset, ctx),
    }
}

/// Validates `preset` against `themes/*.toml`, generates external configs, and notifies IPC.
pub fn apply_theme(preset: &str, ctx: &CliContext) -> Result<CommandOutput> {
    let manifests = ThemeLoader::load_preset_dir(&ctx.themes_dir)
        .with_context(|| format!("failed to load themes from {}", ctx.themes_dir.display()))?;

    let manifest = find_theme_manifest(&manifests, preset).with_context(|| {
        let available: Vec<&str> = manifests.iter().map(|m| m.id.as_str()).collect();
        format!(
            "unknown theme preset '{preset}'; available presets: {}",
            available.join(", ")
        )
    })?;

    let report = ExternalSyncGenerator::new(manifest, &ctx.config_dir)
        .sync_all()
        .context("failed to generate external theme configs")?;

    let prev_rev = read_active_theme(&ctx.data_dir)
        .map(|s| s.revision)
        .unwrap_or(0);
    let revision = prev_rev + 1;
    write_active_theme(
        &ctx.data_dir,
        &ActiveThemeState {
            theme_id: manifest.id.clone(),
            revision,
        },
    )?;

    let notification = IpcNotification::new(
        "theme.reloaded",
        Some(json!({
            "theme_id": manifest.id,
            "revision": revision,
            "source": "cli",
            "synced_targets": [
                "alacritty",
                "ghostty",
                "foot",
                "gtk3",
                "gtk4",
                "qt",
                "wallpaper"
            ],
        })),
    );

    let mut notified_services = Vec::new();
    for service in ["compositor", "theme-engine"] {
        let sock_path = ctx.runtime_dir.join(format!("{service}.sock"));
        if send_ipc_notification(&sock_path, &notification).unwrap_or(false) {
            notified_services.push(service.to_string());
        }
    }

    Ok(CommandOutput::ThemeSet(ThemeSetReport {
        theme_id: manifest.id.clone(),
        theme_name: manifest.name.clone(),
        revision,
        synced_files: report.files,
        notified_services,
    }))
}

fn find_theme_manifest<'a>(
    manifests: &'a [ThemeManifest],
    preset: &str,
) -> Option<&'a ThemeManifest> {
    let needle = preset.trim();
    manifests
        .iter()
        .find(|m| m.id.eq_ignore_ascii_case(needle))
        .or_else(|| {
            manifests
                .iter()
                .find(|m| m.preset.eq_ignore_ascii_case(needle))
        })
}

fn execute_plugin(cmd: &PluginCommand, ctx: &CliContext) -> Result<CommandOutput> {
    match cmd {
        PluginCommand::List { slot } => {
            if !ctx.plugins_dir.exists() {
                return Ok(CommandOutput::PluginList {
                    plugins: Vec::new(),
                });
            }
            let registry = PluginRegistry::load_from_dir(&ctx.plugins_dir).with_context(|| {
                format!("failed to load plugins from {}", ctx.plugins_dir.display())
            })?;

            let host_slot = slot.map(map_protocol_slot);
            let plugins = match host_slot {
                Some(s) => registry.list_by_slot(s),
                None => registry.list(),
            }
            .into_iter()
            .map(|p| PluginSummary {
                id: p.manifest.plugin.id.clone(),
                name: p.manifest.plugin.name.clone(),
                version: p.manifest.plugin.version.clone(),
                slot: p.manifest.extension.slot,
                enabled: p.enabled,
                root_dir: p.root_dir.clone(),
            })
            .collect();

            Ok(CommandOutput::PluginList { plugins })
        }
        PluginCommand::Install { source, enable } => install_plugin(source, *enable, ctx),
    }
}

/// Validates `plugin.toml` via `plugin-host` and installs the plugin into `ctx.plugins_dir`.
pub fn install_plugin(source: &str, enable: bool, ctx: &CliContext) -> Result<CommandOutput> {
    let source_path = Path::new(source);
    let (_temp_clone_guard, plugin_root) = if source_path.exists() {
        if source_path.is_dir() {
            (None, source_path.to_path_buf())
        } else if source_path.file_name().and_then(|n| n.to_str()) == Some("plugin.toml") {
            let parent = source_path
                .parent()
                .context("plugin.toml path has no parent directory")?;
            (None, parent.to_path_buf())
        } else {
            bail!(
                "plugin source '{}' must be a directory containing plugin.toml or a plugin.toml file",
                source_path.display()
            );
        }
    } else if looks_like_git_repo(source) {
        let temp_dir = create_temp_clone_dir()?;
        let status = ProcessCommand::new("git")
            .args(["clone", "--depth", "1", source])
            .arg(&temp_dir.path)
            .status()
            .with_context(|| format!("failed to spawn git clone for '{source}'"))?;
        if !status.success() {
            bail!("git clone failed for '{source}' with status {status}");
        }
        let cloned_path = temp_dir.path.clone();
        (Some(temp_dir), cloned_path)
    } else {
        bail!("plugin source '{source}' does not exist and is not a recognized git URL");
    };

    let manifest_path = plugin_root.join("plugin.toml");
    if !manifest_path.is_file() {
        bail!(
            "missing plugin.toml in plugin source '{}'",
            plugin_root.display()
        );
    }

    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("failed to read {}", manifest_path.display()))?;
    let manifest = PluginManifest::from_toml_str(&raw)
        .with_context(|| format!("invalid plugin.toml in {}", manifest_path.display()))?;

    fs::create_dir_all(&ctx.plugins_dir)?;
    let install_dir = ctx.plugins_dir.join(&manifest.plugin.id);
    if install_dir.exists() {
        fs::remove_dir_all(&install_dir)?;
    }
    copy_dir_recursive(&plugin_root, &install_dir)?;

    let notification = IpcNotification::new(
        "plugin.installed",
        Some(json!({
            "plugin_id": manifest.plugin.id,
            "enable": enable,
            "install_dir": install_dir,
        })),
    );
    let _ = send_ipc_notification(&ctx.runtime_dir.join("plugin-host.sock"), &notification);

    Ok(CommandOutput::PluginInstall(PluginInstallReport {
        id: manifest.plugin.id,
        name: manifest.plugin.name,
        version: manifest.plugin.version,
        slot: manifest.extension.slot,
        enabled: enable,
        install_dir,
    }))
}

fn execute_window(cmd: &WindowCommand, ctx: &CliContext) -> Result<CommandOutput> {
    let sock_path = ctx.runtime_dir.join("compositor.sock");
    match cmd {
        WindowCommand::List { workspace } => {
            let params = match workspace {
                Some(ws) => json!({ "workspace": ws }),
                None => json!({}),
            };
            let req = IpcRequest::new(1, "compositor.window.list", params);
            let resp = send_ipc_request(&sock_path, &req)?;
            let result = extract_ipc_result(resp)?;
            let windows_val = result
                .get("windows")
                .cloned()
                .unwrap_or_else(|| Value::Array(Vec::new()));
            let windows: Vec<WindowInfo> =
                serde_json::from_value(windows_val).context("invalid WindowInfo list from IPC")?;
            Ok(CommandOutput::WindowList { windows })
        }
        WindowCommand::Tile {
            window_id,
            direction,
        } => {
            let target_id = match window_id {
                Some(id) => *id,
                None => resolve_focused_window_id(&sock_path)?,
            };
            let req = IpcRequest::new(
                2,
                "compositor.window.tile",
                json!({
                    "window_id": target_id,
                    "direction": direction,
                }),
            );
            let resp = send_ipc_request(&sock_path, &req)?;
            let result = extract_ipc_result(resp)?;
            let tiled = result.get("tiled").and_then(Value::as_bool).unwrap_or(true);
            let window = result
                .get("window")
                .cloned()
                .and_then(|v| serde_json::from_value::<WindowInfo>(v).ok());
            Ok(CommandOutput::WindowTile {
                tiled,
                window_id: target_id,
                direction: *direction,
                window,
            })
        }
    }
}

fn resolve_focused_window_id(sock_path: &Path) -> Result<u64> {
    let req = IpcRequest::new(1, "compositor.window.list", json!({}));
    let resp = send_ipc_request(sock_path, &req)?;
    let result = extract_ipc_result(resp)?;
    let windows: Vec<WindowInfo> = serde_json::from_value(
        result
            .get("windows")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new())),
    )
    .context("invalid WindowInfo list from compositor")?;

    windows
        .iter()
        .find(|w| w.focused)
        .or_else(|| windows.first())
        .map(|w| w.id)
        .context("no open windows available to tile")
}

fn execute_workspace(cmd: &WorkspaceCommand, ctx: &CliContext) -> Result<CommandOutput> {
    let sock_path = ctx.runtime_dir.join("compositor.sock");
    match cmd {
        WorkspaceCommand::Switch { workspace } => {
            let req = IpcRequest::new(
                1,
                "compositor.workspace.switch",
                json!({ "workspace": workspace }),
            );
            let resp = send_ipc_request(&sock_path, &req)?;
            let result = extract_ipc_result(resp)?;
            let previous = result.get("previous").and_then(Value::as_u64).unwrap_or(1) as u32;
            let current = result
                .get("current")
                .and_then(Value::as_u64)
                .unwrap_or(*workspace as u64) as u32;
            let animation = result
                .get("animation")
                .and_then(Value::as_str)
                .unwrap_or("slide_horizontal")
                .to_string();
            Ok(CommandOutput::WorkspaceSwitch {
                previous,
                current,
                animation,
            })
        }
        WorkspaceCommand::Anim { animation } => {
            let req = IpcRequest::new(
                2,
                "compositor.desktop.animation",
                json!({ "animation": animation }),
            );
            let resp = send_ipc_request(&sock_path, &req)?;
            let result = extract_ipc_result(resp)?;
            let anim_id = result
                .get("animation")
                .and_then(Value::as_str)
                .unwrap_or(animation.as_str())
                .to_string();
            let label = result
                .get("label")
                .and_then(Value::as_str)
                .unwrap_or(&anim_id)
                .to_string();
            Ok(CommandOutput::WorkspaceAnim {
                animation: anim_id,
                label,
            })
        }
    }
}

fn execute_dispatch(action: &str, args: &[String], ctx: &CliContext) -> Result<CommandOutput> {
    let sock_path = ctx.runtime_dir.join("compositor.sock");
    let req = IpcRequest::new(
        1,
        "compositor.dispatch",
        json!({
            "action": action,
            "args": args,
        }),
    );
    let resp = send_ipc_request(&sock_path, &req)?;
    let result = extract_ipc_result(resp)?;
    Ok(CommandOutput::Dispatch {
        action: action.to_string(),
        args: args.to_vec(),
        result,
    })
}

fn execute_ai(cmd: &AiCommand, ctx: &CliContext) -> Result<CommandOutput> {
    match cmd {
        AiCommand::Ask { prompt } => {
            let sock_path = ctx.runtime_dir.join("ai-hub.sock");
            let req = IpcRequest::new(1, "ai.ask", json!({ "prompt": prompt }));
            let resp = send_ipc_request(&sock_path, &req)?;
            let response = extract_ipc_result(resp)?;
            Ok(CommandOutput::AiAsk {
                prompt: prompt.clone(),
                response,
            })
        }
    }
}

fn execute_dictation(cmd: &DictationCommand) -> Result<CommandOutput> {
    let client = SuperwhisperClient::new();
    execute_dictation_with_client(cmd, &client)
}

/// Executes a `krystal dictation` subcommand against a provided [`SuperwhisperClient`].
pub fn execute_dictation_with_client(
    cmd: &DictationCommand,
    client: &SuperwhisperClient,
) -> Result<CommandOutput> {
    match cmd {
        DictationCommand::Start => Ok(CommandOutput::DictationStatus {
            action: "start".to_string(),
            status: client.start()?,
        }),
        DictationCommand::Stop => Ok(CommandOutput::DictationStatus {
            action: "stop".to_string(),
            status: client.stop()?,
        }),
        DictationCommand::Toggle => Ok(CommandOutput::DictationStatus {
            action: "toggle".to_string(),
            status: client.toggle()?,
        }),
        DictationCommand::Status => Ok(CommandOutput::DictationStatus {
            action: "status".to_string(),
            status: client.status()?,
        }),
        DictationCommand::Read => Ok(CommandOutput::DictationRead {
            text: client.read_last()?,
        }),
        DictationCommand::Transcribe { file } => Ok(CommandOutput::DictationTranscribe {
            file: file.clone(),
            text: client.transcribe_file(file)?,
        }),
    }
}

fn execute_update(dry_run: bool, ctx: &CliContext) -> Result<CommandOutput> {
    let mut steps = Vec::new();

    // 1. System package managers
    let mut found_pkg_mgr = false;
    for (bin, args) in [
        ("pacman", vec!["-Syu", "--noconfirm"]),
        ("apt-get", vec!["upgrade", "-y"]),
        ("dnf", vec!["upgrade", "-y"]),
        ("flatpak", vec!["update", "-y"]),
    ] {
        if command_exists(bin) {
            found_pkg_mgr = true;
            if dry_run {
                steps.push(UpdateStep {
                    target: format!("system:{bin}"),
                    action: format!("{bin} {}", args.join(" ")),
                    status: "planned".to_string(),
                    detail: "dry-run: system package upgrade not executed".to_string(),
                });
            } else {
                steps.push(UpdateStep {
                    target: format!("system:{bin}"),
                    action: format!("{bin} {}", args.join(" ")),
                    status: "skipped".to_string(),
                    detail: "requires interactive/privileged elevation".to_string(),
                });
            }
        }
    }
    if !found_pkg_mgr {
        steps.push(UpdateStep {
            target: "system".to_string(),
            action: "package-check".to_string(),
            status: "skipped".to_string(),
            detail: "no supported system package manager detected on PATH".to_string(),
        });
    }

    // 2. Installed plugins
    if ctx.plugins_dir.exists() {
        let registry = PluginRegistry::load_from_dir(&ctx.plugins_dir)?;
        for plugin in registry.list() {
            let is_git = plugin.root_dir.join(".git").exists();
            if is_git {
                if dry_run {
                    steps.push(UpdateStep {
                        target: format!("plugin:{}", plugin.manifest.plugin.id),
                        action: "git pull --ff-only".to_string(),
                        status: "planned".to_string(),
                        detail: plugin.root_dir.display().to_string(),
                    });
                } else {
                    let status = ProcessCommand::new("git")
                        .arg("-C")
                        .arg(&plugin.root_dir)
                        .args(["pull", "--ff-only"])
                        .status();
                    match status {
                        Ok(s) if s.success() => steps.push(UpdateStep {
                            target: format!("plugin:{}", plugin.manifest.plugin.id),
                            action: "git pull --ff-only".to_string(),
                            status: "updated".to_string(),
                            detail: "pulled latest changes".to_string(),
                        }),
                        Ok(s) => steps.push(UpdateStep {
                            target: format!("plugin:{}", plugin.manifest.plugin.id),
                            action: "git pull --ff-only".to_string(),
                            status: "failed".to_string(),
                            detail: format!("git exited with {s}"),
                        }),
                        Err(e) => steps.push(UpdateStep {
                            target: format!("plugin:{}", plugin.manifest.plugin.id),
                            action: "git pull --ff-only".to_string(),
                            status: "failed".to_string(),
                            detail: e.to_string(),
                        }),
                    }
                }
            } else {
                steps.push(UpdateStep {
                    target: format!("plugin:{}", plugin.manifest.plugin.id),
                    action: "validate".to_string(),
                    status: if dry_run { "planned" } else { "up_to_date" }.to_string(),
                    detail: "local plugin manifest validated".to_string(),
                });
            }
        }
    }

    // 3. Active theme external sync refresh
    if let Some(active) = read_active_theme(&ctx.data_dir) {
        if dry_run {
            steps.push(UpdateStep {
                target: format!("theme:{}", active.theme_id),
                action: "external-sync".to_string(),
                status: "planned".to_string(),
                detail: format!(
                    "would regenerate external configs for '{}'",
                    active.theme_id
                ),
            });
        } else if let Ok(manifests) = ThemeLoader::load_preset_dir(&ctx.themes_dir)
            && let Some(manifest) = find_theme_manifest(&manifests, &active.theme_id)
        {
            let report = ExternalSyncGenerator::new(manifest, &ctx.config_dir).sync_all()?;
            steps.push(UpdateStep {
                target: format!("theme:{}", active.theme_id),
                action: "external-sync".to_string(),
                status: "updated".to_string(),
                detail: format!("synced {} file(s)", report.files.len()),
            });
        }
    }

    Ok(CommandOutput::Update(UpdateReport { dry_run, steps }))
}

/// Creates a timestamped config & theme snapshot under `snapshots_dir`.
pub fn create_snapshot(ctx: &CliContext, snapshots_dir: &Path) -> Result<CommandOutput> {
    fs::create_dir_all(snapshots_dir)?;

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let epoch_ms = now.as_millis() as u64;
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let id = format!("{}-{seq:03}", format_utc_timestamp(now.as_secs()));

    let snap_dir = snapshots_dir.join(&id);
    let snap_config_dir = snap_dir.join("config");
    let snap_data_dir = snap_dir.join("data");
    fs::create_dir_all(&snap_config_dir)?;
    fs::create_dir_all(&snap_data_dir)?;

    let mut captured_files = Vec::new();

    for rel in snapshot_config_targets() {
        let src = ctx.config_dir.join(rel);
        if src.is_file() {
            let dst = snap_config_dir.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&src, &dst)?;
            captured_files.push(format!("config/{rel}"));
        } else if src.is_dir() {
            let dst = snap_config_dir.join(rel);
            copy_dir_recursive(&src, &dst)?;
            collect_relative_files(&dst, &snap_dir, &mut captured_files)?;
        }
    }

    let active_theme_path = ctx.data_dir.join("active-theme.json");
    let active_theme = read_active_theme(&ctx.data_dir).map(|s| s.theme_id);
    if active_theme_path.is_file() {
        fs::copy(&active_theme_path, snap_data_dir.join("active-theme.json"))?;
        captured_files.push("data/active-theme.json".to_string());
    }

    captured_files.sort();
    captured_files.dedup();

    let manifest = SnapshotManifest {
        id,
        created_at_epoch_ms: epoch_ms,
        active_theme,
        files: captured_files,
        snapshot_dir: snap_dir.clone(),
    };

    let manifest_json = serde_json::to_string_pretty(&manifest)?;
    fs::write(snap_dir.join("manifest.json"), manifest_json)?;

    Ok(CommandOutput::SnapshotCreate(manifest))
}

/// Lists all snapshots in `snapshots_dir` sorted newest-last.
pub fn list_snapshots(snapshots_dir: &Path) -> Result<CommandOutput> {
    if !snapshots_dir.exists() {
        return Ok(CommandOutput::SnapshotList {
            snapshots: Vec::new(),
        });
    }

    let mut dirs = Vec::new();
    for entry in fs::read_dir(snapshots_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() && path.join("manifest.json").is_file() {
            dirs.push(path);
        }
    }
    dirs.sort();

    let mut snapshots = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let raw = fs::read_to_string(dir.join("manifest.json"))?;
        let mut manifest: SnapshotManifest = serde_json::from_str(&raw)?;
        manifest.snapshot_dir = dir;
        snapshots.push(manifest);
    }

    Ok(CommandOutput::SnapshotList { snapshots })
}

/// Restores a snapshot by `id`, or the latest snapshot when `id` is `None`.
pub fn rollback_snapshot(
    ctx: &CliContext,
    snapshots_dir: &Path,
    id: Option<&str>,
) -> Result<CommandOutput> {
    if !snapshots_dir.exists() {
        bail!(
            "snapshots directory does not exist: {}",
            snapshots_dir.display()
        );
    }

    let target_dir = match id {
        Some(snap_id) => {
            if snap_id.contains('/') || snap_id.contains('\\') || snap_id.contains("..") {
                bail!("invalid snapshot id '{snap_id}'");
            }
            let dir = snapshots_dir.join(snap_id);
            if !dir.is_dir() {
                bail!(
                    "snapshot '{snap_id}' not found in {}",
                    snapshots_dir.display()
                );
            }
            dir
        }
        None => {
            let mut dirs: Vec<PathBuf> = fs::read_dir(snapshots_dir)?
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
                .collect();
            dirs.sort();
            dirs.pop()
                .context("no snapshots available to roll back to")?
        }
    };

    let manifest_raw = fs::read_to_string(target_dir.join("manifest.json"))?;
    let manifest: SnapshotManifest = serde_json::from_str(&manifest_raw)?;

    let mut restored_files = Vec::new();
    let snap_config_dir = target_dir.join("config");
    if snap_config_dir.is_dir() {
        copy_dir_collect(&snap_config_dir, &ctx.config_dir, &mut restored_files)?;
    }

    let snap_active = target_dir.join("data/active-theme.json");
    if snap_active.is_file() {
        fs::create_dir_all(&ctx.data_dir)?;
        let dst = ctx.data_dir.join("active-theme.json");
        fs::copy(&snap_active, &dst)?;
        restored_files.push(dst);
    }

    Ok(CommandOutput::Rollback(RollbackReport {
        snapshot_id: manifest.id,
        restored_files,
        active_theme: manifest.active_theme,
    }))
}

fn snapshot_config_targets() -> &'static [&'static str] {
    &[
        "alacritty/krystal-theme.toml",
        "ghostty/krystal-theme",
        "foot/krystal-theme.ini",
        "gtk-3.0/gtk.css",
        "gtk-4.0/gtk.css",
        "qt6ct/colors/krystal.conf",
        "qt5ct/colors/krystal.conf",
        "Kvantum/krystal/krystal.kvconfig",
        "krystal",
    ]
}

fn send_ipc_request(sock_path: &Path, request: &IpcRequest) -> Result<IpcResponse> {
    let mut stream = UnixStream::connect(sock_path).with_context(|| {
        format!(
            "failed to connect to IPC socket {} (is the service running?)",
            sock_path.display()
        )
    })?;
    stream.set_read_timeout(Some(IPC_TIMEOUT))?;
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;

    let payload = serde_json::to_string(request)?;
    stream.write_all(payload.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let bytes = reader.read_line(&mut line)?;
    if bytes == 0 {
        bail!(
            "IPC socket {} closed without a response",
            sock_path.display()
        );
    }

    let response: IpcResponse =
        serde_json::from_str(line.trim()).context("invalid JSON-RPC response from IPC")?;
    response.validate()?;
    Ok(response)
}

fn send_ipc_notification(sock_path: &Path, notification: &IpcNotification) -> Result<bool> {
    if !sock_path.exists() {
        return Ok(false);
    }
    let mut stream = match UnixStream::connect(sock_path) {
        Ok(s) => s,
        Err(_) => return Ok(false),
    };
    stream.set_write_timeout(Some(IPC_TIMEOUT))?;
    let payload = serde_json::to_string(notification)?;
    stream.write_all(payload.as_bytes())?;
    stream.write_all(b"\n")?;
    stream.flush()?;
    Ok(true)
}

fn extract_ipc_result(resp: IpcResponse) -> Result<Value> {
    if let Some(err) = resp.error {
        bail!("IPC error ({}): {}", err.code, err.message);
    }
    resp.result.context("IPC response missing result")
}

fn read_active_theme(data_dir: &Path) -> Option<ActiveThemeState> {
    let path = data_dir.join("active-theme.json");
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_active_theme(data_dir: &Path, state: &ActiveThemeState) -> Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join("active-theme.json");
    let json = serde_json::to_string_pretty(state)?;
    fs::write(path, json)?;
    Ok(())
}

fn map_protocol_slot(slot: ProtocolPluginSlot) -> HostPluginSlot {
    match slot {
        ProtocolPluginSlot::KickerApplet => HostPluginSlot::KickerApplet,
        ProtocolPluginSlot::KrunnerProvider => HostPluginSlot::KRunnerProvider,
        ProtocolPluginSlot::FilesAction => HostPluginSlot::FilesAction,
        ProtocolPluginSlot::AmarokPanel => HostPluginSlot::AmarokPanel,
    }
}

fn looks_like_git_repo(source: &str) -> bool {
    source.starts_with("https://")
        || source.starts_with("http://")
        || source.starts_with("ssh://")
        || source.starts_with("git@")
        || source.ends_with(".git")
}

struct TempDirGuard {
    path: PathBuf,
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn create_temp_clone_dir() -> Result<TempDirGuard> {
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = env::temp_dir().join(format!("krystal-plugin-clone-{}-{seq}", std::process::id()));
    if path.exists() {
        fs::remove_dir_all(&path)?;
    }
    fs::create_dir_all(&path)?;
    Ok(TempDirGuard { path })
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn copy_dir_collect(src: &Path, dst: &Path, copied: &mut Vec<PathBuf>) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_collect(&from, &to, copied)?;
        } else if file_type.is_file() {
            if let Some(parent) = to.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&from, &to)?;
            copied.push(to);
        }
    }
    Ok(())
}

fn collect_relative_files(dir: &Path, root: &Path, out: &mut Vec<String>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_relative_files(&path, root, out)?;
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

fn command_exists(bin: &str) -> bool {
    let Some(paths) = env::var_os("PATH") else {
        return false;
    };
    env::split_paths(&paths).any(|dir| dir.join(bin).is_file())
}

fn format_utc_timestamp(secs_since_epoch: u64) -> String {
    let days = secs_since_epoch / 86_400;
    let rem = secs_since_epoch % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;

    let (year, month, day) = civil_from_days(days as i64);
    format!("{year:04}{month:02}{day:02}T{hour:02}{min:02}{sec:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm (UTC epoch 1970-01-01).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}
