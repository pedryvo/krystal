//! Omarchy-style desktop utilities for `krystal-cli`.
//!
//! Self-contained module providing:
//! - [`WebAppBuilder`]: `krystal webapp create <name> <url>`
//! - [`ScreenshotTool`]: `krystal shot area | window | full`
//! - [`ScreenRecorder`]: `krystal record start | stop | gif`
//! - [`FirstRunSetup`]: `krystal init`

use std::env;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use theme_engine::ThemeManifest;

/// Errors returned by `krystal-cli` desktop utilities.
#[derive(Debug)]
pub enum UtilError {
    InvalidArgument(String),
    CommandFailed {
        program: String,
        status_code: Option<i32>,
        stderr: String,
    },
    AlreadyRunning(String),
    NotRunning(String),
    Io(io::Error),
    Theme(String),
}

impl fmt::Display for UtilError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(msg) => write!(f, "invalid argument: {msg}"),
            Self::CommandFailed {
                program,
                status_code,
                stderr,
            } => {
                if let Some(code) = status_code {
                    write!(f, "command `{program}` exited with {code}: {stderr}")
                } else {
                    write!(f, "command `{program}` failed: {stderr}")
                }
            }
            Self::AlreadyRunning(msg) => write!(f, "already running: {msg}"),
            Self::NotRunning(msg) => write!(f, "not running: {msg}"),
            Self::Io(err) => write!(f, "I/O error: {err}"),
            Self::Theme(msg) => write!(f, "theme error: {msg}"),
        }
    }
}

impl std::error::Error for UtilError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for UtilError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Output captured from an external command invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub status_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Abstraction over process execution for unit-testing CLI utilities without a live display.
pub trait CommandRunner {
    /// Run a command to completion, optionally writing `stdin` bytes.
    fn run(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, UtilError>;

    /// Spawn a background process and return its OS process ID.
    fn spawn(&self, program: &str, args: &[&str]) -> Result<u32, UtilError>;

    /// Return `true` if `program` is available on `PATH` (or absolute path).
    fn command_exists(&self, program: &str) -> bool;
}

/// Production [`CommandRunner`] backed by `std::process::Command`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {
    fn run(
        &self,
        program: &str,
        args: &[&str],
        stdin: Option<&[u8]>,
    ) -> Result<CommandOutput, UtilError> {
        let mut cmd = Command::new(program);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());

        if stdin.is_some() {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }

        let mut child = cmd.spawn().map_err(|err| UtilError::CommandFailed {
            program: program.to_string(),
            status_code: None,
            stderr: err.to_string(),
        })?;

        if let Some(input) = stdin
            && let Some(mut child_stdin) = child.stdin.take()
        {
            child_stdin.write_all(input)?;
        }

        let output = child.wait_with_output()?;
        let status_code = output.status.code().unwrap_or(-1);
        if !output.status.success() {
            return Err(UtilError::CommandFailed {
                program: program.to_string(),
                status_code: Some(status_code),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }

        Ok(CommandOutput {
            status_code,
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }

    fn spawn(&self, program: &str, args: &[&str]) -> Result<u32, UtilError> {
        let child = Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| UtilError::CommandFailed {
                program: program.to_string(),
                status_code: None,
                stderr: err.to_string(),
            })?;
        Ok(child.id())
    }

    fn command_exists(&self, program: &str) -> bool {
        let candidate = Path::new(program);
        if candidate.is_absolute() {
            return candidate.is_file();
        }
        let Some(path_var) = env::var_os("PATH") else {
            return false;
        };
        env::split_paths(&path_var).any(|dir| dir.join(program).is_file())
    }
}

// ---------------------------------------------------------------------------
// 1. WebAppBuilder (`krystal webapp create <name> <url>`)
// ---------------------------------------------------------------------------

/// Supported browsers for standalone Web App `.desktop` entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserKind {
    Chromium,
    GoogleChrome,
    MicrosoftEdge,
    Firefox,
}

impl BrowserKind {
    /// Executable name on `PATH`.
    pub fn executable(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::GoogleChrome => "google-chrome",
            Self::MicrosoftEdge => "microsoft-edge",
            Self::Firefox => "firefox",
        }
    }

    /// Priority order for auto-detecting an installed browser.
    pub const DETECTION_ORDER: [Self; 4] = [
        Self::Chromium,
        Self::GoogleChrome,
        Self::MicrosoftEdge,
        Self::Firefox,
    ];
}

/// Specification for a generated Web App `.desktop` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebAppSpec {
    pub name: String,
    pub url: String,
    pub icon: String,
    pub wm_class: String,
    pub browser: BrowserKind,
}

/// Generates minimalist `.desktop` entries for web apps with `StartupWMClass` for SSD borders.
#[derive(Debug, Clone)]
pub struct WebAppBuilder {
    applications_dir: PathBuf,
    preferred_browser: Option<BrowserKind>,
}

impl WebAppBuilder {
    /// Create a builder targeting the specified applications directory.
    pub fn new(applications_dir: impl Into<PathBuf>) -> Self {
        Self {
            applications_dir: applications_dir.into(),
            preferred_browser: None,
        }
    }

    /// Create a builder targeting `$XDG_DATA_HOME/applications` or `~/.local/share/applications`.
    pub fn default_user_dir() -> Result<Self, UtilError> {
        let dir = if let Some(xdg) = env::var_os("XDG_DATA_HOME") {
            PathBuf::from(xdg).join("applications")
        } else {
            home_dir()?.join(".local/share/applications")
        };
        Ok(Self::new(dir))
    }

    /// Override browser selection instead of auto-detecting on `PATH`.
    #[allow(dead_code)]
    pub fn with_browser(mut self, browser: BrowserKind) -> Self {
        self.preferred_browser = Some(browser);
        self
    }

