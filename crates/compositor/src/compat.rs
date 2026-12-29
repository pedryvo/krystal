//! Runtime compatibility layer for Xwayland, toolkit environment variables,
//! and XDG desktop portals.
//!
//! Designed to be self-contained so it can be wired into DRM/KMS (`backend_drm.rs`),
//! Winit, or headless compositor loops with minimal coupling.

use std::{
    collections::BTreeMap,
    env, fs,
    ops::RangeInclusive,
    os::unix::net::UnixStream,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use tracing::{debug, info, warn};

/// Default directory where X11 UNIX domain sockets reside.
const DEFAULT_X11_SOCKET_DIR: &str = "/tmp/.X11-unix";
/// Default directory where X11 display lock files reside.
const DEFAULT_X11_LOCK_DIR: &str = "/tmp";
/// Default poll interval when waiting for Xwayland socket readiness.
const READINESS_POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Lifecycle state of the lazy `Xwayland` server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum XwaylandState {
    /// `Xwayland` has not been spawned yet (or has been cleanly shut down).
    Stopped,
    /// `Xwayland` is being spawned and we are waiting for its socket to become ready.
    Starting { display: String },
    /// `Xwayland` is running and accepting X11 clients on `display`.
    Running { display: String, pid: u32 },
    /// `Xwayland` failed to start or exited unexpectedly.
    Failed { reason: String },
}

/// Configuration for [`XwaylandManager`].
#[derive(Debug, Clone)]
pub struct XwaylandConfig {
    /// Path or name of the `Xwayland` executable.
    pub binary: PathBuf,
    /// Candidate X11 display numbers to try when allocating `DISPLAY`.
    pub display_range: RangeInclusive<u16>,
    /// Directory containing X11 UNIX sockets (defaults to `/tmp/.X11-unix`).
    pub socket_dir: PathBuf,
    /// Directory containing X11 lock files (defaults to `/tmp`).
    pub lock_dir: PathBuf,
    /// Pass `-rootless` to `Xwayland` (required for seamless Wayland integration).
    pub rootless: bool,
    /// Pass `-terminate` to `Xwayland` so it exits when the last X11 client disconnects.
    pub terminate_on_last_client: bool,
    /// Additional CLI arguments appended after standard flags.
    pub extra_args: Vec<String>,
    /// Maximum time to wait for the X11 socket to appear after spawning `Xwayland`.
    pub readiness_timeout: Duration,
}

impl Default for XwaylandConfig {
    fn default() -> Self {
        Self {
            binary: PathBuf::from("Xwayland"),
            display_range: 0..=32,
            socket_dir: PathBuf::from(DEFAULT_X11_SOCKET_DIR),
            lock_dir: PathBuf::from(DEFAULT_X11_LOCK_DIR),
            rootless: true,
            terminate_on_last_client: true,
            extra_args: Vec::new(),
            readiness_timeout: Duration::from_secs(5),
        }
    }
}

/// Unix socket pairs prepared for `Xwayland` Wayland-client and XWM (`-wm`) IPC.
#[derive(Debug)]
pub struct XwaylandSocketPair {
    /// Server-side Wayland socket held by the compositor.
    pub compositor_wayland: UnixStream,
    /// Client-side Wayland socket handed to `Xwayland` (`WAYLAND_SOCKET`).
    pub xwayland_wayland: UnixStream,
    /// Server-side XWM socket held by the compositor.
    pub compositor_wm: UnixStream,
    /// Client-side XWM socket handed to `Xwayland` via `-wm <fd>`.
    pub xwayland_wm: UnixStream,
}

impl XwaylandSocketPair {
    /// Creates both the Wayland display socket pair and the `-wm` XWM socket pair.
    ///
    /// The compositor-side endpoints are configured non-blocking so they can be
    /// polled from the main compositor event loop.
    pub fn create() -> Result<Self> {
        let (compositor_wayland, xwayland_wayland) =
            UnixStream::pair().context("create Xwayland Wayland socket pair")?;
        let (compositor_wm, xwayland_wm) =
            UnixStream::pair().context("create Xwayland -wm socket pair")?;
        compositor_wayland
            .set_nonblocking(true)
            .context("set compositor Wayland Xwayland socket non-blocking")?;
        compositor_wm
            .set_nonblocking(true)
            .context("set compositor XWM socket non-blocking")?;
        Ok(Self {
            compositor_wayland,
            xwayland_wayland,
            compositor_wm,
            xwayland_wm,
        })
    }
}

/// Structured X11 socket/lock and IPC readiness metadata for a running `Xwayland` instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XwaylandReadiness {
    /// Allocated X11 `DISPLAY` string (e.g. `":0"`).
    pub display: String,
    /// Filesystem path to the X11 UNIX domain socket (e.g. `/tmp/.X11-unix/X0`).
    pub socket_path: PathBuf,
    /// Filesystem path to the X11 display lock file (e.g. `/tmp/.X0-lock`).
    pub lock_path: PathBuf,
    /// Whether a Wayland display socket pair was prepared for this session.
    pub wayland_socket_attached: bool,
    /// Whether a `-wm` XWM socket pair was prepared for this session.
    pub wm_socket_attached: bool,
}

