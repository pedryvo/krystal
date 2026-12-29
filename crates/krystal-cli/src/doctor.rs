//! System health diagnostics (`krystal doctor [--json]`).
//!
//! Checks GPU/DRM nodes (`/sys/class/drm`), Wayland & IPC sockets (`0o600`
//! permissions), PipeWire audio (`wpctl` / `pw-dump`), Superwhisper dictation
//! (`superwhisper status`), `xdg-desktop-portal`, installed open-source fonts
//! (`fc-list`), and `drm-kms` build dependencies (`libseat`, `libinput`,
//! `clang`, `mold`).

use std::{
    env, fs,
    os::unix::{fs::FileTypeExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Command as ProcessCommand,
};

use serde::{Deserialize, Serialize};

use crate::commands::CliContext;

/// Health check outcome level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
}

impl CheckStatus {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }

    #[must_use]
    pub fn badge(self) -> &'static str {
        match self {
            Self::Ok => "[OK]  ",
            Self::Warn => "[WARN]",
            Self::Fail => "[FAIL]",
        }
    }
}

/// Individual diagnostic check result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub category: String,
    pub name: String,
    pub status: CheckStatus,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Structured report produced by `krystal doctor`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    pub overall_status: CheckStatus,
    pub ok_count: usize,
    pub warn_count: usize,
    pub fail_count: usize,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    /// Aggregates `checks` into a [`DoctorReport`], computing counts and `overall_status`.
    #[must_use]
    pub fn from_checks(checks: Vec<DoctorCheck>) -> Self {
        let mut ok_count = 0;
        let mut warn_count = 0;
        let mut fail_count = 0;
        for check in &checks {
            match check.status {
                CheckStatus::Ok => ok_count += 1,
                CheckStatus::Warn => warn_count += 1,
                CheckStatus::Fail => fail_count += 1,
            }
        }
        let overall_status = if fail_count > 0 {
            CheckStatus::Fail
        } else if warn_count > 0 {
            CheckStatus::Warn
        } else {
            CheckStatus::Ok
        };
        Self {
            overall_status,
            ok_count,
            warn_count,
            fail_count,
            checks,
        }
    }

    /// Formats the report for human-readable terminal output.
    #[must_use]
    pub fn format_human(&self) -> String {
        let mut lines = Vec::with_capacity(self.checks.len() * 2 + 2);
        lines.push(format!(
            "Krystal Doctor — overall: {} ({} ok, {} warn, {} fail)",
            self.overall_status.as_str().to_uppercase(),
            self.ok_count,
            self.warn_count,
            self.fail_count
        ));
        for check in &self.checks {
            lines.push(format!(
                "  {} {:<22} {}",
                check.status.badge(),
                check.name,
                check.summary
            ));
            if let Some(detail) = &check.detail {
                lines.push(format!("           detail: {detail}"));
            }
            if let Some(remediation) = &check.remediation {
                lines.push(format!("           fix:    {remediation}"));
            }
        }
        lines.join("\n")
    }
}

/// Output captured from running a system command probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeCmdOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Abstraction over OS/filesystem probes for deterministic testing of [`run_doctor_with_probe`].
pub trait DoctorProbe {
    fn drm_dir(&self) -> PathBuf;
    fn xdg_runtime_dir(&self) -> Option<PathBuf>;
    fn wayland_display(&self) -> Option<String>;
    fn run_cmd(&self, program: &str, args: &[&str]) -> Option<ProbeCmdOutput>;
    fn path_exists(&self, path: &Path) -> bool;
}

/// Live OS probe used by `krystal doctor`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemProbe;

impl DoctorProbe for SystemProbe {
    fn drm_dir(&self) -> PathBuf {
        PathBuf::from("/sys/class/drm")
    }

    fn xdg_runtime_dir(&self) -> Option<PathBuf> {
        env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
    }

    fn wayland_display(&self) -> Option<String> {
        env::var("WAYLAND_DISPLAY").ok()
    }

    fn run_cmd(&self, program: &str, args: &[&str]) -> Option<ProbeCmdOutput> {
        let output = ProcessCommand::new(program).args(args).output().ok()?;
        Some(ProbeCmdOutput {
            success: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        })
    }