    /// Create and write a `.desktop` file for `<name>` and `<url>`, returning its path and spec.
    pub fn create(
        &self,
        name: &str,
        url: &str,
        runner: &dyn CommandRunner,
    ) -> Result<(PathBuf, WebAppSpec), UtilError> {
        let trimmed_name = name.trim();
        if trimmed_name.is_empty() {
            return Err(UtilError::InvalidArgument(
                "web app name cannot be empty".to_string(),
            ));
        }

        let normalized_url = normalize_url(url)?;
        let slug = slugify(trimmed_name);
        if slug.is_empty() {
            return Err(UtilError::InvalidArgument(
                "web app name must contain alphanumeric characters".to_string(),
            ));
        }

        let browser = self.detect_browser(runner);
        let wm_class = format!("krystal-webapp-{slug}");
        let icon = format!("krystal-webapp-{slug}");

        let spec = WebAppSpec {
            name: trimmed_name.to_string(),
            url: normalized_url,
            icon,
            wm_class,
            browser,
        };

        fs::create_dir_all(&self.applications_dir)?;
        let desktop_path = self
            .applications_dir
            .join(format!("{}.desktop", spec.wm_class));
        let content = render_desktop_entry(&spec);
        fs::write(&desktop_path, content)?;

        Ok((desktop_path, spec))
    }

    fn detect_browser(&self, runner: &dyn CommandRunner) -> BrowserKind {
        if let Some(browser) = self.preferred_browser {
            return browser;
        }
        for candidate in BrowserKind::DETECTION_ORDER {
            if runner.command_exists(candidate.executable()) {
                return candidate;
            }
        }
        BrowserKind::Chromium
    }
}

fn normalize_url(raw: &str) -> Result<String, UtilError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(UtilError::InvalidArgument(
            "web app URL cannot be empty".to_string(),
        ));
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Ok(trimmed.to_string());
    }
    if trimmed.contains("://") {
        return Err(UtilError::InvalidArgument(format!(
            "unsupported URL scheme in `{trimmed}` (expected http:// or https://)"
        )));
    }
    Ok(format!("https://{trimmed}"))
}

fn slugify(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

fn render_desktop_entry(spec: &WebAppSpec) -> String {
    let exec_line = match spec.browser {
        BrowserKind::Chromium | BrowserKind::GoogleChrome | BrowserKind::MicrosoftEdge => {
            format!(
                "{} --app={} --class={}",
                spec.browser.executable(),
                spec.url,
                spec.wm_class
            )
        }
        BrowserKind::Firefox => {
            format!(
                "{} --new-window {} --name {}",
                spec.browser.executable(),
                spec.url,
                spec.wm_class
            )
        }
    };

    format!(
        "[Desktop Entry]\n\
         Version=1.0\n\
         Type=Application\n\
         Name={name}\n\
         Comment=Web App for {name}\n\
         Exec={exec_line}\n\
         Icon={icon}\n\
         Terminal=false\n\
         Categories=Network;WebBrowser;\n\
         StartupWMClass={wm_class}\n\
         StartupNotify=true\n",
        name = spec.name,
        icon = spec.icon,
        wm_class = spec.wm_class,
    )
}

// ---------------------------------------------------------------------------
// 2. ScreenshotTool (`krystal shot area | window | full`)
// ---------------------------------------------------------------------------

/// Capture mode for [`ScreenshotTool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenshotMode {
    Area,
    Window,
    Full,
}

impl ScreenshotMode {
    pub fn parse(s: &str) -> Result<Self, UtilError> {
        match s {
            "area" => Ok(Self::Area),
            "window" => Ok(Self::Window),
            "full" => Ok(Self::Full),
            other => Err(UtilError::InvalidArgument(format!(
                "unknown screenshot mode `{other}` (expected area, window, or full)"
            ))),
        }
    }
}

/// Result of a screenshot capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenshotResult {
    pub path: PathBuf,
    pub copied_to_clipboard: bool,
}

/// Orchestrates `grim`, `slurp`, and `wl-copy` (`wl-clipboard`).
#[derive(Debug, Clone)]
pub struct ScreenshotTool {
    output_dir: PathBuf,
}

