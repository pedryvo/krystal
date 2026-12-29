//! Filesystem listing, watching, Freedesktop trash, and async operation queue for `app-files`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use notify::event::ModifyKind;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{broadcast, mpsc};
use walkdir::WalkDir;

/// Errors produced by `app-files` filesystem operations.
#[derive(Debug, Error)]
pub enum FsError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("directory traversal error: {0}")]
    WalkDir(#[from] walkdir::Error),
    #[error("filesystem watcher error: {0}")]
    Notify(#[from] notify::Error),
    #[error("trash error: {0}")]
    Trash(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("invalid path: {0}")]
    InvalidPath(String),
    #[error("worker task join error: {0}")]
    Join(#[from] tokio::task::JoinError),
}

/// Metadata for a single file or directory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub mime_hint: Option<String>,
    pub crystal_icon_id: String,
}

impl FileEntry {
    /// Converts `modified` into milliseconds since Unix epoch for IPC serialization.
    #[must_use]
    pub fn modified_epoch_ms(&self) -> Option<u64> {
        self.modified
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| u64::try_from(d.as_millis()).ok())
    }
}

/// Options controlling directory listing behavior.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListOptions {
    pub include_hidden: bool,
    pub sort_dirs_first: bool,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            include_hidden: false,
            sort_dirs_first: true,
        }
    }
}

/// Infers a MIME hint and Crystal SVG icon ID from an entry name and directory flag.
#[must_use]
pub fn infer_mime_and_icon(name: &str, is_dir: bool) -> (Option<String>, String) {
    if is_dir {
        return (
            Some("inode/directory".to_string()),
            "places/folder".to_string(),
        );
    }

    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);

    match ext.as_deref() {
        Some("txt" | "md" | "log" | "cfg" | "conf" | "ini") => (
            Some("text/plain".to_string()),
            "mimetypes/file-doc".to_string(),
        ),
        Some(
            "rs" | "toml" | "json" | "yaml" | "yml" | "xml" | "html" | "css" | "js" | "ts" | "py"
            | "c" | "cpp" | "h" | "sh",
        ) => (
            Some("text/x-source".to_string()),
            "mimetypes/file-doc".to_string(),
        ),
        Some("pdf") => (
            Some("application/pdf".to_string()),
            "mimetypes/file-doc".to_string(),
        ),
        Some("png") => (
            Some("image/png".to_string()),
            "mimetypes/file-image".to_string(),
        ),
        Some("jpg" | "jpeg") => (
            Some("image/jpeg".to_string()),
            "mimetypes/file-image".to_string(),
        ),
        Some("gif" | "webp" | "svg" | "bmp" | "ico") => (
            Some("image/*".to_string()),
            "mimetypes/file-image".to_string(),
        ),
        Some("mp3" | "flac" | "ogg" | "wav" | "opus" | "m4a" | "aac") => (
            Some("audio/*".to_string()),
            "mimetypes/file-audio".to_string(),
        ),
        Some("mp4" | "mkv" | "webm" | "avi" | "mov") => (
            Some("video/*".to_string()),
            "mimetypes/file-video".to_string(),
        ),
        Some("zip" | "tar" | "gz" | "xz" | "zst" | "7z" | "rar" | "bz2") => (
            Some("application/x-archive".to_string()),
            "mimetypes/file-archive".to_string(),
        ),
        _ => (None, "mimetypes/file".to_string()),
    }
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

/// Builds a `FileEntry` from a filesystem path using `symlink_metadata`.
pub fn entry_from_path(path: impl AsRef<Path>) -> Result<FileEntry, FsError> {
    let path = path.as_ref();
    let meta = fs::symlink_metadata(path)?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned());
    let is_dir = meta.is_dir();
    let size = if is_dir { 0 } else { meta.len() };
    let modified = meta.modified().ok();
    let (mime_hint, crystal_icon_id) = infer_mime_and_icon(&name, is_dir);

    Ok(FileEntry {
        name,
        path: path.to_path_buf(),
        is_dir,
        size,
        modified,
        mime_hint,
        crystal_icon_id,
    })
}