    fn path_exists(&self, path: &Path) -> bool {
        path.exists()
    }
}

/// Runs all diagnostic checks against the live system environment.
#[must_use]
pub fn run_doctor(ctx: &CliContext) -> DoctorReport {
    run_doctor_with_probe(ctx, &SystemProbe)
}

/// Runs all diagnostic checks using a custom [`DoctorProbe`].
#[must_use]
pub fn run_doctor_with_probe(ctx: &CliContext, probe: &dyn DoctorProbe) -> DoctorReport {
    let checks = vec![
        check_gpu_drm(probe),
        check_wayland_ipc_sockets(ctx, probe),
        check_pipewire(probe),
        check_superwhisper(probe),
        check_xdg_desktop_portal(probe),
        check_fonts(probe),
        check_drm_kms_deps(probe),
    ];
    DoctorReport::from_checks(checks)
}

fn check_gpu_drm(probe: &dyn DoctorProbe) -> DoctorCheck {
    let drm_dir = probe.drm_dir();
    if !drm_dir.is_dir() {
        return DoctorCheck {
            id: "gpu_drm".to_string(),
            category: "graphics".to_string(),
            name: "GPU / DRM".to_string(),
            status: CheckStatus::Fail,
            summary: format!("{} is missing or inaccessible", drm_dir.display()),
            detail: None,
            remediation: Some(
                "Ensure kernel DRM/KMS drivers are loaded and /sys/class/drm is mounted."
                    .to_string(),
            ),
        };
    }

    let entries = match fs::read_dir(&drm_dir) {
        Ok(rd) => rd,
        Err(err) => {
            return DoctorCheck {
                id: "gpu_drm".to_string(),
                category: "graphics".to_string(),
                name: "GPU / DRM".to_string(),
                status: CheckStatus::Fail,
                summary: format!("failed to read {}: {err}", drm_dir.display()),
                detail: None,
                remediation: None,
            };
        }
    };

    let mut cards = Vec::new();
    let mut render_nodes = Vec::new();
    let mut connected = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("card") && !name.contains('-') {
            cards.push(name);
        } else if name.starts_with("renderD") {
            render_nodes.push(name);
        } else if name.starts_with("card") && name.contains('-') {
            let status_path = entry.path().join("status");
            if let Ok(status) = fs::read_to_string(status_path)
                && status.trim() == "connected"
            {
                connected.push(name);
            }
        }
    }

    cards.sort();
    render_nodes.sort();
    connected.sort();

    if cards.is_empty() && render_nodes.is_empty() {
        return DoctorCheck {
            id: "gpu_drm".to_string(),
            category: "graphics".to_string(),
            name: "GPU / DRM".to_string(),
            status: CheckStatus::Warn,
            summary: "no DRM card* or renderD* nodes found".to_string(),
            detail: Some(format!("scanned {}", drm_dir.display())),
            remediation: Some(
                "Use `--backend winit` for nested testing or load GPU KMS driver.".to_string(),
            ),
        };
    }

    let detail = format!(
        "cards=[{}] render=[{}] connected=[{}]",
        cards.join(", "),
        render_nodes.join(", "),
        connected.join(", ")
    );
    DoctorCheck {
        id: "gpu_drm".to_string(),
        category: "graphics".to_string(),
        name: "GPU / DRM".to_string(),
        status: CheckStatus::Ok,
        summary: format!(
            "{} DRM card(s), {} render node(s), {} connected output(s)",
            cards.len(),
            render_nodes.len(),
            connected.len()
        ),
        detail: Some(detail),
        remediation: None,
    }
}