impl ScreenshotTool {
    /// Create a screenshot tool saving PNGs into `output_dir`.
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
        }
    }

    /// Create a screenshot tool targeting `~/Pictures/Screenshots`.
    pub fn default_user_dir() -> Result<Self, UtilError> {
        Ok(Self::new(home_dir()?.join("Pictures/Screenshots")))
    }

    /// Capture a screenshot in the given mode, save it, and copy PNG data to the Wayland clipboard.
    pub fn capture(
        &self,
        mode: ScreenshotMode,
        runner: &dyn CommandRunner,
    ) -> Result<ScreenshotResult, UtilError> {
        let timestamp = unix_timestamp_secs();
        self.capture_with_filename(mode, &format!("screenshot-{timestamp}.png"), runner)
    }

    /// Capture a screenshot using an explicit filename (useful for deterministic tests).
    pub fn capture_with_filename(
        &self,
        mode: ScreenshotMode,
        filename: &str,
        runner: &dyn CommandRunner,
    ) -> Result<ScreenshotResult, UtilError> {
        fs::create_dir_all(&self.output_dir)?;
        let output_path = self.output_dir.join(filename);
        let output_str = output_path.to_string_lossy().to_string();

        match mode {
            ScreenshotMode::Area | ScreenshotMode::Window => {
                let slurp_out = runner.run("slurp", &[], None)?;
                let region = String::from_utf8_lossy(&slurp_out.stdout)
                    .trim()
                    .to_string();
                if region.is_empty() {
                    return Err(UtilError::InvalidArgument(
                        "slurp returned an empty region".to_string(),
                    ));
                }
                runner.run("grim", &["-g", &region, &output_str], None)?;
            }
            ScreenshotMode::Full => {
                runner.run("grim", &[&output_str], None)?;
            }
        }

        let png_bytes = fs::read(&output_path).unwrap_or_default();
        runner.run("wl-copy", &["--type", "image/png"], Some(&png_bytes))?;

        Ok(ScreenshotResult {
            path: output_path,
            copied_to_clipboard: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 3. ScreenRecorder (`krystal record start | stop | gif`)
// ---------------------------------------------------------------------------

/// Action for [`ScreenRecorder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordAction {
    Start,
    Stop,
    Gif,
}

impl RecordAction {
    pub fn parse(s: &str) -> Result<Self, UtilError> {
        match s {
            "start" => Ok(Self::Start),
            "stop" => Ok(Self::Stop),
            "gif" => Ok(Self::Gif),
            other => Err(UtilError::InvalidArgument(format!(
                "unknown record action `{other}` (expected start, stop, or gif)"
            ))),
        }
    }
}

/// Result of a screen recorder command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordResult {
    Started { pid: u32, output_path: PathBuf },
    Stopped { pid: u32 },
}

/// Orchestrates `wf-recorder` via [`CommandRunner`] with a PID state file.
#[derive(Debug, Clone)]
pub struct ScreenRecorder {
    output_dir: PathBuf,
    runtime_dir: PathBuf,
}

impl ScreenRecorder {
    /// Create a recorder with explicit output and runtime state directories.
    pub fn new(output_dir: impl Into<PathBuf>, runtime_dir: impl Into<PathBuf>) -> Self {
        Self {
            output_dir: output_dir.into(),
            runtime_dir: runtime_dir.into(),
        }
    }

    /// Create a recorder using `~/Videos/Recordings` and `$XDG_RUNTIME_DIR/krystal`.
    pub fn default_user_dirs() -> Result<Self, UtilError> {
        let output_dir = home_dir()?.join("Videos/Recordings");
        let runtime_dir = if let Some(xdg) = env::var_os("XDG_RUNTIME_DIR") {
            PathBuf::from(xdg).join("krystal")
        } else {
            env::temp_dir().join("krystal-runtime")
        };
        Ok(Self::new(output_dir, runtime_dir))
    }

    fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("wf-recorder.pid")
    }

    /// Execute a recording action (`start`, `stop`, or `gif`).
    pub fn execute(
        &self,
        action: RecordAction,
        runner: &dyn CommandRunner,
    ) -> Result<RecordResult, UtilError> {
        let ts = unix_timestamp_secs();
        match action {
            RecordAction::Start => self.start_with_filename(&format!("recording-{ts}.mp4"), runner),
            RecordAction::Stop => self.stop(runner),
            RecordAction::Gif => self.gif_with_filename(&format!("recording-{ts}.gif"), runner),
        }
    }

    /// Start an MP4 screen recording with an explicit filename.
    pub fn start_with_filename(
        &self,
        filename: &str,
        runner: &dyn CommandRunner,
    ) -> Result<RecordResult, UtilError> {
        if self.pid_file().exists() {
            return Err(UtilError::AlreadyRunning(
                "wf-recorder PID file already exists; run `krystal record stop` first".to_string(),
            ));
        }

        fs::create_dir_all(&self.output_dir)?;
        fs::create_dir_all(&self.runtime_dir)?;

        let output_path = self.output_dir.join(filename);
        let output_str = output_path.to_string_lossy().to_string();
        let pid = runner.spawn("wf-recorder", &["-f", &output_str])?;
        fs::write(self.pid_file(), pid.to_string())?;

        Ok(RecordResult::Started { pid, output_path })
    }

    /// Start a GIF screen recording using `wf-recorder -c gif`.
    pub fn gif_with_filename(
        &self,
        filename: &str,
        runner: &dyn CommandRunner,
    ) -> Result<RecordResult, UtilError> {
        if self.pid_file().exists() {
            return Err(UtilError::AlreadyRunning(
                "wf-recorder PID file already exists; run `krystal record stop` first".to_string(),
            ));
        }

        fs::create_dir_all(&self.output_dir)?;
        fs::create_dir_all(&self.runtime_dir)?;

        let output_path = self.output_dir.join(filename);
        let output_str = output_path.to_string_lossy().to_string();
        let pid = runner.spawn("wf-recorder", &["-c", "gif", "-f", &output_str])?;
        fs::write(self.pid_file(), pid.to_string())?;

        Ok(RecordResult::Started { pid, output_path })
    }

    /// Stop the active `wf-recorder` process by sending `SIGINT` and removing the PID file.
    pub fn stop(&self, runner: &dyn CommandRunner) -> Result<RecordResult, UtilError> {
        let pid_path = self.pid_file();
        if !pid_path.exists() {
            return Err(UtilError::NotRunning(
                "no active wf-recorder session found".to_string(),
            ));
        }

        let raw_pid = fs::read_to_string(&pid_path)?;
        let pid: u32 = raw_pid.trim().parse().map_err(|_| {
            UtilError::InvalidArgument(format!("corrupt PID file content `{}`", raw_pid.trim()))
        })?;
        let pid_str = pid.to_string();

        runner.run("kill", &["-INT", &pid_str], None)?;
        fs::remove_file(&pid_path)?;

        Ok(RecordResult::Stopped { pid })
    }
}

// ---------------------------------------------------------------------------
// 4. FirstRunSetup (`krystal init`)
// ---------------------------------------------------------------------------

/// Detected GPU vendor from `/sys/class/drm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    Virtio,
    Unknown(String),
}

impl GpuVendor {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Intel => "intel",
            Self::Virtio => "virtio",
            Self::Unknown(s) => s.as_str(),
        }
    }
}

/// Detected GPU card metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    pub card: String,
    pub vendor: GpuVendor,
    pub driver: Option<String>,
}

/// Keyboard layout configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardLayout {
    pub layout: String,
    pub variant: String,
}

/// Paths and environment overrides for [`FirstRunSetup`].
#[derive(Debug, Clone)]
pub struct SetupPaths {
    pub sys_drm_dir: PathBuf,
    pub etc_dir: PathBuf,
    pub config_dir: PathBuf,
    pub locale_hint: Option<String>,
}

