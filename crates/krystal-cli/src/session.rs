//! Session supervisor and launcher for `krystal-session`.
//!
//! Manages the Wayland session lifecycle:
//! 1. Exports the universal toolkit Wayland environment.
//! 2. Launches `compositor` (`winit` or `drm` backend) and waits for
//!    `$XDG_RUNTIME_DIR/<WAYLAND_DISPLAY>` readiness.
//! 3. Launches `ai-hub` and `shell-kicker` in order.
//! 4. Supervises child processes and performs clean shutdown (`SIGTERM` -> wait
//!    -> `SIGKILL`) when the compositor exits or `SIGINT`/`SIGTERM` is received.

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::cli::CliParseError;

const DEFAULT_WAYLAND_DISPLAY: &str = "wayland-0";
const DEFAULT_SOCKET_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_shutdown_signal(_sig: libc::c_int) {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Installs `SIGINT` and `SIGTERM` handlers for clean session teardown.
pub fn install_signal_handlers() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
    // SAFETY: `handle_shutdown_signal` only performs an async-signal-safe atomic store.
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }
}

/// Returns `true` if `SIGINT` or `SIGTERM` has been received.
pub fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
}

/// Compositor backend mode for `krystal-session`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionBackend {
    Winit,
    Drm,
}

impl SessionBackend {
    /// Returns the CLI flag value expected by `compositor --backend`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Winit => "winit",
            Self::Drm => "drm",
        }
    }
}

impl fmt::Display for SessionBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SessionBackend {
    type Err = String;

    fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
        match s {
            "winit" => Ok(Self::Winit),
            "drm" => Ok(Self::Drm),
            other => Err(format!("expected 'winit' or 'drm', got '{other}'")),
        }
    }
}

/// Command specification for a supervised session service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl CommandSpec {
    /// Creates a command specification from a program name and argument list.
    pub fn new<S, I, A>(program: S, args: I) -> Self
    where
        S: Into<String>,
        I: IntoIterator<Item = A>,
        A: Into<String>,
    {
        Self {
            program: program.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }

    /// Formats the command and arguments as a shell-readable string.
    pub fn format_command(&self) -> String {
        if self.args.is_empty() {
            self.program.clone()
        } else {
            format!("{} {}", self.program, self.args.join(" "))
        }
    }
}

/// Outcome of parsing `krystal-session` CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionParseOutcome {
    Run(Box<SessionConfig>),
    Help(String),
    Version(String),
}

/// Configuration for [`SessionSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionConfig {
    pub backend: SessionBackend,
    pub theme: Option<String>,
    pub dry_run: bool,
    pub wayland_display: String,
    pub runtime_dir: Option<PathBuf>,
    pub socket_timeout: Duration,
    pub shutdown_grace: Duration,
    pub compositor_cmd: Option<CommandSpec>,
    pub ai_hub_cmd: Option<CommandSpec>,
    pub shell_kicker_cmd: Option<CommandSpec>,
    pub exec_once: Vec<String>,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            backend: SessionBackend::Winit,
            theme: None,
            dry_run: false,
            wayland_display: DEFAULT_WAYLAND_DISPLAY.to_string(),
            runtime_dir: None,
            socket_timeout: DEFAULT_SOCKET_TIMEOUT,
            shutdown_grace: DEFAULT_SHUTDOWN_GRACE,
            compositor_cmd: None,
            ai_hub_cmd: None,
            shell_kicker_cmd: None,
            exec_once: Vec::new(),
        }
    }
}

impl SessionConfig {
    /// Parses `krystal-session` CLI arguments (excluding argv[0]).
    pub fn parse_args<I, S>(args: I) -> std::result::Result<SessionParseOutcome, CliParseError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut cfg = Self::default();
        let mut iter = args.into_iter().map(Into::into);

        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "-h" | "--help" => return Ok(SessionParseOutcome::Help(session_help_text())),
                "-V" | "--version" => {
                    return Ok(SessionParseOutcome::Version(format!(
                        "krystal-session {}",
                        env!("CARGO_PKG_VERSION")
                    )));
                }
                "--backend" => {
                    let val = iter
                        .next()
                        .ok_or(CliParseError::MissingArgument("--backend"))?;
                    cfg.backend = val.parse::<SessionBackend>().map_err(|reason| {
                        CliParseError::InvalidValue {
                            flag: "--backend",
                            value: val,
                            reason,
                        }
                    })?;
                }
                "--theme" => {
                    let val = iter
                        .next()
                        .ok_or(CliParseError::MissingArgument("--theme"))?;
                    if val.trim().is_empty() {
                        return Err(CliParseError::InvalidValue {
                            flag: "--theme",
                            value: val,
                            reason: "theme preset cannot be empty".to_string(),
                        });
                    }
                    cfg.theme = Some(val);
                }
                "--dry-run" => {
                    cfg.dry_run = true;
                }
                "--wayland-display" => {
                    let val = iter
                        .next()
                        .ok_or(CliParseError::MissingArgument("--wayland-display"))?;
                    if val.trim().is_empty() {
                        return Err(CliParseError::InvalidValue {
                            flag: "--wayland-display",
                            value: val,
                            reason: "wayland display name cannot be empty".to_string(),
                        });
                    }
                    cfg.wayland_display = val;
                }
                other if other.starts_with('-') => {
                    return Err(CliParseError::UnknownFlag(other.to_string()));
                }
                other => {
                    return Err(CliParseError::UnexpectedArgument(other.to_string()));
                }
            }
        }

        Ok(SessionParseOutcome::Run(Box::new(cfg)))
    }

    /// Loads `exec-once = ...` entries from a Hyprland-style `.conf` string.
    pub fn load_exec_once_conf_str(&mut self, input: &str) -> Result<()> {
        let mut cmds = parse_exec_once_conf(input)?;
        self.exec_once.append(&mut cmds);
        Ok(())
    }

    /// Loads `[[exec_once]]` entries from a TOML string.
    pub fn load_exec_once_toml_str(&mut self, input: &str) -> Result<()> {
        let mut cmds = parse_exec_once_toml(input)?;
        self.exec_once.append(&mut cmds);
        Ok(())
    }

    /// Loads `exec-once` / `[[exec_once]]` entries from a `.conf` or `.toml` file.
    pub fn load_exec_once_file(&mut self, path: &Path) -> Result<()> {
        let content = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read session config {}", path.display()))?;
        let is_toml = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("toml"));
        if is_toml {
            self.load_exec_once_toml_str(&content)
        } else {
            self.load_exec_once_conf_str(&content)
        }
    }
}