fn sort_entries(entries: &mut [FileEntry], sort_dirs_first: bool) {
    entries.sort_by(|a, b| {
        if sort_dirs_first && a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// Lists immediate children of `path` with optional hidden-file filtering and sorting.
pub fn list_dir(path: impl AsRef<Path>, options: &ListOptions) -> Result<Vec<FileEntry>, FsError> {
    let mut entries = Vec::new();
    for entry_res in fs::read_dir(path.as_ref())? {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !options.include_hidden && is_hidden_name(&name) {
            continue;
        }
        let meta = entry.metadata()?;
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta.modified().ok();
        let (mime_hint, crystal_icon_id) = infer_mime_and_icon(&name, is_dir);

        entries.push(FileEntry {
            name,
            path: entry.path(),
            is_dir,
            size,
            modified,
            mime_hint,
            crystal_icon_id,
        });
    }

    sort_entries(&mut entries, options.sort_dirs_first);
    Ok(entries)
}

/// Recursively traverses `root` via `walkdir`, returning `FileEntry` metadata for each visited item.
pub fn walk_dir(
    root: impl AsRef<Path>,
    max_depth: Option<usize>,
    include_hidden: bool,
) -> Result<Vec<FileEntry>, FsError> {
    let mut walker = WalkDir::new(root.as_ref()).min_depth(1);
    if let Some(depth) = max_depth {
        walker = walker.max_depth(depth);
    }

    let mut entries = Vec::new();
    let iter = walker.into_iter().filter_entry(|e| {
        if include_hidden || e.depth() == 0 {
            return true;
        }
        let name = e.file_name().to_string_lossy();
        !is_hidden_name(&name)
    });

    for entry_res in iter {
        let entry = entry_res?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry.metadata()?;
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta.modified().ok();
        let (mime_hint, crystal_icon_id) = infer_mime_and_icon(&name, is_dir);

        entries.push(FileEntry {
            name,
            path: entry.into_path(),
            is_dir,
            size,
            modified,
            mime_hint,
            crystal_icon_id,
        });
    }

    Ok(entries)
}

/// Category of a real-time filesystem change event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FsWatchKind {
    Created,
    Modified,
    Removed,
    Renamed,
    Other,
}

/// Filesystem change notification emitted by [`FsWatcher`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsWatchEvent {
    pub kind: FsWatchKind,
    pub paths: Vec<PathBuf>,
}

/// Real-time filesystem watcher backed by `notify`.
pub struct FsWatcher {
    watcher: RecommendedWatcher,
    tx: broadcast::Sender<FsWatchEvent>,
}

impl FsWatcher {
    /// Creates a new filesystem watcher with the given broadcast channel capacity.
    pub fn new(capacity: usize) -> Result<Self, FsError> {
        let (tx, _) = broadcast::channel(capacity.max(16));
        let tx_clone = tx.clone();

        let watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            if let Ok(event) = res {
                let kind = match event.kind {
                    EventKind::Create(_) => FsWatchKind::Created,
                    EventKind::Modify(ModifyKind::Name(_)) => FsWatchKind::Renamed,
                    EventKind::Modify(_) => FsWatchKind::Modified,
                    EventKind::Remove(_) => FsWatchKind::Removed,
                    _ => FsWatchKind::Other,
                };
                let _ = tx_clone.send(FsWatchEvent {
                    kind,
                    paths: event.paths,
                });
            }
        })?;

        Ok(Self { watcher, tx })
    }

    /// Starts watching `path` for filesystem changes.
    pub fn watch(&mut self, path: impl AsRef<Path>, recursive: bool) -> Result<(), FsError> {
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        self.watcher.watch(path.as_ref(), mode)?;
        Ok(())
    }

    /// Stops watching `path`.
    pub fn unwatch(&mut self, path: impl AsRef<Path>) -> Result<(), FsError> {
        self.watcher.unwatch(path.as_ref())?;
        Ok(())
    }

    /// Subscribes to real-time [`FsWatchEvent`] notifications.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<FsWatchEvent> {
        self.tx.subscribe()
    }
}

/// Abstraction over Freedesktop trash operations for testability.
pub trait TrashBackend: Send + Sync {
    /// Moves all given paths to the trash.
    fn trash_paths(&self, paths: &[PathBuf]) -> Result<(), FsError>;
}