impl SetupPaths {
    pub fn system_default() -> Result<Self, UtilError> {
        let config_dir = if let Some(xdg) = env::var_os("XDG_CONFIG_HOME") {
            PathBuf::from(xdg).join("krystal")
        } else {
            home_dir()?.join(".config/krystal")
        };
        let locale_hint = env::var("LC_ALL")
            .ok()
            .or_else(|| env::var("LANG").ok())
            .or_else(|| env::var("XKB_DEFAULT_LAYOUT").ok());

        Ok(Self {
            sys_drm_dir: PathBuf::from("/sys/class/drm"),
            etc_dir: PathBuf::from("/etc"),
            config_dir,
            locale_hint,
        })
    }
}

/// Summary report of hardware detection and generated configuration files.
#[derive(Debug, Clone, PartialEq)]
pub struct InitReport {
    pub gpus: Vec<GpuInfo>,
    pub max_resolution: Option<(u32, u32)>,
    pub scale_factor: f32,
    pub keyboard: KeyboardLayout,
    pub xwayland_available: bool,
    pub krystal_config_path: PathBuf,
    pub theme_config_path: PathBuf,
    pub plugins_config_path: PathBuf,
    pub bindings_config_path: PathBuf,
}

/// Default Hyprland-style keybindings written to `~/.config/krystal/bindings.toml` on first run.
pub const DEFAULT_BINDINGS_TOML: &str = r#"# Krystal / krystal Keybindings (Hyprland-style)
# Edit this file (or use Hyprland syntax in ~/.config/krystal/bindings.conf)
# and reload/restart your session to customize shortcuts.

# --- Applications & Launchers ---
[[bind]]
mods = ["Super"]
key = "Return"
action = "exec"
args = "ghostty"

[[bind]]
mods = ["Alt"]
key = "F2"
action = "krunner"

[[bind]]
mods = ["Super"]
key = "Space"
action = "krunner"

[[bind]]
mods = ["Super", "Alt"]
key = "Space"
action = "power_user_menu"

[[bind]]
mods = ["Super"]
key = "D"
action = "dictation_toggle"

# --- Window Management & Hybrid Tiling ---
[[bind]]
mods = ["Super"]
key = "Q"
action = "close_window"

[[bind]]
mods = ["Super"]
key = "T"
action = "toggle_workspace_tiling"

[[bind]]
mods = ["Super"]
key = "F"
action = "maximize_window"

[[bind]]
mods = ["Super", "Shift"]
key = "F"
action = "toggle_window_floating"

[[bind]]
mods = ["Super"]
key = "Left"
action = "focus_dir"
args = "left"

[[bind]]
mods = ["Super"]
key = "Right"
action = "focus_dir"
args = "right"

[[bind]]
mods = ["Super"]
key = "Up"
action = "focus_dir"
args = "up"

[[bind]]
mods = ["Super"]
key = "Down"
action = "focus_dir"
args = "down"

[[bind]]
mods = ["Super", "Shift"]
key = "Left"
action = "move_or_snap_dir"
args = "left"

[[bind]]
mods = ["Super", "Shift"]
key = "Right"
action = "move_or_snap_dir"
args = "right"

[[bind]]
mods = ["Super", "Shift"]
key = "Up"
action = "move_or_snap_dir"
args = "up"

[[bind]]
mods = ["Super", "Shift"]
key = "Down"
action = "move_or_snap_dir"
args = "down"

[[bind]]
mods = ["Alt"]
key = "Tab"
action = "switcher_next"

# --- Virtual Desktops (1..8) ---
[[bind]]
mods = ["Super"]
key = "1"
action = "workspace"
args = "1"

[[bind]]
mods = ["Super"]
key = "2"
action = "workspace"
args = "2"

[[bind]]
mods = ["Super"]
key = "3"
action = "workspace"
args = "3"

[[bind]]
mods = ["Super"]
key = "4"
action = "workspace"
args = "4"

[[bind]]
mods = ["Super"]
key = "5"
action = "workspace"
args = "5"

[[bind]]
mods = ["Super"]
key = "6"
action = "workspace"
args = "6"

[[bind]]
mods = ["Super"]
key = "7"
action = "workspace"
args = "7"

[[bind]]
mods = ["Super"]
key = "8"
action = "workspace"
args = "8"

[[bind]]
mods = ["Super", "Shift"]
key = "1"
action = "move_to_desktop"
args = "1"

[[bind]]
mods = ["Super", "Shift"]
key = "2"
action = "move_to_desktop"
args = "2"

[[bind]]
mods = ["Super", "Shift"]
key = "3"
action = "move_to_desktop"
args = "3"

[[bind]]
mods = ["Super", "Shift"]
key = "4"
action = "move_to_desktop"
args = "4"

[[bind]]
mods = ["Super", "Shift"]
key = "5"
action = "move_to_desktop"
args = "5"

[[bind]]
mods = ["Super", "Shift"]
key = "6"
action = "move_to_desktop"
args = "6"

[[bind]]
mods = ["Super", "Shift"]
key = "7"
action = "move_to_desktop"
args = "7"

[[bind]]
mods = ["Super", "Shift"]
key = "8"
action = "move_to_desktop"
args = "8"

# --- Session & Screenshots ---
[[bind]]
mods = ["Super"]
key = "L"
action = "lock_session"

[[bind]]
mods = []
key = "Print"
action = "exec"
args = "krystal shot area"

[[bind]]
mods = ["Shift"]
key = "Print"
action = "exec"
args = "krystal shot full"

# --- Audio & Media Keys ---
[[bind]]
mods = []
key = "XF86AudioRaiseVolume"
action = "audio_volume_up"

[[bind]]
mods = []
key = "XF86AudioLowerVolume"
action = "audio_volume_down"

[[bind]]
mods = []
key = "XF86AudioMute"
action = "audio_mute"

[[bind]]
mods = []
key = "XF86AudioPlay"
action = "media_play_pause"

[[bind]]
mods = []
key = "XF86AudioNext"
action = "media_next"

