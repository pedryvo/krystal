//! Real-time desktop event broadcast over `$XDG_RUNTIME_DIR/krystal/events.sock` (NDJSON).
//!
//! Subscribers connect to `events.sock` and receive one JSON object per line
//! whenever windows open, close, or focus, workspaces switch, themes reload,
//! or monitors hotplug.

use std::{
    fs,
    io::{ErrorKind, Write},
    os::unix::{
        fs::PermissionsExt,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use krystal_protocol::security::{current_uid, verify_peer_uid};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

/// Real-time compositor event emitted as NDJSON on `events.sock`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DesktopEvent {
    WindowOpened {
        window_id: u64,
        app_id: String,
        title: String,
        workspace: u32,
    },
    WindowClosed {
        window_id: u64,
        app_id: String,
        title: String,
        workspace: u32,
    },
    WindowFocused {
        window_id: u64,
        app_id: String,
        title: String,
        workspace: u32,
    },
    DesktopSwitched {
        previous: u32,
        current: u32,
        animation: String,
    },
    ThemeReloaded {
        theme_id: String,
        theme_name: String,
        revision: u64,
    },
    MonitorHotplug {
        name: String,
        action: String,
        width: i32,
        height: i32,
        scale_factor: f64,
    },
}

/// Non-blocking Unix domain socket server that broadcasts [`DesktopEvent`]s as NDJSON.
pub struct EventStreamServer {
    socket_path: PathBuf,
    listener: UnixListener,
    subscribers: Vec<UnixStream>,
}

impl EventStreamServer {
    /// Resolves the default events socket path (`$XDG_RUNTIME_DIR/krystal/events.sock`).
    #[must_use]
    pub fn default_socket_path() -> PathBuf {
        if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
            PathBuf::from(runtime_dir)
                .join("krystal")
                .join("events.sock")
        } else {
            PathBuf::from("/tmp/krystal-events.sock")
        }
    }

    /// Derives the sibling `events.sock` path for a given compositor IPC socket path.
    #[must_use]
    pub fn socket_path_for_ipc(ipc_socket_path: &Path) -> PathBuf {
        ipc_socket_path
            .parent()
            .unwrap_or_else(|| Path::new("/tmp"))
            .join("events.sock")
    }

    /// Binds a non-blocking Unix socket listener at `socket_path` with `0o600` permissions.
    pub fn bind(socket_path: PathBuf) -> Result<Self> {
        if let Some(parent) = socket_path.parent() {
            fs::create_dir_all(parent).with_context(|| {
                format!("create event stream socket directory {}", parent.display())
            })?;
        }
        if socket_path.exists() {
            fs::remove_file(&socket_path).with_context(|| {
                format!("remove stale event stream socket {}", socket_path.display())
            })?;
        }

        let listener = UnixListener::bind(&socket_path)
            .with_context(|| format!("bind event stream socket {}", socket_path.display()))?;
        fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600)).with_context(
            || {
                format!(
                    "set 0600 permissions on event stream socket {}",
                    socket_path.display()
                )
            },
        )?;
        listener
            .set_nonblocking(true)
            .context("set event stream listener non-blocking")?;

        info!(path = %socket_path.display(), "compositor event stream socket listening");
        Ok(Self {
            socket_path,
            listener,
            subscribers: Vec::new(),
        })
    }

    /// Returns the bound `events.sock` path.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Returns the number of currently connected subscribers.
    #[must_use]
    pub fn subscriber_count(&self) -> usize {
        self.subscribers.len()
    }

    /// Accepts all pending subscriber connections without blocking.
    pub fn accept_pending(&mut self) {
        let expected_uid = current_uid();
        loop {
            match self.listener.accept() {
                Ok((stream, _addr)) => {
                    let _ = self.accept_stream_for_uid(stream, expected_uid);
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                Err(err) => {
                    warn!(?err, "event stream accept error");
                    break;
                }
            }
        }
    }

    fn accept_stream_for_uid(&mut self, stream: UnixStream, expected_uid: u32) -> bool {
        if let Err(err) = verify_peer_uid(&stream, expected_uid) {
            warn!(%err, expected_uid, "rejecting unauthorized event stream subscriber");
            return false;
        }
        if let Err(err) = stream.set_nonblocking(true) {
            warn!(?err, "failed to set event subscriber non-blocking");
            return false;
        }
        debug!(
            subscribers = self.subscribers.len() + 1,
            "new event stream subscriber connected"
        );
        self.subscribers.push(stream);
        true
    }

    /// Broadcasts a single [`DesktopEvent`] as one NDJSON line to all connected subscribers.
    pub fn broadcast(&mut self, event: &DesktopEvent) {
        self.accept_pending();
        if self.subscribers.is_empty() {
            return;
        }

        let mut line = match serde_json::to_string(event) {
            Ok(json) => json,
            Err(err) => {
                warn!(?err, "failed to serialize DesktopEvent");
                return;
            }
        };
        line.push('\n');
        let bytes = line.as_bytes();

        self.subscribers
            .retain_mut(|stream| match stream.write_all(bytes) {
                Ok(()) => {
                    let _ = stream.flush();
                    true
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => true,
                Err(err) => {
                    debug!(?err, "dropping disconnected event stream subscriber");
                    false
                }
            });
    }

    /// Accepts pending subscribers once and broadcasts all `events` in order.
    pub fn broadcast_all(&mut self, events: &[DesktopEvent]) {
        self.accept_pending();
        if events.is_empty() || self.subscribers.is_empty() {
            return;
        }

        let mut payload = String::new();
        for event in events {
            match serde_json::to_string(event) {
                Ok(line) => {
                    payload.push_str(&line);
                    payload.push('\n');
                }
                Err(err) => {
                    warn!(?err, "failed to serialize DesktopEvent");
                }
            }
        }
        if payload.is_empty() {
            return;
        }

        let bytes = payload.as_bytes();
        self.subscribers
            .retain_mut(|stream| match stream.write_all(bytes) {
                Ok(()) => {
                    let _ = stream.flush();
                    true
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => true,
                Err(err) => {
                    debug!(?err, "dropping disconnected event stream subscriber");
                    false
                }
            });
    }
}

impl Drop for EventStreamServer {
    fn drop(&mut self) {
        if self.socket_path.exists() {
            let _ = fs::remove_file(&self.socket_path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_socket_path(name: &str) -> PathBuf {
        let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "krystal-events-test-{name}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir.join("events.sock")
    }

    #[test]
    fn event_stream_broadcasts_ndjson_to_multiple_subscribers() {
        let sock_path = temp_socket_path("broadcast");
        let mut server = EventStreamServer::bind(sock_path.clone()).expect("bind events.sock");

        let meta = fs::metadata(&sock_path).expect("socket metadata");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        let sub1 = UnixStream::connect(&sock_path).expect("connect sub1");
        let sub2 = UnixStream::connect(&sock_path).expect("connect sub2");
        sub1.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        sub2.set_read_timeout(Some(Duration::from_secs(2))).unwrap();

        server.accept_pending();
        assert_eq!(server.subscriber_count(), 2);

        let events = vec![
            DesktopEvent::WindowOpened {
                window_id: 1,
                app_id: "org.krystal.Files".to_string(),
                title: "Files".to_string(),
                workspace: 1,
            },
            DesktopEvent::WindowFocused {
                window_id: 1,
                app_id: "org.krystal.Files".to_string(),
                title: "Files".to_string(),
                workspace: 1,
            },
            DesktopEvent::DesktopSwitched {
                previous: 1,
                current: 2,
                animation: "cube_rotate".to_string(),
            },
            DesktopEvent::ThemeReloaded {
                theme_id: "frutiger-aero".to_string(),
                theme_name: "Frutiger Aero".to_string(),
                revision: 2,
            },
            DesktopEvent::MonitorHotplug {
                name: "HDMI-A-1".to_string(),
                action: "added".to_string(),
                width: 2560,
                height: 1440,
                scale_factor: 1.5,
            },
            DesktopEvent::WindowClosed {
                window_id: 1,
                app_id: "org.krystal.Files".to_string(),
                title: "Files".to_string(),
                workspace: 1,
            },
        ];

        server.broadcast_all(&events);

        for sub in [sub1, sub2] {
            let mut reader = BufReader::new(sub);
            for expected in &events {
                let mut line = String::new();
                let n = reader.read_line(&mut line).expect("read NDJSON line");
                assert!(n > 0);
                let parsed: DesktopEvent =
                    serde_json::from_str(line.trim()).expect("deserialize DesktopEvent");
                assert_eq!(&parsed, expected);
            }
        }

        // Drop a subscriber and verify the server cleans it up on next broadcast.
        server.broadcast(&DesktopEvent::DesktopSwitched {
            previous: 2,
            current: 1,
            animation: "slide_horizontal".to_string(),
        });
        assert_eq!(server.subscriber_count(), 0);

        drop(server);
        assert!(!sock_path.exists());
        if let Some(parent) = sock_path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn event_stream_so_peercred_rejects_foreign_uid() {
        let sock_path = temp_socket_path("peercred");
        let mut server = EventStreamServer::bind(sock_path.clone()).expect("bind events.sock");
        let uid = current_uid();

        let (foreign_srv, _foreign_cli) = UnixStream::pair().expect("pair for foreign uid");
        assert!(!server.accept_stream_for_uid(foreign_srv, uid.saturating_add(1)));
        assert_eq!(server.subscriber_count(), 0);

        let (owner_srv, _owner_cli) = UnixStream::pair().expect("pair for owner uid");
        assert!(server.accept_stream_for_uid(owner_srv, uid));
        assert_eq!(server.subscriber_count(), 1);

        drop(server);
        if let Some(parent) = sock_path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}