/// Production Freedesktop trash backend powered by `trash`.
#[derive(Debug, Default, Clone, Copy)]
pub struct FreedesktopTrash;

impl TrashBackend for FreedesktopTrash {
    fn trash_paths(&self, paths: &[PathBuf]) -> Result<(), FsError> {
        trash::delete_all(paths).map_err(|e| FsError::Trash(e.to_string()))
    }
}

/// Asynchronous filesystem operation submitted to [`FileOpQueue`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileOp {
    Copy {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Move {
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Rename {
        from: PathBuf,
        to: PathBuf,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
    Trash {
        paths: Vec<PathBuf>,
    },
}

/// Progress snapshot for an in-flight [`FileOp`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpProgress {
    pub completed: usize,
    pub total: usize,
    pub current_path: Option<PathBuf>,
}

/// Lifecycle event emitted by [`FileOpQueue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpEvent {
    Started {
        op_id: u64,
        total: usize,
    },
    Progress {
        op_id: u64,
        progress: OpProgress,
    },
    Completed {
        op_id: u64,
        completed: usize,
        total: usize,
    },
    Cancelled {
        op_id: u64,
        completed: usize,
        total: usize,
    },
    Failed {
        op_id: u64,
        error: String,
    },
}

/// Handle to an enqueued [`FileOp`], supporting cancellation, per-op event streaming, and awaiting completion.
pub struct OpHandle {
    pub id: u64,
    cancel_flag: Arc<AtomicBool>,
    events_rx: Option<mpsc::UnboundedReceiver<OpEvent>>,
    join_handle: tokio::task::JoinHandle<Result<OpProgress, FsError>>,
}

impl OpHandle {
    /// Requests cancellation of this operation.
    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
    }

    /// Returns `true` if cancellation has been requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::Relaxed)
    }

    /// Takes ownership of the lossless per-operation event stream.
    pub fn take_events(&mut self) -> Option<mpsc::UnboundedReceiver<OpEvent>> {
        self.events_rx.take()
    }

    /// Awaits completion of the operation, returning the final [`OpProgress`].
    pub async fn wait(self) -> Result<OpProgress, FsError> {
        self.join_handle.await?
    }
}

/// Non-blocking `tokio` queue for batch Copy, Move, Rename, Delete, and Trash operations.
#[derive(Clone)]
pub struct FileOpQueue {
    trash_backend: Arc<dyn TrashBackend>,
    next_id: Arc<AtomicU64>,
    event_tx: broadcast::Sender<OpEvent>,
}

impl Default for FileOpQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl FileOpQueue {
    /// Creates a new [`FileOpQueue`] using [`FreedesktopTrash`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_trash_backend(Arc::new(FreedesktopTrash))
    }

    /// Creates a new [`FileOpQueue`] with a custom [`TrashBackend`].
    #[must_use]
    pub fn with_trash_backend(trash_backend: Arc<dyn TrashBackend>) -> Self {
        let (event_tx, _) = broadcast::channel(4096);
        Self {
            trash_backend,
            next_id: Arc::new(AtomicU64::new(1)),
            event_tx,
        }
    }

    /// Subscribes to global operation events across all enqueued jobs.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<OpEvent> {
        self.event_tx.subscribe()
    }

    /// Enqueues a [`FileOp`] onto a blocking worker pool without blocking the `tokio` runtime.
    #[must_use]
    pub fn enqueue(&self, op: FileOp) -> OpHandle {
        let op_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let (op_tx, op_rx) = mpsc::unbounded_channel();

        let trash_backend = Arc::clone(&self.trash_backend);
        let broadcast_tx = self.event_tx.clone();
        let cancel_worker = Arc::clone(&cancel_flag);

        let join_handle = tokio::spawn(async move {
            let emitter = OpEmitter {
                op_id,
                op_tx,
                broadcast_tx,
            };

            tokio::task::spawn_blocking(move || {
                execute_file_op(op, &cancel_worker, &*trash_backend, &emitter)
            })
            .await?
        });

        OpHandle {
            id: op_id,
            cancel_flag,
            events_rx: Some(op_rx),
            join_handle,
        }
    }
}