[[bind]]
mods = []
key = "XF86AudioPrev"
action = "media_prev"
"#;

/// Detects hardware/environment and initializes default `plastik` theme & essential plugins.
#[derive(Debug, Clone)]
pub struct FirstRunSetup {
    paths: SetupPaths,
}

impl FirstRunSetup {
    pub fn new(paths: SetupPaths) -> Self {
        Self { paths }
    }

    pub fn system_default() -> Result<Self, UtilError> {
        Ok(Self::new(SetupPaths::system_default()?))
    }

    /// Run hardware/environment detection and write `krystal.toml`, `theme.toml`, and `plugins.toml`.
    pub fn run(&self, runner: &dyn CommandRunner) -> Result<InitReport, UtilError> {
        let gpus = detect_gpus(&self.paths.sys_drm_dir);
        let max_resolution = detect_max_resolution(&self.paths.sys_drm_dir);
        let scale_factor = recommend_scale_factor(max_resolution);
        let keyboard =
            detect_keyboard_layout(&self.paths.etc_dir, self.paths.locale_hint.as_deref());
        let xwayland_available = runner.command_exists("Xwayland");

        fs::create_dir_all(&self.paths.config_dir)?;

        let krystal_config_path = self.paths.config_dir.join("krystal.toml");
        let theme_config_path = self.paths.config_dir.join("theme.toml");
        let plugins_config_path = self.paths.config_dir.join("plugins.toml");

        let gpu_summary = gpus.first().map(|g| g.vendor.as_str()).unwrap_or("unknown");

        let krystal_toml = format!(
            "# Generated by krystal init\n\
             [session]\n\
             theme = \"plastik\"\n\
             xwayland = {xwayland_available}\n\
             gpu_vendor = \"{gpu_summary}\"\n\
             \n\
             [display]\n\
             scale_factor = {scale_factor:.2}\n\
             \n\
             [input.keyboard]\n\
             layout = \"{layout}\"\n\
             variant = \"{variant}\"\n",
            layout = keyboard.layout,
            variant = keyboard.variant,
        );
        fs::write(&krystal_config_path, krystal_toml)?;

        let plastik_toml = ThemeManifest::plastik_2026()
            .to_toml_string()
            .map_err(|err| UtilError::Theme(err.to_string()))?;
        fs::write(&theme_config_path, plastik_toml)?;

        let plugins_toml = "# Essential krystal plugins\n\
             enabled = [\n\
             \x20 \"kicker\",\n\
             \x20 \"taskbar\",\n\
             \x20 \"systray\",\n\
             \x20 \"clock\",\n\
             \x20 \"ai-assistant\",\n\
             ]\n";
        fs::write(&plugins_config_path, plugins_toml)?;

        let base_config_dir = self
            .paths
            .config_dir
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(&self.paths.config_dir);
        let krystal_config_dir = base_config_dir.join("krystal");
        fs::create_dir_all(&krystal_config_dir)?;
        let bindings_config_path = krystal_config_dir.join("bindings.toml");
        if !bindings_config_path.exists() {
            fs::write(&bindings_config_path, DEFAULT_BINDINGS_TOML)?;
        }

        Ok(InitReport {
            gpus,
            max_resolution,
            scale_factor,
            keyboard,
            xwayland_available,
            krystal_config_path,
            theme_config_path,
            plugins_config_path,
            bindings_config_path,
        })
    }
}

fn detect_gpus(sys_drm_dir: &Path) -> Vec<GpuInfo> {
    let Ok(entries) = fs::read_dir(sys_drm_dir) else {
        return Vec::new();
    };

    let mut cards: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.starts_with("card") && !name.contains('-'))
        })
        .collect();
    cards.sort();

    let mut gpus = Vec::new();
    for card_path in cards {
        let card_name = card_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("card0")
            .to_string();

        let vendor_path = card_path.join("device/vendor");
        let vendor = fs::read_to_string(&vendor_path)
            .map(|raw| parse_pci_vendor(raw.trim()))
            .unwrap_or_else(|_| GpuVendor::Unknown("unknown".to_string()));

        let uevent_path = card_path.join("device/uevent");
        let driver = fs::read_to_string(&uevent_path).ok().and_then(|content| {
            content
                .lines()
                .find_map(|line| line.strip_prefix("DRIVER="))
                .map(str::to_string)
        });

        gpus.push(GpuInfo {
            card: card_name,
            vendor,
            driver,
        });
    }
    gpus
}

fn parse_pci_vendor(hex_id: &str) -> GpuVendor {
    match hex_id.to_ascii_lowercase().as_str() {
        "0x10de" => GpuVendor::Nvidia,
        "0x1002" => GpuVendor::Amd,
        "0x8086" => GpuVendor::Intel,
        "0x1af4" => GpuVendor::Virtio,
        other => GpuVendor::Unknown(other.to_string()),
    }
}

fn detect_max_resolution(sys_drm_dir: &Path) -> Option<(u32, u32)> {
    let entries = fs::read_dir(sys_drm_dir).ok()?;
    let mut best: Option<(u32, u32)> = None;

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("card") || !name.contains('-') {
            continue;
        }
        let status_path = path.join("status");
        if let Ok(status) = fs::read_to_string(&status_path)
            && status.trim() == "disconnected"
        {
            continue;
        }
        let Ok(modes) = fs::read_to_string(path.join("modes")) else {
            continue;
        };
        for line in modes.lines() {
            if let Some((w, h)) = parse_mode_line(line.trim()) {
                let area = w.saturating_mul(h);
                let best_area = best.map(|(bw, bh)| bw.saturating_mul(bh)).unwrap_or(0);
                if area > best_area {
                    best = Some((w, h));
                }
            }
        }
    }
    best
}

fn parse_mode_line(line: &str) -> Option<(u32, u32)> {
    let (w_str, h_str) = line.split_once('x')?;
    let w = w_str.parse::<u32>().ok()?;
    let h_digits: String = h_str.chars().take_while(|c| c.is_ascii_digit()).collect();
    let h = h_digits.parse::<u32>().ok()?;
    Some((w, h))
}