#[derive(Debug, Deserialize)]
struct TomlExecOnceFile {
    #[serde(default)]
    exec_once: Vec<TomlExecOnceEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlExecOnceEntry {
    command: Option<String>,
    cmd: Option<String>,
}

/// Parses `[[exec_once]]` entries from a TOML configuration string.
pub fn parse_exec_once_toml(input: &str) -> Result<Vec<String>> {
    let parsed: TomlExecOnceFile =
        toml::from_str(input).context("failed to parse TOML [[exec_once]] config")?;
    let mut commands = Vec::with_capacity(parsed.exec_once.len());
    for (idx, entry) in parsed.exec_once.into_iter().enumerate() {
        let raw = entry.command.or(entry.cmd).with_context(|| {
            format!(
                "[[exec_once]] #{} must specify `command` (or `cmd`)",
                idx + 1
            )
        })?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            bail!("[[exec_once]] #{} command cannot be empty", idx + 1);
        }
        commands.push(trimmed.to_string());
    }
    Ok(commands)
}

/// Parses `exec-once = <command>` entries from a Hyprland-style `.conf` string.
pub fn parse_exec_once_conf(input: &str) -> Result<Vec<String>> {
    let mut commands = Vec::new();
    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = match raw_line.find('#') {
            Some(pos) => raw_line[..pos].trim(),
            None => raw_line.trim(),
        };
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() == "exec-once" {
            let cmd = value.trim();
            if cmd.is_empty() {
                bail!("line {line_no}: `exec-once` command cannot be empty");
            }
            commands.push(cmd.to_string());
        }
    }
    Ok(commands)
}

/// Returns the CLI help text for `krystal-session`.
pub fn session_help_text() -> String {
    "\
krystal-session — Krystal Wayland session supervisor

USAGE:
    krystal-session [OPTIONS]

OPTIONS:
    --backend <winit|drm>       Compositor backend to launch (default: winit)
    --theme <preset>            Theme preset name or .toml path
    --wayland-display <name>    WAYLAND_DISPLAY socket name (default: wayland-0)
    --dry-run                   Print startup plan and environment without launching
    -h, --help                  Print help information
    -V, --version               Print version information"
        .to_string()
}

/// Deterministic startup plan computed by [`SessionSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionPlan {
    pub backend: SessionBackend,
    pub wayland_display: String,
    pub runtime_dir: PathBuf,
    pub socket_path: PathBuf,
    pub theme: Option<String>,
    pub env: BTreeMap<String, String>,
    pub steps: Vec<CommandSpec>,
    pub exec_once: Vec<String>,
}

/// Reason the supervised session terminated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionExitReason {
    CompositorExited(Option<i32>),
    SignalReceived,
}

/// Summary returned after [`SessionSupervisor::run`] completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionOutcome {
    pub reason: SessionExitReason,
    pub compositor_status: Option<i32>,
}

/// Supervises `compositor`, `ai-hub`, and `shell-kicker` for a `krystal` session.
#[derive(Debug, Clone)]
pub struct SessionSupervisor {
    config: SessionConfig,
}

impl SessionSupervisor {
    /// Creates a new [`SessionSupervisor`] with the provided configuration.
    pub fn new(config: SessionConfig) -> Self {
        Self { config }
    }

