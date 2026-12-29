//! Unix domain socket security primitives for `krystal` IPC.
//!
//! Provides:
//! - [`bind_secure_unix_listener`]: Binds a `UnixListener` and enforces `0o600`
//!   socket permissions so only the owning user can connect.
//! - [`verify_peer_uid`]: Inspects `SO_PEERCRED` on a connected Unix socket
//!   and rejects foreign UIDs with [`SecurityError::UnauthorizedUid`].

use std::fs::Permissions;
use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;

use thiserror::Error;

/// Required POSIX mode (`rw-------`) for `krystal` IPC Unix sockets.
pub const SOCKET_MODE: u32 = 0o600;

/// Errors returned by Unix socket binding and peer credential verification.
#[derive(Debug, Error)]
pub enum SecurityError {
    /// Underlying OS I/O error while binding, chmodding, or querying `SO_PEERCRED`.
    #[error("socket security I/O error: {0}")]
    Io(#[from] io::Error),

    /// Connected peer UID does not match the expected owner UID.
    #[error("unauthorized peer UID {actual}, expected {expected}")]
    UnauthorizedUid { expected: u32, actual: u32 },

    /// Kernel returned an unexpected `SO_PEERCRED` payload.
    #[error("invalid SO_PEERCRED response: {0}")]
    InvalidCredential(String),
}

/// Binds a Unix domain socket listener at `path` and sets its permissions to `0o600`.
pub fn bind_secure_unix_listener(path: impl AsRef<Path>) -> Result<UnixListener, SecurityError> {
    let sock_path = path.as_ref();
    let listener = UnixListener::bind(sock_path)?;
    std::fs::set_permissions(sock_path, Permissions::from_mode(SOCKET_MODE))?;
    Ok(listener)
}

/// Returns the effective UID of the calling process.
pub fn current_uid() -> u32 {
    // SAFETY: `getuid()` is always safe to call and has no failure mode on Linux.
    unsafe { libc::getuid() }
}

/// Queries the peer UID on a connected Unix domain socket via `SO_PEERCRED`.
pub fn peer_uid<S: AsRawFd>(stream: &S) -> Result<u32, SecurityError> {
    let mut cred: libc::ucred = unsafe { zeroed() };
    let mut len = size_of::<libc::ucred>() as libc::socklen_t;

    // SAFETY: `cred` is properly aligned and sized for `ucred`, `len` is initialized to
    // `size_of::<libc::ucred>()`, and `stream.as_raw_fd()` is a valid open file descriptor.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast::<libc::c_void>(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(SecurityError::Io(io::Error::last_os_error()));
    }
    if len != size_of::<libc::ucred>() as libc::socklen_t {
        return Err(SecurityError::InvalidCredential(format!(
            "expected {} bytes, got {len}",
            size_of::<libc::ucred>()
        )));
    }
    Ok(cred.uid)
}

/// Verifies that the connected peer's `SO_PEERCRED` UID matches `expected_uid`.
///
/// Returns `Ok(actual_uid)` on match or `Err(SecurityError::UnauthorizedUid { .. })`
/// when the peer UID differs.
pub fn verify_peer_uid<S: AsRawFd>(stream: &S, expected_uid: u32) -> Result<u32, SecurityError> {
    let actual_uid = peer_uid(stream)?;
    if actual_uid != expected_uid {
        return Err(SecurityError::UnauthorizedUid {
            expected: expected_uid,
            actual: actual_uid,
        });
    }
    Ok(actual_uid)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixStream;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after unix epoch")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "krystal-sec-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn bind_secure_unix_listener_enforces_0o600_permissions() {
        let dir = unique_temp_dir("chmod");
        let sock_path = dir.join("ipc.sock");

        let listener = bind_secure_unix_listener(&sock_path).expect("bind secure unix listener");
        let mode = std::fs::metadata(&sock_path)
            .expect("stat bound socket")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);

        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_peer_uid_accepts_current_uid_and_rejects_mismatch() {
        let (stream_a, _stream_b) = UnixStream::pair().expect("create unix stream pair");
        let uid = current_uid();

        let verified = verify_peer_uid(&stream_a, uid).expect("current UID should pass");
        assert_eq!(verified, uid);

        let mismatched = uid.saturating_add(1);
        let err = verify_peer_uid(&stream_a, mismatched).expect_err("mismatched UID should fail");
        assert!(matches!(
            err,
            SecurityError::UnauthorizedUid {
                expected,
                actual,
            } if expected == mismatched && actual == uid
        ));
    }
}