fn check_wayland_ipc_sockets(ctx: &CliContext, probe: &dyn DoctorProbe) -> DoctorCheck {
    let mut checked_sockets = Vec::new();
    let mut bad_perms = Vec::new();

    if ctx.runtime_dir.is_dir()
        && let Ok(entries) = fs::read_dir(&ctx.runtime_dir)
    {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("sock")
                && let Ok(meta) = fs::metadata(&path)
                && meta.file_type().is_socket()
            {
                let mode = meta.permissions().mode() & 0o777;
                checked_sockets.push(format!("{} ({mode:04o})", path.display()));
                if (mode & 0o077) != 0 {
                    bad_perms.push((path, mode));
                }
            }
        }
    }

    let wayland_note = match (probe.xdg_runtime_dir(), probe.wayland_display()) {
        (Some(xdg), Some(disp)) => {
            let sock = xdg.join(&disp);
            if sock.exists() {
                format!("WAYLAND_DISPLAY={disp} present")
            } else {
                format!(
                    "WAYLAND_DISPLAY={disp} (socket missing at {})",
                    sock.display()
                )
            }
        }
        (Some(xdg), None) => format!("XDG_RUNTIME_DIR={} (WAYLAND_DISPLAY unset)", xdg.display()),
        (None, _) => "XDG_RUNTIME_DIR unset".to_string(),
    };

    if !bad_perms.is_empty() {
        let bad_list: Vec<String> = bad_perms
            .iter()
            .map(|(p, m)| format!("{} ({m:04o})", p.display()))
            .collect();
        let fix_cmds: Vec<String> = bad_perms
            .iter()
            .map(|(p, _)| format!("chmod 600 {}", p.display()))
            .collect();
        return DoctorCheck {
            id: "wayland_ipc_sockets".to_string(),
            category: "ipc".to_string(),
            name: "Wayland / IPC Sockets".to_string(),
            status: CheckStatus::Fail,
            summary: format!(
                "{} IPC socket(s) have permissions wider than 0600",
                bad_perms.len()
            ),
            detail: Some(format!("{} | {wayland_note}", bad_list.join(", "))),
            remediation: Some(fix_cmds.join(" && ")),
        };
    }

    if checked_sockets.is_empty() {
        return DoctorCheck {
            id: "wayland_ipc_sockets".to_string(),
            category: "ipc".to_string(),
            name: "Wayland / IPC Sockets".to_string(),
            status: CheckStatus::Warn,
            summary: format!(
                "no active krystal IPC sockets in {}",
                ctx.runtime_dir.display()
            ),
            detail: Some(wayland_note),
            remediation: Some(
                "Start `krystal-session` to bind compositor.sock and events.sock.".to_string(),
            ),
        };
    }

    DoctorCheck {
        id: "wayland_ipc_sockets".to_string(),
        category: "ipc".to_string(),
        name: "Wayland / IPC Sockets".to_string(),
        status: CheckStatus::Ok,
        summary: format!(
            "{} IPC socket(s) verified with 0600 permissions",
            checked_sockets.len()
        ),
        detail: Some(format!("{} | {wayland_note}", checked_sockets.join(", "))),
        remediation: None,
    }
}

fn check_pipewire(probe: &dyn DoctorProbe) -> DoctorCheck {
    if let Some(out) = probe.run_cmd("wpctl", &["status"])
        && out.success
    {
        return DoctorCheck {
            id: "pipewire".to_string(),
            category: "audio".to_string(),
            name: "PipeWire Audio".to_string(),
            status: CheckStatus::Ok,
            summary: "PipeWire session active (`wpctl status` ok)".to_string(),
            detail: None,
            remediation: None,
        };
    }

    if let Some(out) = probe.run_cmd("pw-dump", &[])
        && out.success
    {
        return DoctorCheck {
            id: "pipewire".to_string(),
            category: "audio".to_string(),
            name: "PipeWire Audio".to_string(),
            status: CheckStatus::Ok,
            summary: "PipeWire daemon reachable (`pw-dump` ok)".to_string(),
            detail: None,
            remediation: None,
        };
    }

    DoctorCheck {
        id: "pipewire".to_string(),
        category: "audio".to_string(),
        name: "PipeWire Audio".to_string(),
        status: CheckStatus::Warn,
        summary: "PipeWire (`wpctl` / `pw-dump`) unavailable or not running".to_string(),
        detail: None,
        remediation: Some(
            "Install `pipewire` + `wireplumber` and enable `systemctl --user enable --now pipewire pipewire-pulse wireplumber`."
                .to_string(),
        ),
    }
}