    /// Returns a reference to the session configuration.
    pub fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// Resolves `$XDG_RUNTIME_DIR` from config override or environment.
    pub fn resolve_runtime_dir(&self) -> Result<PathBuf> {
        if let Some(dir) = &self.config.runtime_dir {
            return Ok(dir.clone());
        }
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return Ok(PathBuf::from(dir));
        }
        bail!("XDG_RUNTIME_DIR is not set and no runtime_dir override was provided")
    }

    /// Builds the universal Wayland/toolkit environment variables for child processes.
    pub fn build_environment(&self) -> Result<BTreeMap<String, String>> {
        let runtime_dir = self.resolve_runtime_dir()?;
        let mut env = BTreeMap::new();
        env.insert("QT_QPA_PLATFORM".to_string(), "wayland;xcb".to_string());
        env.insert("GDK_BACKEND".to_string(), "wayland,x11,*".to_string());
        env.insert("MOZ_ENABLE_WAYLAND".to_string(), "1".to_string());
        env.insert(
            "ELECTRON_OZONE_PLATFORM_HINT".to_string(),
            "auto".to_string(),
        );
        env.insert("NIXOS_OZONE_WL".to_string(), "1".to_string());
        // Prepend the sibling binary directory (e.g. `target/debug`) to PATH so dev sessions
        // automatically launch matching local builds of `krate`, `kadenza`, and `krystal-control`.
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            let existing = std::env::var("PATH").unwrap_or_default();
            let dir_str = dir.to_string_lossy();
            if !existing.split(':').any(|p| p == dir_str.as_ref()) {
                let merged = if existing.is_empty() {
                    dir_str.into_owned()
                } else {
                    format!("{dir_str}:{existing}")
                };
                env.insert("PATH".to_string(), merged);
            }
        }
        env.insert("SDL_VIDEODRIVER".to_string(), "wayland".to_string());
        env.insert("XDG_CURRENT_DESKTOP".to_string(), "KRYSTAL".to_string());
        env.insert("XDG_SESSION_TYPE".to_string(), "wayland".to_string());
        env.insert(
            "WAYLAND_DISPLAY".to_string(),
            self.config.wayland_display.clone(),
        );
        env.insert(
            "XDG_RUNTIME_DIR".to_string(),
            runtime_dir.to_string_lossy().into_owned(),
        );
        env.insert(
            "KRYSTAL_LOG_DIR".to_string(),
            session_log_dir().to_string_lossy().into_owned(),
        );
        // Propagate cursor theme defaults so Wayland/GTK/Qt/Xwayland share a consistent pointer.
        if std::env::var_os("XCURSOR_THEME").is_none() {
            env.insert("XCURSOR_THEME".to_string(), "krystal-aero".to_string());
        }
        if std::env::var_os("XCURSOR_SIZE").is_none() {
            env.insert("XCURSOR_SIZE".to_string(), "24".to_string());
        }
        // On Arch/Omarchy, `seatd.service` is often inactive with a root-only `/run/seatd.sock`.
        // Prefer systemd-logind automatically when `LIBSEAT_BACKEND` is not explicitly set.
        if std::env::var_os("LIBSEAT_BACKEND").is_none() && Path::new("/run/systemd/seats").exists()
        {
            env.insert("LIBSEAT_BACKEND".to_string(), "logind".to_string());
        }
        if let Some(theme) = &self.config.theme {
            env.insert("KRYSTAL_THEME".to_string(), theme.clone());
        }
        Ok(env)
    }

    /// Builds the ordered startup plan without spawning any processes.
    pub fn startup_plan(&self) -> Result<SessionPlan> {
        let runtime_dir = self.resolve_runtime_dir()?;
        let socket_path = runtime_dir.join(&self.config.wayland_display);
        let env = self.build_environment()?;

        let compositor = self.config.compositor_cmd.clone().unwrap_or_else(|| {
            let bin = resolve_binary(&["compositor", "krystal-compositor"]);
            CommandSpec::new(bin, ["--backend", self.config.backend.as_str()])
        });

        let ai_hub = self.config.ai_hub_cmd.clone().unwrap_or_else(|| {
            let bin = resolve_binary(&["ai-hub"]);
            CommandSpec::new(bin, Vec::<String>::new())
        });

        let shell_kicker = self.config.shell_kicker_cmd.clone().unwrap_or_else(|| {
            let bin = resolve_binary(&["shell-kicker"]);
            let mut args = Vec::new();
            if let Some(theme) = &self.config.theme {
                args.push("--theme".to_string());
                args.push(resolve_theme_arg(theme));
            }
            CommandSpec::new(bin, args)
        });

        let exec_once: Vec<String> = self
            .config
            .exec_once
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();

        Ok(SessionPlan {
            backend: self.config.backend,
            wayland_display: self.config.wayland_display.clone(),
            runtime_dir,
            socket_path,
            theme: self.config.theme.clone(),
            env,
            steps: vec![compositor, ai_hub, shell_kicker],
            exec_once,
        })
    }

    /// Formats the `--dry-run` startup plan and environment variables for display.
    pub fn format_dry_run(&self) -> Result<String> {
        let plan = self.startup_plan()?;
        let mut out = String::new();
        out.push_str("krystal-session dry-run startup plan\n");
        out.push_str(&format!("  backend: {}\n", plan.backend));
        out.push_str(&format!("  wayland_display: {}\n", plan.wayland_display));
        out.push_str(&format!(
            "  wayland_socket: {}\n",
            plan.socket_path.display()
        ));
        if let Some(theme) = &plan.theme {
            out.push_str(&format!("  theme: {theme}\n"));
        }
        out.push_str("\nenvironment:\n");
        for (k, v) in &plan.env {
            out.push_str(&format!("  {k}={v}\n"));
        }
        out.push_str("\nstartup_order:\n");
        if let Some(comp) = plan.steps.first() {
            out.push_str(&format!("  1. {}\n", comp.format_command()));
        }
        out.push_str(&format!(
            "  2. wait for {} (timeout: {:?})\n",
            plan.socket_path.display(),
            self.config.socket_timeout
        ));
        if let Some(ai_hub) = plan.steps.get(1) {
            out.push_str(&format!("  3. {}\n", ai_hub.format_command()));
        }
        if let Some(kicker) = plan.steps.get(2) {
            out.push_str(&format!("  4. {}\n", kicker.format_command()));
        }
        for (idx, cmd) in plan.exec_once.iter().enumerate() {
            out.push_str(&format!("  {}. exec-once: {cmd}\n", idx + 5));
        }
        out.push_str(&format!(
            "\nshutdown: SIGTERM -> wait {:?} -> SIGKILL\n",
            self.config.shutdown_grace
        ));
        Ok(out)
    }

    /// Executes the supervised session until the compositor exits or a termination signal arrives.
    pub fn run(&self) -> Result<SessionOutcome> {
        let plan = self.startup_plan()?;
        let log_dir = session_log_dir();
        let _ = fs::create_dir_all(&log_dir);
        let mut session_log = prepare_log_file(&log_dir, "session").ok();
        let mut children: Vec<(&'static str, Child)> = Vec::new();

        log_session_line(
            &mut session_log,
            &format!(
                "starting krystal-session backend={} wayland_display={} socket={} log_dir={} libseat_backend={}",
                plan.backend,
                plan.wayland_display,
                plan.socket_path.display(),
                log_dir.display(),
                plan.env
                    .get("LIBSEAT_BACKEND")
                    .map(String::as_str)
                    .unwrap_or("<default>")
            ),
        );

        let compositor_spec = &plan.steps[0];
        // Remove any stale Wayland socket left behind by an earlier crash so we never
        // falsely consider the socket "ready" before the new compositor binds it.
        if plan.socket_path.exists() {
            let _ = fs::remove_file(&plan.socket_path);
        }
        let lock_path = plan.socket_path.with_extension("lock");
        if lock_path.exists() {
            let _ = fs::remove_file(&lock_path);
        }
        // When running nested (`winit`), the compositor MUST connect to the host display server
        // (e.g. Hyprland's WAYLAND_DISPLAY), while binding our own child socket via
        // `KRYSTAL_CHILD_WAYLAND_DISPLAY` so `ai-hub` and `shell-kicker` connect cleanly.
        let mut compositor_env = plan.env.clone();
        compositor_env.insert(
            "KRYSTAL_CHILD_WAYLAND_DISPLAY".to_string(),
            plan.wayland_display.clone(),
        );
        if plan.backend == SessionBackend::Winit {
            if let Ok(host_wd) = std::env::var("WAYLAND_DISPLAY")
                && !host_wd.is_empty()
            {
                compositor_env.insert("WAYLAND_DISPLAY".to_string(), host_wd);
            } else {
                compositor_env.remove("WAYLAND_DISPLAY");
            }
        }
        let compositor =
            spawn_service_logged(compositor_spec, &compositor_env, &log_dir, "compositor")
                .with_context(|| {
                    let msg = format!(
                        "failed to launch compositor ({}); see {}",
                        compositor_spec.program,
                        log_dir.join("compositor.log").display()
                    );
                    log_session_line(&mut session_log, &msg);
                    msg
                })?;
        log_session_line(
            &mut session_log,
            &format!(
                "spawned compositor pid={} cmd='{}'",
                compositor.id(),
                compositor_spec.format_command()
            ),
        );
        children.push(("compositor", compositor));

        // Poll for Wayland socket readiness before launching dependent services.
        if let Err(err) = self.wait_for_wayland_socket(&plan.socket_path, &mut children[0].1) {
            log_session_line(
                &mut session_log,
                &format!(
                    "startup failed: {err:#} (compositor log: {})",
                    log_dir.join("compositor.log").display()
                ),
            );
            terminate_children(&mut children, self.config.shutdown_grace);
            return Err(err);
        }
        log_session_line(
            &mut session_log,
            &format!("wayland socket ready: {}", plan.socket_path.display()),
        );

        if shutdown_requested() {
            log_session_line(&mut session_log, "shutdown requested after socket ready");
            terminate_children(&mut children, self.config.shutdown_grace);
            return Ok(SessionOutcome {
                reason: SessionExitReason::SignalReceived,
                compositor_status: None,
            });
        }

        // Launch ai-hub, then shell-kicker in strict order.
        for (name, spec) in [("ai-hub", &plan.steps[1]), ("shell-kicker", &plan.steps[2])] {
            match spawn_service_logged(spec, &plan.env, &log_dir, name) {
                Ok(child) => {
                    log_session_line(
                        &mut session_log,
                        &format!(
                            "spawned {name} pid={} cmd='{}'",
                            child.id(),
                            spec.format_command()
                        ),
                    );
                    children.push((name, child));
                }
                Err(err) => {
                    log_session_line(
                        &mut session_log,
                        &format!("failed to launch {name}: {err:#}"),
                    );
                    terminate_children(&mut children, self.config.shutdown_grace);
                    return Err(err).with_context(|| format!("failed to launch {name}"));
                }
            }
        }

        // Launch user `exec-once` commands in configured order after core session services.
        for cmd in &plan.exec_once {
            let spec = CommandSpec::new("sh", ["-c", cmd]);
            match spawn_service_logged(&spec, &plan.env, &log_dir, "exec-once") {
                Ok(child) => {
                    log_session_line(
                        &mut session_log,
                        &format!("spawned exec-once pid={} cmd='{cmd}'", child.id()),
                    );
                    children.push(("exec-once", child));
                }
                Err(err) => {
                    log_session_line(
                        &mut session_log,
                        &format!("failed to launch exec-once `{cmd}`: {err:#}"),
                    );
                    terminate_children(&mut children, self.config.shutdown_grace);
                    return Err(err).with_context(|| format!("failed to launch exec-once `{cmd}`"));
                }
            }
        }

        // Supervise until compositor exits or SIGINT/SIGTERM is received.
        loop {
            if shutdown_requested() {
                log_session_line(
                    &mut session_log,
                    "received shutdown signal; stopping children",
                );
                terminate_children(&mut children, self.config.shutdown_grace);
                return Ok(SessionOutcome {
                    reason: SessionExitReason::SignalReceived,
                    compositor_status: None,
                });
            }

            if let Some(status) = children[0]
                .1
                .try_wait()
                .context("failed polling compositor process")?
            {
                log_session_line(
                    &mut session_log,
                    &format!(
                        "compositor exited with status={} (log: {})",
                        format_exit_status(status),
                        log_dir.join("compositor.log").display()
                    ),
                );
                // Compositor exited; shut down remaining child services cleanly.
                let mut services: Vec<(&'static str, Child)> = children.drain(1..).collect();
                terminate_children(&mut services, self.config.shutdown_grace);
                return Ok(SessionOutcome {
                    reason: SessionExitReason::CompositorExited(status.code()),
                    compositor_status: status.code(),
                });
            }

            thread::sleep(POLL_INTERVAL);
        }
    }

    fn wait_for_wayland_socket(&self, socket_path: &Path, compositor: &mut Child) -> Result<()> {
        let deadline = Instant::now() + self.config.socket_timeout;
        loop {
            if shutdown_requested() {
                return Ok(());
            }

            if socket_path.exists() {
                return Ok(());
            }

            if let Some(status) = compositor
                .try_wait()
                .context("failed polling compositor during startup")?
            {
                bail!(
                    "compositor exited prematurely with status {} before creating {}",
                    format_exit_status(status),
                    socket_path.display()
                );
            }

            if Instant::now() >= deadline {
                bail!(
                    "timed out after {:?} waiting for Wayland socket {}",
                    self.config.socket_timeout,
                    socket_path.display()
                );
            }

            thread::sleep(POLL_INTERVAL);
        }
    }
}

/// Returns the directory where `krystal-session` writes persistent logs.
///
/// Resolution order: `$KRYSTAL_LOG_DIR`, `$XDG_STATE_HOME/krystal/logs`,
/// `$HOME/.local/state/krystal/logs`, or `/tmp/krystal-<uid>/logs`.
pub fn session_log_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("KRYSTAL_LOG_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(state) = std::env::var_os("XDG_STATE_HOME")
        && !state.is_empty()
    {
        return PathBuf::from(state).join("krystal").join("logs");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("krystal")
            .join("logs");
    }
    // SAFETY: `getuid()` is always safe to call.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/krystal-{uid}/logs"))
}

fn prepare_log_file(log_dir: &Path, service_name: &str) -> std::io::Result<File> {
    fs::create_dir_all(log_dir)?;
    let log_path = log_dir.join(format!("{service_name}.log"));
    let prev_path = log_dir.join(format!("{service_name}.prev.log"));
    if log_path.exists() {
        let _ = fs::rename(&log_path, &prev_path);
    }
    OpenOptions::new().create(true).append(true).open(&log_path)
}

fn log_session_line(file: &mut Option<File>, message: &str) {
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let line = format!("[{ts_ms}] krystal-session: {message}\n");
    eprint!("{line}");
    if let Some(f) = file.as_mut() {
        let _ = f.write_all(line.as_bytes());
        let _ = f.flush();
        let _ = f.sync_data();
    }
}

fn spawn_service_logged(
    spec: &CommandSpec,
    env: &BTreeMap<String, String>,
    log_dir: &Path,
    service_name: &str,
) -> Result<Child> {
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args).envs(env).stdin(Stdio::null());

    if let Ok(log_file) = prepare_log_file(log_dir, service_name) {
        let stderr_file = log_file.try_clone().ok();
        cmd.stdout(Stdio::from(log_file));
        if let Some(err_f) = stderr_file {
            cmd.stderr(Stdio::from(err_f));
        } else {
            cmd.stderr(Stdio::inherit());
        }
    } else {
        cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    }

    cmd.spawn()
        .with_context(|| format!("failed to spawn '{}'", spec.format_command()))
}