/// Lazy on-demand manager for the `Xwayland` compatibility server.
///
/// Nothing is spawned at construction time; [`Self::ensure_started`] allocates a
/// free `DISPLAY` socket, launches `Xwayland -rootless -terminate`, waits for
/// socket readiness, and tracks the child process for clean teardown.
#[derive(Debug)]
pub struct XwaylandManager {
    config: XwaylandConfig,
    state: XwaylandState,
    child: Option<Child>,
    sockets: Option<XwaylandSocketPair>,
    readiness: Option<XwaylandReadiness>,
}

impl Default for XwaylandManager {
    fn default() -> Self {
        Self::new(XwaylandConfig::default())
    }
}

impl XwaylandManager {
    /// Creates a new manager in [`XwaylandState::Stopped`]. No process is spawned.
    pub fn new(config: XwaylandConfig) -> Self {
        Self {
            config,
            state: XwaylandState::Stopped,
            child: None,
            sockets: None,
            readiness: None,
        }
    }

    /// Creates and stores a Wayland + `-wm` socket pair for `Xwayland`.
    pub fn prepare_sockets(&mut self) -> Result<&XwaylandSocketPair> {
        if self.sockets.is_none() {
            self.sockets = Some(XwaylandSocketPair::create()?);
        }
        Ok(self.sockets.as_ref().expect("sockets just initialized"))
    }

    /// Returns `true` if a Wayland + `-wm` socket pair is currently prepared.
    #[must_use]
    pub fn has_sockets(&self) -> bool {
        self.sockets.is_some()
    }

    /// Returns the structured X11 readiness metadata if `Xwayland` is currently running.
    #[must_use]
    pub fn readiness(&self) -> Option<&XwaylandReadiness> {
        self.readiness.as_ref()
    }

    /// Returns the current lifecycle state.
    pub fn state(&self) -> &XwaylandState {
        &self.state
    }

    /// Returns the active `DISPLAY` string (e.g. `":0"`) if `Xwayland` is running.
    pub fn display(&self) -> Option<&str> {
        match &self.state {
            XwaylandState::Running { display, .. } => Some(display.as_str()),
            _ => None,
        }
    }

    /// Returns the configuration used by this manager.
    pub fn config(&self) -> &XwaylandConfig {
        &self.config
    }

    /// Allocates the first unused X11 display string (e.g. `":0"`) in `config.display_range`.
    pub fn allocate_display(&self) -> Result<String> {
        for num in self.config.display_range.clone() {
            let socket_path = self.config.socket_dir.join(format!("X{num}"));
            let lock_path = self.config.lock_dir.join(format!(".X{num}-lock"));
            if !socket_path.exists() && !lock_path.exists() {
                return Ok(format!(":{num}"));
            }
        }
        bail!(
            "no free X11 display found in range {}..={}",
            self.config.display_range.start(),
            self.config.display_range.end()
        )
    }

    /// Builds the CLI argument vector for `Xwayland` for a given `display` (e.g. `":0"`).
    pub fn build_command_args(&self, display: &str) -> Vec<String> {
        self.build_command_args_with_wm(display, None)
    }

    /// Builds the CLI argument vector for `Xwayland`, optionally passing `-wm <fd>`.
    pub fn build_command_args_with_wm(&self, display: &str, wm_fd: Option<i32>) -> Vec<String> {
        let mut args = vec![display.to_string()];
        if self.config.rootless {
            args.push("-rootless".to_string());
        }
        if self.config.terminate_on_last_client {
            args.push("-terminate".to_string());
        }
        if let Some(fd) = wm_fd {
            args.push("-wm".to_string());
            args.push(fd.to_string());
        }
        args.extend(self.config.extra_args.iter().cloned());
        args
    }

