//! Process sandboxing policy for out-of-process `kde35-rs` plugins.
//!
//! Enforces capability declarations from `[permissions]` in `plugin.toml`:
//! - Environment scrubbing (`env_clear()` + `PATH`/`LANG`/`LC_ALL` allowlist).
//! - `bwrap` (bubblewrap) argv construction (`--unshare-net`, `--die-with-parent`,
//!   and `--bind` / `--ro-bind` scoped to declared filesystem paths).
//! - Negative path-access validation rejecting undeclared or traversing paths.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use crate::error::PluginError;
use crate::manifest::{FilesystemPermission, PluginPermissions};

/// Fallback `PATH` when the host environment does not define one.
pub const SAFE_DEFAULT_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Fallback locale for `LANG` and `LC_ALL` when unset in the host environment.
pub const SAFE_DEFAULT_LOCALE: &str = "C.UTF-8";

/// Allowlisted environment variable names preserved across `env_clear()`.
pub const SAFE_ENV_ALLOWLIST: &[&str] = &["PATH", "LANG", "LC_ALL"];

/// Runtime sandbox policy derived from [`PluginPermissions`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSandboxPolicy {
    pub network: bool,
    pub ipc: bool,
    pub filesystem: FilesystemPermission,
}

impl PluginSandboxPolicy {
    /// Builds a [`PluginSandboxPolicy`] from a manifest's `[permissions]` section.
    pub fn from_permissions(permissions: &PluginPermissions) -> Self {
        Self {
            network: permissions.network,
            ipc: permissions.ipc,
            filesystem: permissions.filesystem.clone(),
        }
    }

    /// Returns the scrubbed environment map containing only `PATH`, `LANG`, and `LC_ALL`.
    pub fn safe_env(&self) -> BTreeMap<String, String> {
        self.safe_env_from(std::env::vars())
    }