fn recommend_scale_factor(resolution: Option<(u32, u32)>) -> f32 {
    match resolution {
        Some((w, h)) if w >= 3840 || h >= 2160 => 2.0,
        Some((w, h)) if w >= 2560 || h >= 1440 => 1.25,
        _ => 1.0,
    }
}

fn detect_keyboard_layout(etc_dir: &Path, locale_hint: Option<&str>) -> KeyboardLayout {
    if let Ok(vconsole) = fs::read_to_string(etc_dir.join("vconsole.conf")) {
        for line in vconsole.lines() {
            if let Some(keymap) = line.strip_prefix("KEYMAP=") {
                let clean = keymap.trim().trim_matches('"');
                if clean.contains("abnt2") || clean == "br" {
                    return KeyboardLayout {
                        layout: "br".to_string(),
                        variant: "abnt2".to_string(),
                    };
                }
            }
        }
    }

    if let Ok(kbd) = fs::read_to_string(etc_dir.join("default/keyboard")) {
        let mut layout = None;
        let mut variant = None;
        for line in kbd.lines() {
            if let Some(val) = line.strip_prefix("XKBLAYOUT=") {
                layout = Some(val.trim().trim_matches('"').to_string());
            } else if let Some(val) = line.strip_prefix("XKBVARIANT=") {
                variant = Some(val.trim().trim_matches('"').to_string());
            }
        }
        if let Some(l) = layout
            && !l.is_empty()
        {
            return KeyboardLayout {
                layout: l,
                variant: variant.unwrap_or_default(),
            };
        }
    }

    if let Some(hint) = locale_hint {
        let lower = hint.to_ascii_lowercase();
        if lower.contains("pt_br") || lower == "br" {
            return KeyboardLayout {
                layout: "br".to_string(),
                variant: "abnt2".to_string(),
            };
        }
    }

    KeyboardLayout {
        layout: "br".to_string(),
        variant: "abnt2".to_string(),
    }
}

// ---------------------------------------------------------------------------
// Helpers & CLI Dispatch
// ---------------------------------------------------------------------------

fn home_dir() -> Result<PathBuf, UtilError> {
    env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        UtilError::InvalidArgument("HOME environment variable is not set".to_string())
    })
}