    /// Builds a [`Command`] configured to spawn `Xwayland` on `display`.
    pub fn build_command(&self, display: &str) -> Command {
        let mut cmd = Command::new(&self.config.binary);
        cmd.args(self.build_command_args(display))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd
    }

    /// Ensures `Xwayland` is running, spawning it lazily if currently stopped or exited.
    ///
    /// Returns the allocated `DISPLAY` string (e.g. `":0"`).
    pub fn ensure_started(&mut self) -> Result<&str> {
        self.refresh_child_status();

        if let XwaylandState::Running { .. } = &self.state {
            return Ok(self.display().expect("running state always has display"));
        }

        let x11_display = self.allocate_display()?;
        self.state = XwaylandState::Starting {
            display: x11_display.clone(),
        };

        let mut cmd = self.build_command(&x11_display);
        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                let reason = format!(
                    "failed to spawn Xwayland ({}): {err}",
                    self.config.binary.display()
                );
                self.state = XwaylandState::Failed {
                    reason: reason.clone(),
                };
                bail!(reason);
            }
        };

        let socket_name = display_socket_name(&x11_display);
        let socket_path = self.config.socket_dir.join(socket_name);
        if let Err(err) = wait_for_socket_ready(
            &mut child,
            &socket_path,
            self.config.readiness_timeout,
        ) {
            let _ = child.kill();
            let _ = child.wait();
            let reason = format!("Xwayland readiness check failed for {x11_display}: {err}");
            self.state = XwaylandState::Failed {
                reason: reason.clone(),
            };
            bail!(reason);
        }

        let pid = child.id();
        let lock_name = display_lock_name(&x11_display);
        let lock_path = self.config.lock_dir.join(lock_name);
        self.child = Some(child);
        self.readiness = Some(XwaylandReadiness {
            display: x11_display.clone(),
            socket_path,
            lock_path,
            wayland_socket_attached: self.sockets.is_some(),
            wm_socket_attached: self.sockets.is_some(),
        });
        self.state = XwaylandState::Running {
            display: x11_display.clone(),
            pid,
        };
        info!(%x11_display, pid, "Xwayland started lazily");

        Ok(self.display().expect("running state always has display"))
    }

    /// Checks whether a running `Xwayland` child has exited on its own (e.g. due to `-terminate`).
    pub fn refresh_child_status(&mut self) {
        let Some(child) = self.child.as_mut() else {
            return;
        };

        match child.try_wait() {
            Ok(Some(status)) => {
                debug!(?status, "Xwayland child exited");
                self.child = None;
                self.sockets = None;
                self.readiness = None;
                self.state = XwaylandState::Stopped;
            }
            Ok(None) => {}
            Err(err) => {
                warn!(?err, "failed to poll Xwayland child status");
                self.child = None;
                self.sockets = None;
                self.readiness = None;
                self.state = XwaylandState::Failed {
                    reason: format!("failed to poll child status: {err}"),
                };
            }
        }
    }

    /// Cleanly terminates and reaps the `Xwayland` child process if running,
    /// releasing any prepared Wayland/`-wm` socket pairs and readiness state.
    pub fn shutdown(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            if let Ok(None) = child.try_wait() {
                child
                    .kill()
                    .with_context(|| format!("kill Xwayland process {pid}"))?;
            }
            child
                .wait()
                .with_context(|| format!("reap Xwayland process {pid}"))?;
            info!(pid, "Xwayland shut down cleanly");
        }
        self.sockets = None;
        self.readiness = None;
        self.state = XwaylandState::Stopped;
        Ok(())
    }

    /// Test/integration helper: drives state transitions using a custom readiness probe
    /// without requiring a real `Xwayland` binary.
    #[cfg(test)]
    fn start_with_probe<F>(&mut self, pid: u32, probe: F) -> Result<&str>
    where
        F: FnOnce(&str, &Path) -> Result<()>,
    {
        if let XwaylandState::Running { .. } = &self.state {
            return Ok(self.display().expect("running state always has display"));
        }

        let display = self.allocate_display()?;
        self.state = XwaylandState::Starting {
            display: display.clone(),
        };

        let socket_path = self.config.socket_dir.join(display_socket_name(&display));
        let lock_path = self.config.lock_dir.join(display_lock_name(&display));
        if let Err(err) = probe(&display, &socket_path) {
            self.state = XwaylandState::Failed {
                reason: err.to_string(),
            };
            return Err(err);
        }

        self.readiness = Some(XwaylandReadiness {
            display: display.clone(),
            socket_path,
            lock_path,
            wayland_socket_attached: self.sockets.is_some(),
            wm_socket_attached: self.sockets.is_some(),
        });
        self.state = XwaylandState::Running { display, pid };
        Ok(self.display().expect("running state always has display"))
    }
}