    /// Builds the allowlisted environment map from an arbitrary `(key, value)` iterator.
    pub fn safe_env_from<I, K, V>(&self, vars: I) -> BTreeMap<String, String>
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        let mut scrubbed = BTreeMap::new();
        for (k, v) in vars {
            let key = k.into();
            let allow_session_ipc = self.ipc
                && matches!(
                    key.as_str(),
                    "XDG_RUNTIME_DIR" | "DBUS_SESSION_BUS_ADDRESS" | "WAYLAND_DISPLAY"
                );
            let allow_home =
                !matches!(self.filesystem, FilesystemPermission::Enabled(false)) && key == "HOME";
            if SAFE_ENV_ALLOWLIST.contains(&key.as_str()) || allow_session_ipc || allow_home {
                let val = v.into();
                if !val.is_empty() {
                    scrubbed.insert(key, val);
                }
            }
        }
        scrubbed
            .entry("PATH".to_string())
            .or_insert_with(|| SAFE_DEFAULT_PATH.to_string());
        scrubbed
            .entry("LANG".to_string())
            .or_insert_with(|| SAFE_DEFAULT_LOCALE.to_string());
        scrubbed
            .entry("LC_ALL".to_string())
            .or_insert_with(|| SAFE_DEFAULT_LOCALE.to_string());
        scrubbed
    }

    /// Clears all inherited environment variables on a `std::process::Command` and
    /// applies only the allowlisted `PATH`/`LANG`/`LC_ALL` variables.
    pub fn scrub_std_command(&self, cmd: &mut std::process::Command) {
        cmd.env_clear();
        cmd.envs(self.safe_env());
    }

    /// Clears all inherited environment variables on a `tokio::process::Command` and
    /// applies only the allowlisted `PATH`/`LANG`/`LC_ALL` variables.
    pub fn scrub_tokio_command(&self, cmd: &mut tokio::process::Command) {
        cmd.env_clear();
        cmd.envs(self.safe_env());
    }

    /// Builds the `bwrap` (bubblewrap) argument vector for launching a plugin entrypoint.
    ///
    /// - Always includes `--die-with-parent`.
    /// - Includes `--unshare-net` when `network == false`.
    /// - Includes `--unshare-ipc` when `ipc == false`.
    /// - Read-only binds `plugin_root` (`--ro-bind`) and only `--bind`s declared
    ///   `filesystem` paths.
    pub fn bwrap_args(
        &self,
        plugin_root: &Path,
        entrypoint: &Path,
        plugin_args: &[String],
    ) -> Vec<String> {
        let mut argv = vec!["--die-with-parent".to_string()];

        if !self.network {
            argv.push("--unshare-net".to_string());
        }
        if !self.ipc {
            argv.push("--unshare-ipc".to_string());
        }

        for sys_dir in ["/usr", "/lib", "/bin", "/etc"] {
            argv.push("--ro-bind".to_string());
            argv.push(sys_dir.to_string());
            argv.push(sys_dir.to_string());
        }

        let root_str = plugin_root.to_string_lossy().into_owned();
        argv.push("--ro-bind".to_string());
        argv.push(root_str.clone());
        argv.push(root_str);

        match &self.filesystem {
            FilesystemPermission::Enabled(false) => {}
            FilesystemPermission::Enabled(true) => {
                argv.push("--bind".to_string());
                argv.push("/".to_string());
                argv.push("/".to_string());
            }
            FilesystemPermission::Paths(paths) => {
                for path in paths {
                    argv.push("--bind".to_string());
                    argv.push(path.clone());
                    argv.push(path.clone());
                }
            }
        }

        argv.push("--".to_string());
        argv.push(entrypoint.to_string_lossy().into_owned());
        argv.extend(plugin_args.iter().cloned());
        argv
    }

    /// Validates that `path` is permitted by `self.filesystem`.
    ///
    /// Rejects relative paths, empty paths, and any path outside the declared
    /// `filesystem` allowlist (including `..` traversal attempts).
    pub fn validate_path_access(&self, path: impl AsRef<Path>) -> Result<(), PluginError> {
        let raw = path.as_ref();
        if raw.as_os_str().is_empty() {
            return Err(PluginError::SandboxViolation(
                "empty path is not permitted".to_string(),
            ));
        }
        if !raw.is_absolute() {
            return Err(PluginError::SandboxViolation(format!(
                "relative path '{}' is not permitted by sandbox policy",
                raw.display()
            )));
        }

        match &self.filesystem {
            FilesystemPermission::Enabled(false) => Err(PluginError::SandboxViolation(format!(
                "filesystem access is disabled; denied '{}'",
                raw.display()
            ))),
            FilesystemPermission::Enabled(true) => Ok(()),
            FilesystemPermission::Paths(allowed) => {
                let candidate = resolve_for_check(raw);
                for prefix in allowed {
                    let prefix_path = Path::new(prefix);
                    if !prefix_path.is_absolute() {
                        continue;
                    }
                    let normalized_prefix = resolve_for_check(prefix_path);
                    if candidate.starts_with(&normalized_prefix) {
                        return Ok(());
                    }
                }
                Err(PluginError::SandboxViolation(format!(
                    "path '{}' is outside declared filesystem permissions",
                    raw.display()
                )))
            }
        }
    }
}