/// Cleanly terminates child processes in reverse startup order (`SIGTERM` -> wait -> `SIGKILL`).
fn terminate_children(children: &mut Vec<(&'static str, Child)>, grace: Duration) {
    if children.is_empty() {
        return;
    }

    // Send SIGTERM to all still-running children in reverse order.
    for (_, child) in children.iter_mut().rev() {
        if let Ok(None) = child.try_wait() {
            send_sigterm(child.id());
        }
    }

    // Wait up to `grace` for all children to exit cleanly.
    let deadline = Instant::now() + grace;
    loop {
        let mut any_alive = false;
        for (_, child) in children.iter_mut() {
            if matches!(child.try_wait(), Ok(None)) {
                any_alive = true;
            }
        }
        if !any_alive || Instant::now() >= deadline {
            break;
        }
        thread::sleep(POLL_INTERVAL);
    }

    // Escalate to SIGKILL for any remaining children and reap all handles.
    for (_, mut child) in children.drain(..).rev() {
        if matches!(child.try_wait(), Ok(None)) {
            let _ = child.kill();
        }
        let _ = child.wait();
    }
}

fn send_sigterm(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: `pid` is a valid positive child PID obtained from `Child::id()`.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

fn format_exit_status(status: ExitStatus) -> String {
    match status.code() {
        Some(code) => code.to_string(),
        None => "signal".to_string(),
    }
}

fn resolve_theme_arg(theme: &str) -> String {
    let as_path = Path::new(theme);
    if as_path.extension().is_some_and(|ext| ext == "toml") || as_path.exists() {
        return theme.to_string();
    }
    let local = PathBuf::from("themes").join(format!("{theme}.toml"));
    if local.exists() {
        return local.to_string_lossy().into_owned();
    }
    let system = PathBuf::from("/usr/share/krystal/themes").join(format!("{theme}.toml"));
    if system.exists() {
        return system.to_string_lossy().into_owned();
    }
    local.to_string_lossy().into_owned()
}

fn resolve_binary(candidates: &[&str]) -> String {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for name in candidates {
            let sibling = dir.join(name);
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for name in candidates {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return candidate.to_string_lossy().into_owned();
                }
            }
        }
    }

    candidates[0].to_string()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

    use super::*;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(name: &str) -> Self {
            let seq = TEST_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "krystal-session-test-{name}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn parse_args_supports_all_session_flags() {
        let parsed = SessionConfig::parse_args([
            "--backend",
            "drm",
            "--theme",
            "frutiger-aero",
            "--dry-run",
            "--wayland-display",
            "wayland-7",
        ])
        .expect("parse session args");

        assert_eq!(
            parsed,
            SessionParseOutcome::Run(Box::new(SessionConfig {
                backend: SessionBackend::Drm,
                theme: Some("frutiger-aero".to_string()),
                dry_run: true,
                wayland_display: "wayland-7".to_string(),
                ..SessionConfig::default()
            }))
        );
    }

    #[test]
    fn parse_args_rejects_invalid_backend() {
        let err = SessionConfig::parse_args(["--backend", "x11"]).expect_err("invalid backend");
        assert!(matches!(
            err,
            CliParseError::InvalidValue {
                flag: "--backend",
                ..
            }
        ));
    }

    #[test]
    fn dry_run_plan_includes_universal_toolkit_env_and_startup_order() {
        let temp = TempDirGuard::new("dry-run");
        let supervisor = SessionSupervisor::new(SessionConfig {
            backend: SessionBackend::Drm,
            theme: Some("liquid-glass".to_string()),
            dry_run: true,
            wayland_display: "wayland-3".to_string(),
            runtime_dir: Some(temp.path.clone()),
            compositor_cmd: Some(CommandSpec::new("krystal-compositor", ["--backend", "drm"])),
            ai_hub_cmd: Some(CommandSpec::new("ai-hub", Vec::<String>::new())),
            shell_kicker_cmd: Some(CommandSpec::new(
                "shell-kicker",
                ["--theme", "themes/liquid-glass.toml"],
            )),
            ..SessionConfig::default()
        });

        let env = supervisor.build_environment().expect("build env");
        assert_eq!(
            env.get("QT_QPA_PLATFORM").map(String::as_str),
            Some("wayland;xcb")
        );
        assert_eq!(
            env.get("GDK_BACKEND").map(String::as_str),
            Some("wayland,x11,*")
        );
        assert_eq!(env.get("MOZ_ENABLE_WAYLAND").map(String::as_str), Some("1"));
        assert_eq!(
            env.get("ELECTRON_OZONE_PLATFORM_HINT").map(String::as_str),
            Some("auto")
        );
        assert_eq!(
            env.get("SDL_VIDEODRIVER").map(String::as_str),
            Some("wayland")
        );
        assert_eq!(
            env.get("XDG_CURRENT_DESKTOP").map(String::as_str),
            Some("KRYSTAL")
        );
        assert_eq!(
            env.get("XDG_SESSION_TYPE").map(String::as_str),
            Some("wayland")
        );
        assert_eq!(
            env.get("WAYLAND_DISPLAY").map(String::as_str),
            Some("wayland-3")
        );

        let dry_run = supervisor.format_dry_run().expect("format dry run");
        let idx_comp = dry_run
            .find("1. krystal-compositor --backend drm")
            .expect("compositor step");
        let idx_wait = dry_run.find("2. wait for ").expect("wait step");
        let idx_ai = dry_run.find("3. ai-hub").expect("ai-hub step");
        let idx_kicker = dry_run
            .find("4. shell-kicker --theme themes/liquid-glass.toml")
            .expect("shell-kicker step");
        assert!(idx_comp < idx_wait && idx_wait < idx_ai && idx_ai < idx_kicker);
    }

    #[test]
    fn supervisor_enforces_startup_order_and_clean_shutdown_with_mock_processes() {
        let temp = TempDirGuard::new("order-and-shutdown");
        let log_file = temp.path.join("events.log");
        let socket_path = temp.path.join("wayland-9");

        // Mock compositor: logs start, creates WAYLAND_DISPLAY socket after 40ms, then sleeps ~250ms.
        let comp_script = format!(
            "echo 'start:compositor' >> '{log}'; sleep 0.04; : > '{sock}'; sleep 0.25; echo 'exit:compositor' >> '{log}'",
            log = log_file.display(),
            sock = socket_path.display()
        );
        // Mock ai-hub: verifies socket already exists, logs start, traps SIGTERM cleanly.
        let ai_script = format!(
            "test -e '{sock}' && echo 'start:ai-hub' >> '{log}'; trap \"echo 'term:ai-hub' >> '{log}'; exit 0\" TERM; while true; do sleep 0.05; done",
            log = log_file.display(),
            sock = socket_path.display()
        );
        // Mock shell-kicker: logs start, ignores SIGTERM to test SIGKILL escalation.
        let kicker_script = format!(
            "echo 'start:shell-kicker' >> '{log}'; trap '' TERM; while true; do sleep 0.05; done",
            log = log_file.display()
        );

        let supervisor = SessionSupervisor::new(SessionConfig {
            backend: SessionBackend::Winit,
            wayland_display: "wayland-9".to_string(),
            runtime_dir: Some(temp.path.clone()),
            socket_timeout: Duration::from_secs(2),
            shutdown_grace: Duration::from_millis(120),
            compositor_cmd: Some(CommandSpec::new("sh", ["-c", &comp_script])),
            ai_hub_cmd: Some(CommandSpec::new("sh", ["-c", &ai_script])),
            shell_kicker_cmd: Some(CommandSpec::new("sh", ["-c", &kicker_script])),
            ..SessionConfig::default()
        });

        let outcome = supervisor.run().expect("run mock session");
        assert_eq!(outcome.reason, SessionExitReason::CompositorExited(Some(0)));
        assert_eq!(outcome.compositor_status, Some(0));

        let log = fs::read_to_string(&log_file).expect("read events log");
        let lines: Vec<&str> = log.lines().collect();
        assert_eq!(lines.first().copied(), Some("start:compositor"));

        let ai_pos = lines
            .iter()
            .position(|&l| l == "start:ai-hub")
            .expect("ai-hub started");
        let kicker_pos = lines
            .iter()
            .position(|&l| l == "start:shell-kicker")
            .expect("shell-kicker started");
        let comp_exit_pos = lines
            .iter()
            .position(|&l| l == "exit:compositor")
            .expect("compositor exited");
        let ai_term_pos = lines
            .iter()
            .position(|&l| l == "term:ai-hub")
            .expect("ai-hub received SIGTERM");

        assert!(0 < ai_pos);
        assert!(ai_pos < comp_exit_pos);
        assert!(kicker_pos < comp_exit_pos);
        assert!(comp_exit_pos < ai_term_pos);
    }

    #[test]
    fn supervisor_times_out_if_wayland_socket_never_appears() {
        let temp = TempDirGuard::new("timeout");
        let marker = temp.path.join("should-not-start");
        let ai_script = format!("touch '{}'", marker.display());

        let supervisor = SessionSupervisor::new(SessionConfig {
            backend: SessionBackend::Winit,
            wayland_display: "wayland-missing".to_string(),
            runtime_dir: Some(temp.path.clone()),
            socket_timeout: Duration::from_millis(120),
            shutdown_grace: Duration::from_millis(100),
            compositor_cmd: Some(CommandSpec::new("sh", ["-c", "sleep 5"])),
            ai_hub_cmd: Some(CommandSpec::new("sh", ["-c", &ai_script])),
            shell_kicker_cmd: Some(CommandSpec::new("sh", ["-c", &ai_script])),
            ..SessionConfig::default()
        });

        let err = supervisor.run().expect_err("expected socket timeout");
        assert!(
            err.to_string().contains("timed out"),
            "unexpected error: {err}"
        );
        assert!(
            !marker.exists(),
            "dependent services must not start before Wayland socket is ready"
        );
    }

    #[test]
    fn parses_exec_once_from_conf_and_toml_and_preserves_order() {
        let temp = TempDirGuard::new("exec-once-parse");
        let conf_path = temp.path.join("session.conf");
        let toml_path = temp.path.join("session.toml");

        fs::write(
            &conf_path,
            "# startup apps\nexec-once = waybar\nexec-once = nm-applet --indicator\n",
        )
        .expect("write conf");
        fs::write(
            &toml_path,
            "[[exec_once]]\ncommand = \"krystal-audio --daemon\"\n\n[[exec_once]]\ncmd = \"wl-paste --watch cliphist store\"\n",
        )
        .expect("write toml");

        let mut cfg = SessionConfig {
            runtime_dir: Some(temp.path.clone()),
            ..SessionConfig::default()
        };
        cfg.load_exec_once_file(&conf_path).expect("load conf");
        cfg.load_exec_once_file(&toml_path).expect("load toml");

        assert_eq!(
            cfg.exec_once,
            vec![
                "waybar",
                "nm-applet --indicator",
                "krystal-audio --daemon",
                "wl-paste --watch cliphist store",
            ]
        );

        let supervisor = SessionSupervisor::new(cfg);
        let plan = supervisor.startup_plan().expect("startup plan");
        assert_eq!(
            plan.exec_once,
            vec![
                "waybar",
                "nm-applet --indicator",
                "krystal-audio --daemon",
                "wl-paste --watch cliphist store",
            ]
        );

        let dry_run = supervisor.format_dry_run().expect("dry run");
        let idx_kicker = dry_run.find("shell-kicker").expect("step 4");
        let idx_e1 = dry_run.find("5. exec-once: waybar").expect("step 5");
        let idx_e2 = dry_run
            .find("6. exec-once: nm-applet --indicator")
            .expect("step 6");
        let idx_e3 = dry_run
            .find("7. exec-once: krystal-audio --daemon")
            .expect("step 7");
        let idx_e4 = dry_run
            .find("8. exec-once: wl-paste --watch cliphist store")
            .expect("step 8");
        assert!(idx_kicker < idx_e1 && idx_e1 < idx_e2 && idx_e2 < idx_e3 && idx_e3 < idx_e4);
    }

    #[test]
    fn exec_once_rejects_empty_commands() {
        let err = parse_exec_once_conf("exec-once =   \n").expect_err("empty conf exec-once");
        assert!(err.to_string().contains("cannot be empty"));

        let err_toml = parse_exec_once_toml("[[exec_once]]\ncommand = \"  \"\n")
            .expect_err("empty toml exec-once");
        assert!(err_toml.to_string().contains("cannot be empty"));
    }

    #[test]
    fn supervisor_launches_exec_once_after_core_services_in_order() {
        let temp = TempDirGuard::new("exec-once-run");
        let log_file = temp.path.join("events.log");
        let socket_path = temp.path.join("wayland-10");

        let comp_script = format!(
            "echo 'start:compositor' >> '{log}'; sleep 0.03; : > '{sock}'; sleep 0.25",
            log = log_file.display(),
            sock = socket_path.display()
        );
        let ai_script = format!(
            "echo 'start:ai-hub' >> '{log}'; trap 'exit 0' TERM; while true; do sleep 0.05; done",
            log = log_file.display()
        );
        let kicker_script = format!(
            "echo 'start:shell-kicker' >> '{log}'; trap 'exit 0' TERM; while true; do sleep 0.05; done",
            log = log_file.display()
        );
        let exec1 = format!(
            "sleep 0.05; echo 'start:exec-1' >> '{}'",
            log_file.display()
        );
        let exec2 = format!(
            "sleep 0.05; echo 'start:exec-2' >> '{}'",
            log_file.display()
        );

        let supervisor = SessionSupervisor::new(SessionConfig {
            backend: SessionBackend::Winit,
            wayland_display: "wayland-10".to_string(),
            runtime_dir: Some(temp.path.clone()),
            socket_timeout: Duration::from_secs(2),
            shutdown_grace: Duration::from_millis(120),
            compositor_cmd: Some(CommandSpec::new("sh", ["-c", &comp_script])),
            ai_hub_cmd: Some(CommandSpec::new("sh", ["-c", &ai_script])),
            shell_kicker_cmd: Some(CommandSpec::new("sh", ["-c", &kicker_script])),
            exec_once: vec![exec1, exec2],
            ..SessionConfig::default()
        });

        let outcome = supervisor.run().expect("run session with exec_once");
        assert_eq!(outcome.reason, SessionExitReason::CompositorExited(Some(0)));

        let log = fs::read_to_string(&log_file).expect("read log");
        let lines: Vec<&str> = log.lines().collect();
        let pos_comp = lines.iter().position(|&l| l == "start:compositor").unwrap();
        let pos_ai = lines.iter().position(|&l| l == "start:ai-hub").unwrap();
        let pos_kicker = lines
            .iter()
            .position(|&l| l == "start:shell-kicker")
            .unwrap();
        let pos_e1 = lines.iter().position(|&l| l == "start:exec-1").unwrap();
        let pos_e2 = lines.iter().position(|&l| l == "start:exec-2").unwrap();

        assert!(pos_comp < pos_ai);
        assert!(pos_comp < pos_kicker);
        assert!(pos_ai < pos_e1);
        assert!(pos_kicker < pos_e1);
        assert!(pos_ai < pos_e2);
        assert!(pos_kicker < pos_e2);
    }
}