impl Drop for XwaylandManager {
    fn drop(&mut self) {
        if let Err(err) = self.shutdown() {
            warn!(?err, "error during XwaylandManager drop");
        }
    }
}

fn display_socket_name(display: &str) -> String {
    let trimmed = display.trim_start_matches(':');
    format!("X{trimmed}")
}

fn display_lock_name(display: &str) -> String {
    let trimmed = display.trim_start_matches(':');
    format!(".X{trimmed}-lock")
}

fn wait_for_socket_ready(child: &mut Child, socket_path: &Path, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        if socket_path.exists() {
            return Ok(());
        }

        if let Some(status) = child.try_wait().context("poll Xwayland process")? {
            bail!("Xwayland exited prematurely with status {status}");
        }

        if Instant::now() >= deadline {
            bail!(
                "timed out after {:?} waiting for X11 socket {}",
                timeout,
                socket_path.display()
            );
        }

        std::thread::sleep(READINESS_POLL_INTERVAL);
    }
}

/// Universal Linux toolkit environment variables for Wayland-first sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEnv {
    vars: BTreeMap<String, String>,
}

impl Default for SessionEnv {
    fn default() -> Self {
        let mut vars = BTreeMap::new();
        vars.insert("QT_QPA_PLATFORM".into(), "wayland;xcb".into());
        vars.insert("GDK_BACKEND".into(), "wayland,x11,*".into());
        vars.insert("MOZ_ENABLE_WAYLAND".into(), "1".into());
        vars.insert("ELECTRON_OZONE_PLATFORM_HINT".into(), "auto".into());
        vars.insert("SDL_VIDEODRIVER".into(), "wayland".into());
        vars.insert("XDG_CURRENT_DESKTOP".into(), "KDE35".into());
        vars.insert("XDG_SESSION_TYPE".into(), "wayland".into());
        Self { vars }
    }
}

impl SessionEnv {
    /// Creates a [`SessionEnv`] with all universal toolkit defaults and `WAYLAND_DISPLAY`.
    pub fn new(wayland_display: impl Into<String>) -> Self {
        let mut env = Self::default();
        let wayland_display = wayland_display.into();
        if !wayland_display.is_empty() {
            env.vars.insert("WAYLAND_DISPLAY".into(), wayland_display);
        }
        env
    }

    /// Sets or updates the X11 `DISPLAY` variable (typically after lazy Xwayland startup).
    pub fn with_x11_display(mut self, display: impl Into<String>) -> Self {
        self.set_x11_display(display);
        self
    }

    /// Mutably sets `DISPLAY` on an existing [`SessionEnv`].
    pub fn set_x11_display(&mut self, display: impl Into<String>) {
        let display = display.into();
        if !display.is_empty() {
            self.vars.insert("DISPLAY".into(), display);
        }
    }

    /// Inserts or overrides an arbitrary environment variable.
    pub fn set(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }

    /// Returns the value for `key`, if present.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.vars.get(key).map(String::as_str)
    }

    /// Returns the full ordered map of environment variables.
    pub fn vars(&self) -> &BTreeMap<String, String> {
        &self.vars
    }

    /// Applies all environment variables to a child [`Command`].
    pub fn apply_to_command(&self, cmd: &mut Command) {
        cmd.envs(&self.vars);
    }
}

/// Detected filesystem paths for XDG desktop portal daemons.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalAvailability {
    /// Path to `xdg-desktop-portal`, if found.
    pub xdg_desktop_portal: Option<PathBuf>,
    /// Path to `xdg-desktop-portal-wlr`, if found.
    pub xdg_desktop_portal_wlr: Option<PathBuf>,
}