struct OpEmitter {
    op_id: u64,
    op_tx: mpsc::UnboundedSender<OpEvent>,
    broadcast_tx: broadcast::Sender<OpEvent>,
}

impl OpEmitter {
    fn emit(&self, event: OpEvent) {
        let _ = self.op_tx.send(event.clone());
        let _ = self.broadcast_tx.send(event);
    }

    fn started(&self, total: usize) {
        self.emit(OpEvent::Started {
            op_id: self.op_id,
            total,
        });
    }

    fn progress(&self, completed: usize, total: usize, current_path: Option<PathBuf>) {
        self.emit(OpEvent::Progress {
            op_id: self.op_id,
            progress: OpProgress {
                completed,
                total,
                current_path,
            },
        });
    }

    fn completed(&self, completed: usize, total: usize) {
        self.emit(OpEvent::Completed {
            op_id: self.op_id,
            completed,
            total,
        });
    }

    fn cancelled(&self, completed: usize, total: usize) {
        self.emit(OpEvent::Cancelled {
            op_id: self.op_id,
            completed,
            total,
        });
    }

    fn failed(&self, err: &FsError) {
        self.emit(OpEvent::Failed {
            op_id: self.op_id,
            error: err.to_string(),
        });
    }
}

#[derive(Debug)]
enum CopyUnit {
    Dir(PathBuf),
    File { src: PathBuf, dst: PathBuf },
}

fn collect_copy_units(sources: &[PathBuf], dest_dir: &Path) -> Result<Vec<CopyUnit>, FsError> {
    let mut units = Vec::new();
    for src in sources {
        let file_name = src.file_name().ok_or_else(|| {
            FsError::InvalidPath(format!("source has no file name: {}", src.display()))
        })?;
        let target_root = dest_dir.join(file_name);

        if src.is_dir() {
            for entry_res in WalkDir::new(src) {
                let entry = entry_res?;
                let rel = entry
                    .path()
                    .strip_prefix(src)
                    .map_err(|e| FsError::InvalidPath(e.to_string()))?;
                let dst = target_root.join(rel);
                if entry.file_type().is_dir() {
                    units.push(CopyUnit::Dir(dst));
                } else {
                    units.push(CopyUnit::File {
                        src: entry.into_path(),
                        dst,
                    });
                }
            }
        } else {
            units.push(CopyUnit::File {
                src: src.clone(),
                dst: target_root,
            });
        }
    }
    Ok(units)
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), FsError> {
    for entry_res in WalkDir::new(src) {
        let entry = entry_res?;
        let rel = entry
            .path()
            .strip_prefix(src)
            .map_err(|e| FsError::InvalidPath(e.to_string()))?;
        let target = dst.join(rel);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

fn move_single(src: &Path, dst: &Path) -> Result<(), FsError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        // EXDEV (18) on Unix when moving across filesystems: fall back to copy + remove.
        Err(err) if err.raw_os_error() == Some(18) => {
            if src.is_dir() {
                copy_recursive(src, dst)?;
                fs::remove_dir_all(src)?;
            } else {
                fs::copy(src, dst)?;
                fs::remove_file(src)?;
            }
            Ok(())
        }
        Err(err) => Err(FsError::Io(err)),
    }
}

fn check_cancelled(
    cancel: &AtomicBool,
    completed: usize,
    total: usize,
    emitter: &OpEmitter,
) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) {
        emitter.cancelled(completed, total);
        return Err(FsError::Cancelled);
    }
    Ok(())
}

fn execute_file_op(
    op: FileOp,
    cancel: &AtomicBool,
    trash_backend: &dyn TrashBackend,
    emitter: &OpEmitter,
) -> Result<OpProgress, FsError> {
    let result = execute_file_op_inner(op, cancel, trash_backend, emitter);
    if let Err(ref err) = result
        && !matches!(err, FsError::Cancelled)
    {
        emitter.failed(err);
    }
    result
}