fn check_superwhisper(probe: &dyn DoctorProbe) -> DoctorCheck {
    match probe.run_cmd("superwhisper", &["status"]) {
        Some(out) if out.success => DoctorCheck {
            id: "superwhisper".to_string(),
            category: "ai_voice".to_string(),
            name: "Superwhisper Voice".to_string(),
            status: CheckStatus::Ok,
            summary: "superwhisper CLI responded cleanly".to_string(),
            detail: (!out.stdout.is_empty()).then_some(out.stdout),
            remediation: None,
        },
        Some(out) => DoctorCheck {
            id: "superwhisper".to_string(),
            category: "ai_voice".to_string(),
            name: "Superwhisper Voice".to_string(),
            status: CheckStatus::Warn,
            summary: "superwhisper installed but daemon not ready".to_string(),
            detail: (!out.stderr.is_empty()).then_some(out.stderr),
            remediation: Some(
                "Run `superwhisper status` or start the Superwhisper service.".to_string(),
            ),
        },
        None => DoctorCheck {
            id: "superwhisper".to_string(),
            category: "ai_voice".to_string(),
            name: "Superwhisper Voice".to_string(),
            status: CheckStatus::Warn,
            summary: "superwhisper binary not found (optional voice dictation)".to_string(),
            detail: None,
            remediation: Some(
                "Install `superwhisper` to enable `Super+D` voice dictation.".to_string(),
            ),
        },
    }
}

fn check_xdg_desktop_portal(probe: &dyn DoctorProbe) -> DoctorCheck {
    let active = probe
        .run_cmd("pgrep", &["-x", "xdg-desktop-portal"])
        .is_some_and(|o| o.success)
        || probe
            .run_cmd("systemctl", &["--user", "is-active", "xdg-desktop-portal"])
            .is_some_and(|o| o.success);

    if active {
        return DoctorCheck {
            id: "xdg_desktop_portal".to_string(),
            category: "portals".to_string(),
            name: "xdg-desktop-portal".to_string(),
            status: CheckStatus::Ok,
            summary: "xdg-desktop-portal is running".to_string(),
            detail: None,
            remediation: None,
        };
    }

    let portal_bins = [
        "/usr/libexec/xdg-desktop-portal",
        "/usr/lib/xdg-desktop-portal",
        "/usr/bin/xdg-desktop-portal",
    ];
    let installed = portal_bins.iter().any(|p| probe.path_exists(Path::new(p)))
        || probe
            .run_cmd("which", &["xdg-desktop-portal"])
            .is_some_and(|o| o.success);

    if installed {
        DoctorCheck {
            id: "xdg_desktop_portal".to_string(),
            category: "portals".to_string(),
            name: "xdg-desktop-portal".to_string(),
            status: CheckStatus::Warn,
            summary: "xdg-desktop-portal is installed but not currently active".to_string(),
            detail: None,
            remediation: Some(
                "Start with `systemctl --user start xdg-desktop-portal`.".to_string(),
            ),
        }
    } else {
        DoctorCheck {
            id: "xdg_desktop_portal".to_string(),
            category: "portals".to_string(),
            name: "xdg-desktop-portal".to_string(),
            status: CheckStatus::Fail,
            summary: "xdg-desktop-portal not found".to_string(),
            detail: None,
            remediation: Some(
                "Install `xdg-desktop-portal` and `xdg-desktop-portal-wlr` / `xdg-desktop-portal-gtk`."
                    .to_string(),
            ),
        }
    }
}