impl PortalAvailability {
    /// Returns `true` when both `xdg-desktop-portal` and `xdg-desktop-portal-wlr` are available.
    pub fn is_ready(&self) -> bool {
        self.xdg_desktop_portal.is_some() && self.xdg_desktop_portal_wlr.is_some()
    }
}

/// Coordinates XDG desktop portal discovery and configuration generation for `KDE35`.
#[derive(Debug, Clone)]
pub struct PortalCoordinator {
    /// Preferred default portal backend list (e.g. `"wlr;gtk"`).
    pub default_backend: String,
    /// Preferred backend for `org.freedesktop.impl.portal.Screenshot`.
    pub screenshot_backend: String,
    /// Preferred backend for `org.freedesktop.impl.portal.ScreenCast`.
    pub screencast_backend: String,
}

impl Default for PortalCoordinator {
    fn default() -> Self {
        Self {
            default_backend: "wlr;gtk".to_string(),
            screenshot_backend: "wlr".to_string(),
            screencast_backend: "wlr".to_string(),
        }
    }
}

impl PortalCoordinator {
    /// Creates a new [`PortalCoordinator`] with default `wlr;gtk` preferences.
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks standard system directories and `PATH` for `xdg-desktop-portal`
    /// and `xdg-desktop-portal-wlr`.
    pub fn check_availability(&self) -> PortalAvailability {
        let mut dirs: Vec<PathBuf> = vec![
            PathBuf::from("/usr/libexec"),
            PathBuf::from("/usr/lib/xdg-desktop-portal"),
            PathBuf::from("/usr/lib"),
            PathBuf::from("/usr/lib/x86_64-linux-gnu"),
            PathBuf::from("/usr/local/libexec"),
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/usr/bin"),
        ];

        if let Some(path_var) = env::var_os("PATH") {
            dirs.extend(env::split_paths(&path_var));
        }

        let dir_refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
        self.check_availability_in(&dir_refs)
    }

    /// Checks the given directories for `xdg-desktop-portal` and `xdg-desktop-portal-wlr`.
    pub fn check_availability_in(&self, search_dirs: &[&Path]) -> PortalAvailability {
        PortalAvailability {
            xdg_desktop_portal: find_binary_in("xdg-desktop-portal", search_dirs),
            xdg_desktop_portal_wlr: find_binary_in("xdg-desktop-portal-wlr", search_dirs),
        }
    }

    /// Renders the INI contents of `xdg-desktop-portal/kde35-portals.conf`.
    pub fn render_portals_conf(&self) -> String {
        format!(
            "[preferred]\n\
             default={}\n\
             org.freedesktop.impl.portal.Screenshot={}\n\
             org.freedesktop.impl.portal.ScreenCast={}\n",
            self.default_backend, self.screenshot_backend, self.screencast_backend
        )
    }

    /// Writes `xdg-desktop-portal/kde35-portals.conf` under `config_home`
    /// (creating parent directories if needed) and returns the written file path.
    pub fn write_portals_conf(&self, config_home: &Path) -> Result<PathBuf> {
        let portal_dir = config_home.join("xdg-desktop-portal");
        fs::create_dir_all(&portal_dir)
            .with_context(|| format!("create portal config dir {}", portal_dir.display()))?;

        let conf_path = portal_dir.join("kde35-portals.conf");
        let contents = self.render_portals_conf();
        fs::write(&conf_path, contents)
            .with_context(|| format!("write portal config {}", conf_path.display()))?;

        debug!(path = %conf_path.display(), "generated kde35-portals.conf");
        Ok(conf_path)
    }

    /// Resolves the user's `XDG_CONFIG_HOME` (falling back to `$HOME/.config`).
    pub fn default_config_home() -> PathBuf {
        if let Some(xdg) = env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return PathBuf::from(xdg);
        }
        if let Some(home) = env::var_os("HOME") {
            return PathBuf::from(home).join(".config");
        }
        PathBuf::from(".config")
    }
}