fn unix_timestamp_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Dispatch CLI arguments for `webapp`, `shot`, `record`, and `init`.
pub fn run_cli_args<I, S>(args: I) -> Result<(), UtilError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let collected: Vec<String> = args.into_iter().map(|s| s.as_ref().to_string()).collect();
    let runner = SystemCommandRunner;

    match collected.first().map(String::as_str) {
        Some("webapp") => match (
            collected.get(1).map(String::as_str),
            collected.get(2).map(String::as_str),
            collected.get(3).map(String::as_str),
        ) {
            (Some("create"), Some(name), Some(url)) => {
                let (path, spec) = WebAppBuilder::default_user_dir()?.create(name, url, &runner)?;
                println!(
                    "Created WebApp `{}` ({}) -> {}",
                    spec.name,
                    spec.wm_class,
                    path.display()
                );
                Ok(())
            }
            _ => Err(UtilError::InvalidArgument(
                "usage: krystal webapp create <name> <url>".to_string(),
            )),
        },
        Some("shot") => {
            let mode_str = collected.get(1).map(String::as_str).ok_or_else(|| {
                UtilError::InvalidArgument("usage: krystal shot <area|window|full>".to_string())
            })?;
            let mode = ScreenshotMode::parse(mode_str)?;
            let res = ScreenshotTool::default_user_dir()?.capture(mode, &runner)?;
            println!(
                "Saved screenshot to {} (copied to clipboard)",
                res.path.display()
            );
            Ok(())
        }
        Some("record") => {
            let action_str = collected.get(1).map(String::as_str).ok_or_else(|| {
                UtilError::InvalidArgument("usage: krystal record <start|stop|gif>".to_string())
            })?;
            let action = RecordAction::parse(action_str)?;
            match ScreenRecorder::default_user_dirs()?.execute(action, &runner)? {
                RecordResult::Started { pid, output_path } => {
                    println!("Recording started (pid {pid}) -> {}", output_path.display());
                }
                RecordResult::Stopped { pid } => {
                    println!("Recording stopped (pid {pid})");
                }
            }
            Ok(())
        }
        Some("init") => {
            let report = FirstRunSetup::system_default()?.run(&runner)?;
            println!(
                "Initialized krystal (theme=plastik, scale={:.2}, keyboard={}/{}, xwayland={}) -> {}",
                report.scale_factor,
                report.keyboard.layout,
                report.keyboard.variant,
                report.xwayland_available,
                report.krystal_config_path.display()
            );
            Ok(())
        }
        _ => Err(UtilError::InvalidArgument(
            "usage: krystal <webapp|shot|record|init> ...".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashSet;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct RecordedCall {
        kind: &'static str,
        program: String,
        args: Vec<String>,
        stdin: Option<Vec<u8>>,
    }

    struct MockCommandRunner {
        calls: RefCell<Vec<RecordedCall>>,
        available: HashSet<String>,
        stdout_by_program: std::collections::HashMap<String, Vec<u8>>,
        spawn_pid: u32,
    }

    impl MockCommandRunner {
        fn new() -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                available: HashSet::new(),
                stdout_by_program: std::collections::HashMap::new(),
                spawn_pid: 4242,
            }
        }

        fn with_available(mut self, program: &str) -> Self {
            self.available.insert(program.to_string());
            self
        }

        fn with_stdout(mut self, program: &str, stdout: &[u8]) -> Self {
            self.stdout_by_program
                .insert(program.to_string(), stdout.to_vec());
            self
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls.borrow().clone()
        }
    }

    impl CommandRunner for MockCommandRunner {
        fn run(
            &self,
            program: &str,
            args: &[&str],
            stdin: Option<&[u8]>,
        ) -> Result<CommandOutput, UtilError> {
            self.calls.borrow_mut().push(RecordedCall {
                kind: "run",
                program: program.to_string(),
                args: args.iter().map(|s| (*s).to_string()).collect(),
                stdin: stdin.map(|b| b.to_vec()),
            });
            let stdout = self
                .stdout_by_program
                .get(program)
                .cloned()
                .unwrap_or_default();
            Ok(CommandOutput {
                status_code: 0,
                stdout,
                stderr: Vec::new(),
            })
        }

        fn spawn(&self, program: &str, args: &[&str]) -> Result<u32, UtilError> {
            self.calls.borrow_mut().push(RecordedCall {
                kind: "spawn",
                program: program.to_string(),
                args: args.iter().map(|s| (*s).to_string()).collect(),
                stdin: None,
            });
            Ok(self.spawn_pid)
        }

        fn command_exists(&self, program: &str) -> bool {
            self.available.contains(program)
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system time")
                .as_nanos();
            let path = env::temp_dir().join(format!(
                "krystal-cli-test-{label}-{}-{unique}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn webapp_create_generates_desktop_entry_for_chromium() {
        let tmp = TempDir::new("webapp-chromium");
        let runner = MockCommandRunner::new().with_available("chromium");
        let builder = WebAppBuilder::new(&tmp.path);

        let (desktop_path, spec) = builder
            .create("YouTube Music", "music.youtube.com", &runner)
            .expect("create webapp");

        assert_eq!(
            desktop_path,
            tmp.path.join("krystal-webapp-youtube-music.desktop")
        );
        assert_eq!(spec.url, "https://music.youtube.com");
        assert_eq!(spec.wm_class, "krystal-webapp-youtube-music");
        assert_eq!(spec.browser, BrowserKind::Chromium);

        let content = fs::read_to_string(&desktop_path).expect("read .desktop");
        assert!(content.contains("[Desktop Entry]"));
        assert!(content.contains("Name=YouTube Music"));
        assert!(content.contains(
            "Exec=chromium --app=https://music.youtube.com --class=krystal-webapp-youtube-music"
        ));
        assert!(content.contains("Icon=krystal-webapp-youtube-music"));
        assert!(content.contains("StartupWMClass=krystal-webapp-youtube-music"));
    }

    #[test]
    fn webapp_create_detects_firefox_and_validates_inputs() {
        let tmp = TempDir::new("webapp-firefox");
        let runner = MockCommandRunner::new().with_available("firefox");
        let builder = WebAppBuilder::new(&tmp.path);

        let (desktop_path, spec) = builder
            .create("GitHub", "https://github.com", &runner)
            .expect("create firefox webapp");

        assert_eq!(spec.browser, BrowserKind::Firefox);
        let content = fs::read_to_string(&desktop_path).expect("read .desktop");
        assert!(
            content.contains(
                "Exec=firefox --new-window https://github.com --name krystal-webapp-github"
            )
        );

        let err = builder
            .create("Bad", "ftp://example.com", &runner)
            .expect_err("reject ftp scheme");
        assert!(matches!(err, UtilError::InvalidArgument(_)));
    }

    #[test]
    fn shot_area_invokes_slurp_grim_and_wl_copy_with_exact_argv() {
        let tmp = TempDir::new("shot-area");
        let runner = MockCommandRunner::new().with_stdout("slurp", b"100,200 320x240\n");
        let tool = ScreenshotTool::new(&tmp.path);

        let result = tool
            .capture_with_filename(ScreenshotMode::Area, "area.png", &runner)
            .expect("capture area");

        let expected_path = tmp.path.join("area.png");
        let expected_str = expected_path.to_string_lossy().to_string();
        assert_eq!(result.path, expected_path);
        assert!(result.copied_to_clipboard);

        assert_eq!(
            runner.calls(),
            vec![
                RecordedCall {
                    kind: "run",
                    program: "slurp".to_string(),
                    args: vec![],
                    stdin: None,
                },
                RecordedCall {
                    kind: "run",
                    program: "grim".to_string(),
                    args: vec![
                        "-g".to_string(),
                        "100,200 320x240".to_string(),
                        expected_str
                    ],
                    stdin: None,
                },
                RecordedCall {
                    kind: "run",
                    program: "wl-copy".to_string(),
                    args: vec!["--type".to_string(), "image/png".to_string()],
                    stdin: Some(vec![]),
                },
            ]
        );
    }

    #[test]
    fn shot_window_and_full_invoke_expected_commands() {
        let tmp = TempDir::new("shot-full");
        let runner = MockCommandRunner::new().with_stdout("slurp", b"10,20 800x600\n");
        let tool = ScreenshotTool::new(&tmp.path);

        tool.capture_with_filename(ScreenshotMode::Window, "win.png", &runner)
            .expect("capture window");
        tool.capture_with_filename(ScreenshotMode::Full, "full.png", &runner)
            .expect("capture full");

        let calls = runner.calls();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[0].program, "slurp");
        assert_eq!(calls[1].program, "grim");
        assert_eq!(calls[1].args[0], "-g");
        assert_eq!(calls[2].program, "wl-copy");
        assert_eq!(calls[3].program, "grim");
        assert_eq!(
            calls[3].args,
            vec![tmp.path.join("full.png").to_string_lossy().to_string()]
        );
        assert_eq!(calls[4].program, "wl-copy");
    }

    #[test]
    fn record_start_stop_and_gif_invoke_wf_recorder_and_kill() {
        let tmp = TempDir::new("record");
        let out_dir = tmp.path.join("videos");
        let run_dir = tmp.path.join("runtime");
        let runner = MockCommandRunner::new();
        let recorder = ScreenRecorder::new(&out_dir, &run_dir);

        let started = recorder
            .start_with_filename("clip.mp4", &runner)
            .expect("start recording");
        let expected_mp4 = out_dir.join("clip.mp4");
        assert_eq!(
            started,
            RecordResult::Started {
                pid: 4242,
                output_path: expected_mp4.clone(),
            }
        );
        assert!(run_dir.join("wf-recorder.pid").exists());

        let stopped = recorder.stop(&runner).expect("stop recording");
        assert_eq!(stopped, RecordResult::Stopped { pid: 4242 });
        assert!(!run_dir.join("wf-recorder.pid").exists());

        let gif_started = recorder
            .gif_with_filename("clip.gif", &runner)
            .expect("start gif recording");
        let expected_gif = out_dir.join("clip.gif");
        assert_eq!(
            gif_started,
            RecordResult::Started {
                pid: 4242,
                output_path: expected_gif.clone(),
            }
        );

        assert_eq!(
            runner.calls(),
            vec![
                RecordedCall {
                    kind: "spawn",
                    program: "wf-recorder".to_string(),
                    args: vec!["-f".to_string(), expected_mp4.to_string_lossy().to_string(),],
                    stdin: None,
                },
                RecordedCall {
                    kind: "run",
                    program: "kill".to_string(),
                    args: vec!["-INT".to_string(), "4242".to_string()],
                    stdin: None,
                },
                RecordedCall {
                    kind: "spawn",
                    program: "wf-recorder".to_string(),
                    args: vec![
                        "-c".to_string(),
                        "gif".to_string(),
                        "-f".to_string(),
                        expected_gif.to_string_lossy().to_string(),
                    ],
                    stdin: None,
                },
            ]
        );
    }

    #[test]
    fn init_detects_gpu_4k_dpi_abnt2_xwayland_and_writes_configs() {
        let tmp = TempDir::new("init");
        let sys_drm = tmp.path.join("sys/class/drm");
        let etc_dir = tmp.path.join("etc");
        let config_dir = tmp.path.join("config/krystal");

        fs::create_dir_all(sys_drm.join("card0/device")).expect("create card0");
        fs::write(sys_drm.join("card0/device/vendor"), "0x1002\n").expect("write vendor");
        fs::write(sys_drm.join("card0/device/uevent"), "DRIVER=amdgpu\n").expect("write uevent");

        fs::create_dir_all(sys_drm.join("card0-DP-1")).expect("create DP-1");
        fs::write(sys_drm.join("card0-DP-1/status"), "connected\n").expect("write status");
        fs::write(sys_drm.join("card0-DP-1/modes"), "3840x2160\n1920x1080\n").expect("write modes");

        fs::create_dir_all(&etc_dir).expect("create etc");
        fs::write(etc_dir.join("vconsole.conf"), "KEYMAP=br-abnt2\n").expect("write vconsole");

        let runner = MockCommandRunner::new().with_available("Xwayland");
        let setup = FirstRunSetup::new(SetupPaths {
            sys_drm_dir: sys_drm,
            etc_dir,
            config_dir: config_dir.clone(),
            locale_hint: Some("pt_BR.UTF-8".to_string()),
        });

        let report = setup.run(&runner).expect("run init");

        assert_eq!(report.gpus.len(), 1);
        assert_eq!(report.gpus[0].vendor, GpuVendor::Amd);
        assert_eq!(report.gpus[0].driver.as_deref(), Some("amdgpu"));
        assert_eq!(report.max_resolution, Some((3840, 2160)));
        assert!((report.scale_factor - 2.0).abs() < f32::EPSILON);
        assert_eq!(
            report.keyboard,
            KeyboardLayout {
                layout: "br".to_string(),
                variant: "abnt2".to_string(),
            }
        );
        assert!(report.xwayland_available);

        let krystal_toml =
            fs::read_to_string(&report.krystal_config_path).expect("read krystal.toml");
        assert!(krystal_toml.contains("theme = \"plastik\""));
        assert!(krystal_toml.contains("xwayland = true"));
        assert!(krystal_toml.contains("gpu_vendor = \"amd\""));
        assert!(krystal_toml.contains("scale_factor = 2.00"));
        assert!(krystal_toml.contains("layout = \"br\""));
        assert!(krystal_toml.contains("variant = \"abnt2\""));

        let theme_toml = fs::read_to_string(&report.theme_config_path).expect("read theme.toml");
        let parsed_theme =
            ThemeManifest::from_toml_str(&theme_toml).expect("parse generated plastik theme");
        assert_eq!(parsed_theme.name, ThemeManifest::plastik_2026().name);

        let plugins_toml =
            fs::read_to_string(&report.plugins_config_path).expect("read plugins.toml");
        assert!(plugins_toml.contains("\"kicker\""));
        assert!(plugins_toml.contains("\"taskbar\""));
        assert!(plugins_toml.contains("\"systray\""));

        let bindings_toml =
            fs::read_to_string(&report.bindings_config_path).expect("read bindings.toml");
        assert!(bindings_toml.contains("Return"));
        assert!(bindings_toml.contains("close_window"));
        assert!(bindings_toml.contains("XF86AudioRaiseVolume"));
        assert!(bindings_toml.contains("lock_session"));
        assert!(
            report
                .bindings_config_path
                .ends_with("krystal/bindings.toml")
        );

        // Re-running init must preserve existing user-customized bindings.toml
        fs::write(&report.bindings_config_path, "# custom user bindings\n")
            .expect("write custom bindings");
        let report2 = setup.run(&runner).expect("re-run init");
        let preserved =
            fs::read_to_string(&report2.bindings_config_path).expect("read preserved bindings");
        assert_eq!(preserved, "# custom user bindings\n");
    }

    #[test]
    fn default_bindings_toml_parses_with_compositor_keybind_registry() {
        let registry =
            compositor::keybinds::KeybindRegistry::from_toml_str(DEFAULT_BINDINGS_TOML, None)
                .expect("DEFAULT_BINDINGS_TOML must be accepted by KeybindRegistry::from_toml_str");
        assert!(!registry.is_empty());
    }
}