fn check_fonts(probe: &dyn DoctorProbe) -> DoctorCheck {
    const RECOMMENDED_FONTS: &[&str] = &[
        "Noto Sans",
        "Inter",
        "Liberation Sans",
        "DejaVu Sans",
        "JetBrains Mono",
        "Fira Code",
        "Cantarell",
        "Ubuntu",
    ];

    let Some(out) = probe.run_cmd("fc-list", &[":", "family"]) else {
        return DoctorCheck {
            id: "fonts".to_string(),
            category: "typography".to_string(),
            name: "Open-Source Fonts".to_string(),
            status: CheckStatus::Warn,
            summary: "`fc-list` not found (fontconfig unavailable)".to_string(),
            detail: None,
            remediation: Some(
                "Install `fontconfig` and open-source fonts (`noto-fonts`, `ttf-liberation`)."
                    .to_string(),
            ),
        };
    };

    if !out.success || out.stdout.is_empty() {
        return DoctorCheck {
            id: "fonts".to_string(),
            category: "typography".to_string(),
            name: "Open-Source Fonts".to_string(),
            status: CheckStatus::Fail,
            summary: "no system fonts reported by `fc-list`".to_string(),
            detail: None,
            remediation: Some(
                "Install `noto-fonts`, `ttf-dejavu`, or `ttf-liberation`.".to_string(),
            ),
        };
    }

    let lower = out.stdout.to_lowercase();
    let matched: Vec<&str> = RECOMMENDED_FONTS
        .iter()
        .copied()
        .filter(|font| lower.contains(&font.to_lowercase()))
        .collect();

    if matched.is_empty() {
        DoctorCheck {
            id: "fonts".to_string(),
            category: "typography".to_string(),
            name: "Open-Source Fonts".to_string(),
            status: CheckStatus::Warn,
            summary: "fonts found, but none of the recommended Krystal UI families are installed"
                .to_string(),
            detail: Some(format!("recommended: {}", RECOMMENDED_FONTS.join(", "))),
            remediation: Some(
                "Install `noto-fonts` / `inter-font` / `jetbrains-mono-nerd`.".to_string(),
            ),
        }
    } else {
        DoctorCheck {
            id: "fonts".to_string(),
            category: "typography".to_string(),
            name: "Open-Source Fonts".to_string(),
            status: CheckStatus::Ok,
            summary: format!("{} recommended font family(s) installed", matched.len()),
            detail: Some(matched.join(", ")),
            remediation: None,
        }
    }
}