fn find_binary_in(name: &str, search_dirs: &[&Path]) -> Option<PathBuf> {
    search_dirs
        .iter()
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn make_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_nanos();
        let dir = env::temp_dir().join(format!(
            "kde35-compat-test-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn xwayland_command_args_and_lazy_initial_state() {
        let mgr = XwaylandManager::default();
        assert_eq!(mgr.state(), &XwaylandState::Stopped);
        assert_eq!(mgr.display(), None);

        let args = mgr.build_command_args(":0");
        assert_eq!(args, vec![":0", "-rootless", "-terminate"]);

        let cmd = mgr.build_command(":2");
        assert_eq!(cmd.get_program(), "Xwayland");
        let cmd_args: Vec<&str> = cmd
            .get_args()
            .map(|a| a.to_str().expect("utf8 arg"))
            .collect();
        assert_eq!(cmd_args, vec![":2", "-rootless", "-terminate"]);
    }

    #[test]
    fn xwayland_display_allocation_skips_occupied_sockets_and_locks() {
        let temp = make_temp_dir("xwayland-alloc");
        let socket_dir = temp.join("sockets");
        let lock_dir = temp.join("locks");
        fs::create_dir_all(&socket_dir).unwrap();
        fs::create_dir_all(&lock_dir).unwrap();

        // Occupy :0 via socket and :1 via lock file.
        fs::write(socket_dir.join("X0"), b"").unwrap();
        fs::write(lock_dir.join(".X1-lock"), b"1234\n").unwrap();

        let mgr = XwaylandManager::new(XwaylandConfig {
            socket_dir,
            lock_dir,
            display_range: 0..=4,
            ..Default::default()
        });

        let allocated = mgr.allocate_display().expect("should allocate :2");
        assert_eq!(allocated, ":2");

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn xwayland_state_transitions_and_teardown() {
        let temp = make_temp_dir("xwayland-state");
        let socket_dir = temp.join("sockets");
        let lock_dir = temp.join("locks");
        fs::create_dir_all(&socket_dir).unwrap();
        fs::create_dir_all(&lock_dir).unwrap();

        let mut mgr = XwaylandManager::new(XwaylandConfig {
            socket_dir: socket_dir.clone(),
            lock_dir,
            display_range: 0..=4,
            ..Default::default()
        });

        assert_eq!(mgr.state(), &XwaylandState::Stopped);

        // Failed probe transitions to Failed.
        let err = mgr
            .start_with_probe(4242, |_display, _sock| bail!("mock spawn failure"))
            .unwrap_err();
        assert!(err.to_string().contains("mock spawn failure"));
        assert!(matches!(mgr.state(), XwaylandState::Failed { .. }));

        // Successful probe transitions Stopped/Failed -> Starting -> Running.
        let display = mgr
            .start_with_probe(4242, |_display, sock| {
                fs::write(sock, b"")?;
                Ok(())
            })
            .expect("probe should succeed")
            .to_string();
        assert_eq!(display, ":0");
        assert_eq!(
            mgr.state(),
            &XwaylandState::Running {
                display: ":0".to_string(),
                pid: 4242
            }
        );
        assert_eq!(mgr.display(), Some(":0"));

        // Second call is idempotent and keeps Running state.
        let display_again = mgr
            .start_with_probe(9999, |_, _| bail!("should not re-run"))
            .expect("already running");
        assert_eq!(display_again, ":0");

        // Clean teardown resets state to Stopped.
        mgr.shutdown().expect("shutdown succeeds");
        assert_eq!(mgr.state(), &XwaylandState::Stopped);
        assert_eq!(mgr.display(), None);

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn session_env_contains_universal_toolkit_vars() {
        let mut env = SessionEnv::new("wayland-1");
        assert_eq!(env.get("QT_QPA_PLATFORM"), Some("wayland;xcb"));
        assert_eq!(env.get("GDK_BACKEND"), Some("wayland,x11,*"));
        assert_eq!(env.get("MOZ_ENABLE_WAYLAND"), Some("1"));
        assert_eq!(env.get("ELECTRON_OZONE_PLATFORM_HINT"), Some("auto"));
        assert_eq!(env.get("SDL_VIDEODRIVER"), Some("wayland"));
        assert_eq!(env.get("XDG_CURRENT_DESKTOP"), Some("KDE35"));
        assert_eq!(env.get("XDG_SESSION_TYPE"), Some("wayland"));
        assert_eq!(env.get("WAYLAND_DISPLAY"), Some("wayland-1"));
        assert_eq!(env.get("DISPLAY"), None);

        env.set_x11_display(":0");
        assert_eq!(env.get("DISPLAY"), Some(":0"));

        let mut cmd = Command::new("true");
        env.apply_to_command(&mut cmd);
        let applied: BTreeMap<&str, Option<&str>> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_str().unwrap(), v.and_then(|s| s.to_str())))
            .collect();
        assert_eq!(applied.get("QT_QPA_PLATFORM"), Some(&Some("wayland;xcb")));
        assert_eq!(applied.get("XDG_CURRENT_DESKTOP"), Some(&Some("KDE35")));
        assert_eq!(applied.get("DISPLAY"), Some(&Some(":0")));
    }

    #[test]
    fn portal_coordinator_generates_conf_and_detects_binaries_in_temp_dir() {
        let temp = make_temp_dir("portal");
        let bin_dir = temp.join("libexec");
        fs::create_dir_all(&bin_dir).unwrap();

        let coordinator = PortalCoordinator::new();

        // Initially missing.
        let missing = coordinator.check_availability_in(&[bin_dir.as_path()]);
        assert!(!missing.is_ready());
        assert_eq!(missing.xdg_desktop_portal, None);
        assert_eq!(missing.xdg_desktop_portal_wlr, None);

        // Create mock portal binaries.
        let portal_bin = bin_dir.join("xdg-desktop-portal");
        let wlr_bin = bin_dir.join("xdg-desktop-portal-wlr");
        fs::write(&portal_bin, b"#!/bin/sh\n").unwrap();
        fs::write(&wlr_bin, b"#!/bin/sh\n").unwrap();

        let avail = coordinator.check_availability_in(&[bin_dir.as_path()]);
        assert!(avail.is_ready());
        assert_eq!(avail.xdg_desktop_portal, Some(portal_bin));
        assert_eq!(avail.xdg_desktop_portal_wlr, Some(wlr_bin));

        // Generate xdg-desktop-portal/kde35-portals.conf in temp config_home.
        let config_home = temp.join("config");
        let conf_path = coordinator
            .write_portals_conf(&config_home)
            .expect("write kde35-portals.conf");
        assert_eq!(
            conf_path,
            config_home.join("xdg-desktop-portal/kde35-portals.conf")
        );

        let contents = fs::read_to_string(&conf_path).expect("read generated conf");
        assert!(contents.contains("[preferred]"));
        assert!(contents.contains("default=wlr;gtk"));
        assert!(contents.contains("org.freedesktop.impl.portal.Screenshot=wlr"));
        assert!(contents.contains("org.freedesktop.impl.portal.ScreenCast=wlr"));

        let _ = fs::remove_dir_all(&temp);
    }

    #[test]
    fn xwayland_socket_pair_wm_args_and_readiness_cleanup() {
        let temp = make_temp_dir("xwayland-sockets");
        let socket_dir = temp.join("sockets");
        let lock_dir = temp.join("locks");
        fs::create_dir_all(&socket_dir).unwrap();
        fs::create_dir_all(&lock_dir).unwrap();

        let mut mgr = XwaylandManager::new(XwaylandConfig {
            socket_dir: socket_dir.clone(),
            lock_dir: lock_dir.clone(),
            display_range: 0..=4,
            ..Default::default()
        });
        assert!(!mgr.has_sockets());
        assert!(mgr.readiness().is_none());

        let args = mgr.build_command_args_with_wm(":3", Some(17));
        assert_eq!(args, vec![":3", "-rootless", "-terminate", "-wm", "17"]);

        let pair = mgr.prepare_sockets().expect("prepare Xwayland socket pair");
        // Verify both pairs are connected and non-blocking on compositor side.
        let mut msg = [0u8; 4];
        assert!(matches!(
            std::io::Read::read(&mut (&pair.compositor_wayland), &mut msg),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
        assert!(matches!(
            std::io::Read::read(&mut (&pair.compositor_wm), &mut msg),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ));
        assert!(mgr.has_sockets());

        mgr.start_with_probe(9001, |_display, sock| {
            fs::write(sock, b"")?;
            Ok(())
        })
        .expect("start with probe");

        let readiness = mgr.readiness().expect("readiness metadata populated");
        assert_eq!(readiness.display, ":0");
        assert_eq!(readiness.socket_path, socket_dir.join("X0"));
        assert_eq!(readiness.lock_path, lock_dir.join(".X0-lock"));
        assert!(readiness.wayland_socket_attached);
        assert!(readiness.wm_socket_attached);

        mgr.shutdown().expect("clean shutdown");
        assert!(!mgr.has_sockets());
        assert!(mgr.readiness().is_none());
        assert_eq!(mgr.state(), &XwaylandState::Stopped);

        let _ = fs::remove_dir_all(&temp);
    }
}