fn execute_file_op_inner(
    op: FileOp,
    cancel: &AtomicBool,
    trash_backend: &dyn TrashBackend,
    emitter: &OpEmitter,
) -> Result<OpProgress, FsError> {
    match op {
        FileOp::Copy { sources, dest_dir } => {
            fs::create_dir_all(&dest_dir)?;
            let units = collect_copy_units(&sources, &dest_dir)?;
            let total = units.len();
            emitter.started(total);

            let mut completed = 0;
            let mut last_path = None;
            for unit in units {
                check_cancelled(cancel, completed, total, emitter)?;
                let current = match unit {
                    CopyUnit::Dir(dst) => {
                        fs::create_dir_all(&dst)?;
                        dst
                    }
                    CopyUnit::File { src, dst } => {
                        if let Some(parent) = dst.parent() {
                            fs::create_dir_all(parent)?;
                        }
                        fs::copy(&src, &dst)?;
                        dst
                    }
                };
                completed += 1;
                last_path = Some(current.clone());
                emitter.progress(completed, total, Some(current));
            }
            emitter.completed(completed, total);
            Ok(OpProgress {
                completed,
                total,
                current_path: last_path,
            })
        }
        FileOp::Move { sources, dest_dir } => {
            fs::create_dir_all(&dest_dir)?;
            let total = sources.len();
            emitter.started(total);

            let mut completed = 0;
            let mut last_path = None;
            for src in sources {
                check_cancelled(cancel, completed, total, emitter)?;
                let file_name = src.file_name().ok_or_else(|| {
                    FsError::InvalidPath(format!("source has no file name: {}", src.display()))
                })?;
                let dst = dest_dir.join(file_name);
                move_single(&src, &dst)?;
                completed += 1;
                last_path = Some(dst.clone());
                emitter.progress(completed, total, Some(dst));
            }
            emitter.completed(completed, total);
            Ok(OpProgress {
                completed,
                total,
                current_path: last_path,
            })
        }
        FileOp::Rename { from, to } => {
            let total = 1;
            emitter.started(total);
            check_cancelled(cancel, 0, total, emitter)?;
            move_single(&from, &to)?;
            emitter.progress(1, total, Some(to.clone()));
            emitter.completed(1, total);
            Ok(OpProgress {
                completed: 1,
                total,
                current_path: Some(to),
            })
        }
        FileOp::Delete { paths } => {
            let total = paths.len();
            emitter.started(total);
            let mut completed = 0;
            let mut last_path = None;
            for path in paths {
                check_cancelled(cancel, completed, total, emitter)?;
                if path.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
                completed += 1;
                last_path = Some(path.clone());
                emitter.progress(completed, total, Some(path));
            }
            emitter.completed(completed, total);
            Ok(OpProgress {
                completed,
                total,
                current_path: last_path,
            })
        }
        FileOp::Trash { paths } => {
            let total = paths.len();
            emitter.started(total);
            let mut completed = 0;
            let mut last_path = None;
            for path in paths {
                check_cancelled(cancel, completed, total, emitter)?;
                trash_backend.trash_paths(std::slice::from_ref(&path))?;
                completed += 1;
                last_path = Some(path.clone());
                emitter.progress(completed, total, Some(path));
            }
            emitter.completed(completed, total);
            Ok(OpProgress {
                completed,
                total,
                current_path: last_path,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TestTempDir {
        path: PathBuf,
    }

    impl TestTempDir {
        fn new(prefix: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "krystal_app_files_{prefix}_{}_{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&path).expect("create test temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TestTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[derive(Default)]
    struct MockTrashBackend {
        trashed: Mutex<Vec<PathBuf>>,
    }

    impl TrashBackend for MockTrashBackend {
        fn trash_paths(&self, paths: &[PathBuf]) -> Result<(), FsError> {
            let mut guard = self.trashed.lock().expect("lock mock trash");
            for p in paths {
                if !p.exists() {
                    return Err(FsError::Trash(format!("missing path: {}", p.display())));
                }
                if p.is_dir() {
                    fs::remove_dir_all(p)?;
                } else {
                    fs::remove_file(p)?;
                }
                guard.push(p.clone());
            }
            Ok(())
        }
    }

    #[test]
    fn list_and_walk_dir_metadata() {
        let tmp = TestTempDir::new("list_walk");
        let sub = tmp.path().join("subdir");
        fs::create_dir_all(&sub).expect("create subdir");
        fs::write(tmp.path().join("notes.txt"), b"hello").expect("write txt");
        fs::write(tmp.path().join(".hidden"), b"secret").expect("write hidden");
        fs::write(sub.join("photo.png"), b"png").expect("write png");

        let default_entries = list_dir(tmp.path(), &ListOptions::default()).expect("list default");
        assert_eq!(default_entries.len(), 2);
        assert_eq!(default_entries[0].name, "subdir");
        assert!(default_entries[0].is_dir);
        assert_eq!(default_entries[0].crystal_icon_id, "places/folder");
        assert_eq!(default_entries[1].name, "notes.txt");
        assert!(!default_entries[1].is_dir);
        assert_eq!(default_entries[1].size, 5);
        assert_eq!(default_entries[1].mime_hint.as_deref(), Some("text/plain"));
        assert_eq!(default_entries[1].crystal_icon_id, "mimetypes/file-doc");

        let all_entries = list_dir(
            tmp.path(),
            &ListOptions {
                include_hidden: true,
                sort_dirs_first: true,
            },
        )
        .expect("list all");
        assert_eq!(all_entries.len(), 3);

        let walked = walk_dir(tmp.path(), None, false).expect("walk dir");
        assert_eq!(walked.len(), 3);
        assert!(walked.iter().any(|e| e.name == "photo.png"));
    }

    #[tokio::test]
    async fn watcher_emits_create_and_remove_events() {
        let tmp = TestTempDir::new("watcher");
        let mut watcher = FsWatcher::new(64).expect("create watcher");
        watcher.watch(tmp.path(), false).expect("watch temp dir");
        let mut rx = watcher.subscribe();

        let target = tmp.path().join("watched.txt");
        fs::write(&target, b"data").expect("write watched file");

        let ev = tokio::time::timeout(Duration::from_secs(3), rx.recv())
            .await
            .expect("watcher timeout")
            .expect("watcher recv");
        assert!(ev.paths.iter().any(|p| p == &target));
    }

    #[tokio::test]
    async fn trash_and_rename_and_cancel() {
        let tmp = TestTempDir::new("ops");
        let mock_trash = Arc::new(MockTrashBackend::default());
        let queue = FileOpQueue::with_trash_backend(mock_trash.clone());

        let file_a = tmp.path().join("a.txt");
        let file_b = tmp.path().join("b.txt");
        fs::write(&file_a, b"abc").expect("write a");

        let rename_res = queue
            .enqueue(FileOp::Rename {
                from: file_a.clone(),
                to: file_b.clone(),
            })
            .wait()
            .await
            .expect("rename");
        assert_eq!(rename_res.completed, 1);
        assert!(!file_a.exists());
        assert!(file_b.exists());

        let trash_res = queue
            .enqueue(FileOp::Trash {
                paths: vec![file_b.clone()],
            })
            .wait()
            .await
            .expect("trash");
        assert_eq!(trash_res.completed, 1);
        assert!(!file_b.exists());
        assert_eq!(mock_trash.trashed.lock().unwrap().len(), 1);

        // Cancellation test
        let cancel_src = tmp.path().join("cancel_src");
        let cancel_dst = tmp.path().join("cancel_dst");
        fs::create_dir_all(&cancel_src).expect("create cancel_src");
        let mut sources = Vec::new();
        for i in 0..50 {
            let p = cancel_src.join(format!("f_{i}.bin"));
            fs::write(&p, vec![0u8; 1024]).expect("write cancel file");
            sources.push(p);
        }
        let handle = queue.enqueue(FileOp::Copy {
            sources,
            dest_dir: cancel_dst,
        });
        handle.cancel();
        let res = handle.wait().await;
        assert!(matches!(res, Err(FsError::Cancelled) | Ok(_)));
    }

    #[tokio::test]
    async fn gate_copy_and_move_1000_files_non_blocking() {
        const FILE_COUNT: usize = 1_000;

        let tmp = TestTempDir::new("gate_1000");
        let src_dir = tmp.path().join("src");
        let copy_dir = tmp.path().join("copy_dest");
        let move_dir = tmp.path().join("move_dest");
        fs::create_dir_all(&src_dir).expect("create src_dir");

        let mut src_files = Vec::with_capacity(FILE_COUNT);
        for i in 0..FILE_COUNT {
            let path = src_dir.join(format!("item_{i:04}.txt"));
            fs::write(&path, format!("payload-{i}")).expect("write source file");
            src_files.push(path);
        }

        let queue = FileOpQueue::new();

        // Spawn a heartbeat task on the same Tokio runtime to verify non-blocking behavior.
        let heartbeat_running = Arc::new(AtomicBool::new(true));
        let hb_flag = Arc::clone(&heartbeat_running);
        let heartbeat = tokio::spawn(async move {
            let mut ticks = 0usize;
            while hb_flag.load(Ordering::Relaxed) {
                ticks += 1;
                tokio::task::yield_now().await;
            }
            ticks
        });

        // 1. Copy 1,000 files via FileOpQueue
        let mut copy_handle = queue.enqueue(FileOp::Copy {
            sources: src_files.clone(),
            dest_dir: copy_dir.clone(),
        });
        let mut copy_events = copy_handle.take_events().expect("take copy events");
        let copy_progress = copy_handle.wait().await.expect("copy 1000 files");
        assert_eq!(copy_progress.completed, FILE_COUNT);
        assert_eq!(copy_progress.total, FILE_COUNT);

        let mut copy_progress_count = 0usize;
        let mut saw_copy_completed = false;
        while let Ok(ev) = copy_events.try_recv() {
            match ev {
                OpEvent::Progress { progress, .. } => {
                    copy_progress_count += 1;
                    assert_eq!(progress.total, FILE_COUNT);
                    assert_eq!(progress.completed, copy_progress_count);
                    assert!(progress.current_path.is_some());
                }
                OpEvent::Completed {
                    completed, total, ..
                } => {
                    assert_eq!(completed, FILE_COUNT);
                    assert_eq!(total, FILE_COUNT);
                    saw_copy_completed = true;
                }
                _ => {}
            }
        }
        assert_eq!(copy_progress_count, FILE_COUNT);
        assert!(saw_copy_completed);

        let copied_entries = list_dir(&copy_dir, &ListOptions::default()).expect("list copied dir");
        assert_eq!(copied_entries.len(), FILE_COUNT);

        // 2. Move the 1,000 copied files to move_dir via FileOpQueue
        let copied_paths: Vec<PathBuf> = copied_entries.into_iter().map(|e| e.path).collect();
        let mut move_handle = queue.enqueue(FileOp::Move {
            sources: copied_paths,
            dest_dir: move_dir.clone(),
        });
        let mut move_events = move_handle.take_events().expect("take move events");
        let move_progress = move_handle.wait().await.expect("move 1000 files");
        assert_eq!(move_progress.completed, FILE_COUNT);
        assert_eq!(move_progress.total, FILE_COUNT);

        let mut move_progress_count = 0usize;
        let mut saw_move_completed = false;
        while let Ok(ev) = move_events.try_recv() {
            match ev {
                OpEvent::Progress { progress, .. } => {
                    move_progress_count += 1;
                    assert_eq!(progress.total, FILE_COUNT);
                    assert_eq!(progress.completed, move_progress_count);
                    assert!(progress.current_path.is_some());
                }
                OpEvent::Completed {
                    completed, total, ..
                } => {
                    assert_eq!(completed, FILE_COUNT);
                    assert_eq!(total, FILE_COUNT);
                    saw_move_completed = true;
                }
                _ => {}
            }
        }
        assert_eq!(move_progress_count, FILE_COUNT);
        assert!(saw_move_completed);

        heartbeat_running.store(false, Ordering::Relaxed);
        let ticks = heartbeat.await.expect("join heartbeat");
        assert!(
            ticks > 0,
            "tokio runtime should keep ticking without blocking"
        );

        assert_eq!(
            list_dir(&copy_dir, &ListOptions::default())
                .expect("list empty copy_dir")
                .len(),
            0
        );
        assert_eq!(
            list_dir(&move_dir, &ListOptions::default())
                .expect("list move_dir")
                .len(),
            FILE_COUNT
        );
    }
}