fn check_drm_kms_deps(probe: &dyn DoctorProbe) -> DoctorCheck {
    let has_libseat = probe
        .run_cmd("pkg-config", &["--exists", "libseat"])
        .is_some_and(|o| o.success);
    let has_libinput = probe
        .run_cmd("pkg-config", &["--exists", "libinput"])
        .is_some_and(|o| o.success);
    let has_clang = probe
        .run_cmd("clang", &["--version"])
        .is_some_and(|o| o.success);
    let has_mold = probe
        .run_cmd("mold", &["--version"])
        .is_some_and(|o| o.success);

    let mut missing = Vec::new();
    if !has_libseat {
        missing.push("libseat");
    }
    if !has_libinput {
        missing.push("libinput");
    }
    if !has_clang {
        missing.push("clang");
    }
    if !has_mold {
        missing.push("mold");
    }

    if missing.is_empty() {
        DoctorCheck {
            id: "drm_kms_deps".to_string(),
            category: "build".to_string(),
            name: "DRM/KMS Build Deps".to_string(),
            status: CheckStatus::Ok,
            summary: "libseat, libinput, clang, and mold all available".to_string(),
            detail: None,
            remediation: None,
        }
    } else {
        DoctorCheck {
            id: "drm_kms_deps".to_string(),
            category: "build".to_string(),
            name: "DRM/KMS Build Deps".to_string(),
            status: CheckStatus::Warn,
            summary: format!(
                "missing {} drm-kms build dep(s): {}",
                missing.len(),
                missing.join(", ")
            ),
            detail: None,
            remediation: Some(format!(
                "Install {} (e.g. `./scripts/check-arch-deps.sh --install`).",
                missing.join(", ")
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_root(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "krystal-doctor-test-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_ctx(root: &Path) -> CliContext {
        let runtime_dir = root.join("runtime");
        fs::create_dir_all(&runtime_dir).unwrap();
        CliContext {
            themes_dir: root.join("themes"),
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            plugins_dir: root.join("plugins"),
            snapshots_dir: root.join("snapshots"),
            runtime_dir,
        }
    }

    struct MockProbe {
        drm_dir: PathBuf,
        xdg_runtime_dir: Option<PathBuf>,
        wayland_display: Option<String>,
        cmds: HashMap<String, ProbeCmdOutput>,
        existing_paths: Vec<PathBuf>,
    }

    impl DoctorProbe for MockProbe {
        fn drm_dir(&self) -> PathBuf {
            self.drm_dir.clone()
        }
        fn xdg_runtime_dir(&self) -> Option<PathBuf> {
            self.xdg_runtime_dir.clone()
        }
        fn wayland_display(&self) -> Option<String> {
            self.wayland_display.clone()
        }
        fn run_cmd(&self, program: &str, args: &[&str]) -> Option<ProbeCmdOutput> {
            let key = if args.is_empty() {
                program.to_string()
            } else {
                format!("{program} {}", args.join(" "))
            };
            self.cmds.get(&key).cloned()
        }
        fn path_exists(&self, path: &Path) -> bool {
            self.existing_paths.iter().any(|p| p == path)
        }
    }

    #[test]
    fn doctor_report_all_ok() {
        let root = temp_root("all-ok");
        let ctx = make_ctx(&root);

        // Mock /sys/class/drm with card0, renderD128, and connected HDMI-A-1
        let drm_dir = root.join("drm");
        fs::create_dir_all(drm_dir.join("card0")).unwrap();
        fs::create_dir_all(drm_dir.join("renderD128")).unwrap();
        fs::create_dir_all(drm_dir.join("card0-HDMI-A-1")).unwrap();
        fs::write(drm_dir.join("card0-HDMI-A-1/status"), "connected\n").unwrap();

        // Real Unix socket with 0o600 permissions
        let sock_path = ctx.runtime_dir.join("compositor.sock");
        let _listener = UnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600)).unwrap();

        let mut cmds = HashMap::new();
        for (k, stdout) in [
            ("wpctl status", "Audio"),
            ("superwhisper status", "ready"),
            ("pgrep -x xdg-desktop-portal", "1234"),
            ("fc-list : family", "Noto Sans\nJetBrains Mono"),
            ("pkg-config --exists libseat", ""),
            ("pkg-config --exists libinput", ""),
            ("clang --version", "clang 18"),
            ("mold --version", "mold 2.30"),
        ] {
            cmds.insert(
                k.to_string(),
                ProbeCmdOutput {
                    success: true,
                    stdout: stdout.to_string(),
                    stderr: String::new(),
                },
            );
        }

        let probe = MockProbe {
            drm_dir,
            xdg_runtime_dir: Some(ctx.runtime_dir.clone()),
            wayland_display: Some("wayland-1".to_string()),
            cmds,
            existing_paths: Vec::new(),
        };

        let report = run_doctor_with_probe(&ctx, &probe);
        assert_eq!(report.overall_status, CheckStatus::Ok);
        assert_eq!(report.ok_count, 7);
        assert_eq!(report.warn_count, 0);
        assert_eq!(report.fail_count, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn doctor_report_detects_bad_socket_permissions_and_missing_deps() {
        let root = temp_root("fail-perms");
        let ctx = make_ctx(&root);

        // Bind socket with overly permissive 0o644
        let sock_path = ctx.runtime_dir.join("events.sock");
        let _listener = UnixListener::bind(&sock_path).unwrap();
        fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o644)).unwrap();

        let probe = MockProbe {
            drm_dir: root.join("missing-drm"),
            xdg_runtime_dir: None,
            wayland_display: None,
            cmds: HashMap::new(),
            existing_paths: Vec::new(),
        };

        let report = run_doctor_with_probe(&ctx, &probe);
        assert_eq!(report.overall_status, CheckStatus::Fail);
        assert!(report.fail_count >= 3); // gpu_drm, wayland_ipc_sockets, xdg_desktop_portal
        assert!(report.warn_count >= 3); // pipewire, superwhisper, fonts, drm_kms_deps

        let sock_check = report
            .checks
            .iter()
            .find(|c| c.id == "wayland_ipc_sockets")
            .unwrap();
        assert_eq!(sock_check.status, CheckStatus::Fail);
        assert!(
            sock_check
                .remediation
                .as_deref()
                .unwrap()
                .contains("chmod 600")
        );

        let human = report.format_human();
        assert!(human.contains("Krystal Doctor"));
        assert!(human.contains("[FAIL]"));

        let _ = fs::remove_dir_all(&root);
    }
}