/// Resolves symlinks if `path` exists on disk; otherwise normalizes `.` and `..` lexically.
fn resolve_for_check(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    normalize_lexical(path)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(Component::ParentDir.as_os_str());
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_scrubbing_clears_secrets_and_keeps_allowlist() {
        let policy = PluginSandboxPolicy::from_permissions(&PluginPermissions::default());

        let scrubbed = policy.safe_env_from([
            ("AWS_SECRET_ACCESS_KEY", "super-secret"),
            ("LD_PRELOAD", "/tmp/evil.so"),
            ("HOME", "/home/pedryvo"),
            ("PATH", "/usr/bin:/bin"),
            ("LANG", "en_US.UTF-8"),
        ]);

        assert_eq!(scrubbed.len(), 3);
        assert_eq!(
            scrubbed.get("PATH").map(String::as_str),
            Some("/usr/bin:/bin")
        );
        assert_eq!(
            scrubbed.get("LANG").map(String::as_str),
            Some("en_US.UTF-8")
        );
        assert_eq!(
            scrubbed.get("LC_ALL").map(String::as_str),
            Some(SAFE_DEFAULT_LOCALE)
        );
        assert!(!scrubbed.contains_key("AWS_SECRET_ACCESS_KEY"));
        assert!(!scrubbed.contains_key("LD_PRELOAD"));
        assert!(!scrubbed.contains_key("HOME"));

        let mut cmd = std::process::Command::new("true");
        cmd.env("SENSITIVE_TOKEN", "should-be-cleared");
        policy.scrub_std_command(&mut cmd);

        let env_keys: Vec<String> = cmd
            .get_envs()
            .filter_map(|(k, v)| v.map(|_| k.to_string_lossy().into_owned()))
            .collect();
        assert!(!env_keys.contains(&"SENSITIVE_TOKEN".to_string()));
        assert!(env_keys.contains(&"PATH".to_string()));
        assert!(env_keys.contains(&"LANG".to_string()));
        assert!(env_keys.contains(&"LC_ALL".to_string()));
    }

    #[test]
    fn bwrap_args_unshares_net_when_network_false_and_binds_only_declared_paths() {
        let policy_no_net = PluginSandboxPolicy::from_permissions(&PluginPermissions {
            network: false,
            filesystem: FilesystemPermission::Paths(vec!["/tmp/plugin-cache".to_string()]),
            ipc: false,
        });

        let argv = policy_no_net.bwrap_args(
            Path::new("/opt/plugins/weather"),
            Path::new("/opt/plugins/weather/bin/run"),
            &["--stdio".to_string()],
        );

        assert!(argv.contains(&"--die-with-parent".to_string()));
        assert!(argv.contains(&"--unshare-net".to_string()));
        assert!(argv.contains(&"--unshare-ipc".to_string()));
        assert!(
            argv.windows(3)
                .any(|w| { w == ["--ro-bind", "/opt/plugins/weather", "/opt/plugins/weather",] })
        );
        assert!(
            argv.windows(3)
                .any(|w| w == ["--bind", "/tmp/plugin-cache", "/tmp/plugin-cache"])
        );
        assert!(!argv.iter().any(|arg| arg == "/etc/shadow"));

        let policy_with_net = PluginSandboxPolicy::from_permissions(&PluginPermissions {
            network: true,
            filesystem: FilesystemPermission::Enabled(false),
            ipc: true,
        });
        let net_argv = policy_with_net.bwrap_args(
            Path::new("/opt/plugins/weather"),
            Path::new("/opt/plugins/weather/bin/run"),
            &[],
        );
        assert!(!net_argv.contains(&"--unshare-net".to_string()));
        assert!(!net_argv.contains(&"--unshare-ipc".to_string()));
        assert!(!net_argv.contains(&"--bind".to_string()));
    }

    #[test]
    fn validate_path_access_rejects_undeclared_and_traversal_paths() {
        let disabled_policy = PluginSandboxPolicy::from_permissions(&PluginPermissions {
            network: false,
            filesystem: FilesystemPermission::Enabled(false),
            ipc: false,
        });
        assert!(matches!(
            disabled_policy.validate_path_access("/tmp/anything"),
            Err(PluginError::SandboxViolation(_))
        ));

        let scoped_policy = PluginSandboxPolicy::from_permissions(&PluginPermissions {
            network: false,
            filesystem: FilesystemPermission::Paths(vec!["/tmp/weather-cache".to_string()]),
            ipc: false,
        });

        assert!(
            scoped_policy
                .validate_path_access("/tmp/weather-cache/forecast.json")
                .is_ok()
        );
        assert!(matches!(
            scoped_policy.validate_path_access("/etc/passwd"),
            Err(PluginError::SandboxViolation(_))
        ));
        assert!(matches!(
            scoped_policy.validate_path_access("/tmp/weather-cache_evil/secret"),
            Err(PluginError::SandboxViolation(_))
        ));
        assert!(matches!(
            scoped_policy.validate_path_access("/tmp/weather-cache/../../etc/passwd"),
            Err(PluginError::SandboxViolation(_))
        ));
        assert!(matches!(
            scoped_policy.validate_path_access("relative/path"),
            Err(PluginError::SandboxViolation(_))
        ));
    }
}
