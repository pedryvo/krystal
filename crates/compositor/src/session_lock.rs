//! Wayland `ext-idle-notify-v1` and `ext-session-lock-v1` state machines,
//! PAM/unix_chkpwd password verification, and classic Krystal offscreen
//! lockscreen rendering via [`theme_engine::VectorThemeRenderer`] and [`theme_engine::TextEngine`].

use std::fmt;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget, TextEngine,
    TextStyle, ThemeError, ThemeManifest, VectorThemeRenderer, vector::parse_hex_color,
};

use crate::protocols::IdleInhibitTracker;
use crate::render_pipeline::composite_straight_text_onto_premul_pixmap;
use crate::ssd::FractionalScale;

/// Logical dimensions of the classic Krystal lock dialog before `scale_factor` scaling.
const DIALOG_LOGICAL_WIDTH: u32 = 420;
const DIALOG_LOGICAL_HEIGHT: u32 = 240;

/// Opaque identifier for a registered `ext-idle-notify-v1` notification object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IdleNotificationId(pub u64);

/// Event emitted by [`IdleNotifier`] when a registered timeout expires or user activity resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleEvent {
    /// No user activity occurred for at least the notification's configured timeout.
    Idled { id: IdleNotificationId },
    /// User activity occurred after the notification had previously entered the idled state.
    Resumed { id: IdleNotificationId },
}

#[derive(Debug, Clone)]
struct IdleNotificationEntry {
    id: IdleNotificationId,
    timeout: Duration,
    is_idle: bool,
}

/// State machine implementing `ext-idle-notify-v1` idle timeout tracking.
#[derive(Debug, Clone)]
pub struct IdleNotifier {
    last_activity: Instant,
    next_id: u64,
    notifications: Vec<IdleNotificationEntry>,
}

impl Default for IdleNotifier {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl IdleNotifier {
    /// Creates a new [`IdleNotifier`] initialized with `now` as the last activity timestamp.
    #[must_use]
    pub fn new(now: Instant) -> Self {
        Self {
            last_activity: now,
            next_id: 1,
            notifications: Vec::new(),
        }
    }

    /// Registers a new idle notification with `timeout` and returns its [`IdleNotificationId`].
    pub fn register_notification(&mut self, timeout: Duration) -> IdleNotificationId {
        let id = IdleNotificationId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.notifications.push(IdleNotificationEntry {
            id,
            timeout,
            is_idle: false,
        });
        id
    }

    /// Unregisters an existing idle notification, returning `true` if it was present.
    pub fn unregister_notification(&mut self, id: IdleNotificationId) -> bool {
        let before = self.notifications.len();
        self.notifications.retain(|entry| entry.id != id);
        self.notifications.len() != before
    }

    /// Records user input/activity at `now` and emits [`IdleEvent::Resumed`] for any
    /// notification that was currently in the idled state.
    pub fn record_activity(&mut self, now: Instant) -> Vec<IdleEvent> {
        if now > self.last_activity {
            self.last_activity = now;
        }
        let mut events = Vec::new();
        for entry in &mut self.notifications {
            if entry.is_idle {
                entry.is_idle = false;
                events.push(IdleEvent::Resumed { id: entry.id });
            }
        }
        events
    }

    /// Advances idle evaluation to `now` and emits [`IdleEvent::Idled`] for any
    /// notification whose timeout has elapsed since the last activity.
    ///
    /// When `inhibit_tracker` has an active inhibitor (e.g. fullscreen video or
    /// voice/video call), idle timeouts are suppressed and `last_activity` is
    /// advanced to `now` so the countdown resumes cleanly once all inhibitors
    /// are released.
    pub fn tick(
        &mut self,
        now: Instant,
        inhibit_tracker: Option<&IdleInhibitTracker>,
    ) -> Vec<IdleEvent> {
        if inhibit_tracker.is_some_and(IdleInhibitTracker::is_inhibited) {
            if now > self.last_activity {
                self.last_activity = now;
            }
            let mut events = Vec::new();
            for entry in &mut self.notifications {
                if entry.is_idle {
                    entry.is_idle = false;
                    events.push(IdleEvent::Resumed { id: entry.id });
                }
            }
            return events;
        }

        let elapsed = now.saturating_duration_since(self.last_activity);
        let mut events = Vec::new();
        for entry in &mut self.notifications {
            if !entry.is_idle && elapsed >= entry.timeout {
                entry.is_idle = true;
                events.push(IdleEvent::Idled { id: entry.id });
            }
        }
        events
    }

    /// Returns whether the given notification is currently in the idled state.
    #[must_use]
    pub fn is_idled(&self, id: IdleNotificationId) -> Option<bool> {
        self.notifications
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.is_idle)
    }

    /// Returns the number of registered notifications.
    #[must_use]
    pub fn notification_count(&self) -> usize {
        self.notifications.len()
    }

    /// Returns the timestamp of the most recently recorded user activity.
    #[must_use]
    pub const fn last_activity(&self) -> Instant {
        self.last_activity
    }
}

/// Lifecycle state of the Wayland `ext-session-lock-v1` session lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockState {
    /// Normal desktop session: windows and panels receive input and render normally.
    Unlocked,
    /// Lock requested (`ext_session_lock_manager_v1::lock`), awaiting lock surface commit.
    Locking,
    /// Session is locked: normal window/panel input and rendering are suppressed.
    Locked,
}

/// Errors produced by [`SessionLockManager`], [`PasswordVerifier`], or [`LockScreenRenderer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLockError {
    /// A lock is already active (`Locking` or `Locked`).
    AlreadyLocked,
    /// An operation requiring an active lock was called while `Unlocked`.
    NotLocked,
    /// Lock surface commit was attempted outside the `Locking` state.
    InvalidStateTransition {
        from: LockState,
        action: &'static str,
    },
    /// Username supplied for verification is empty or contains invalid characters.
    InvalidUsername(String),
    /// The system password verification helper (`unix_chkpwd`) is unavailable or failed to run.
    VerifierUnavailable(String),
    /// Rendering the lock screen failed.
    Render(String),
}

impl fmt::Display for SessionLockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyLocked => write!(f, "session is already locking or locked"),
            Self::NotLocked => write!(f, "session is not locked"),
            Self::InvalidStateTransition { from, action } => {
                write!(
                    f,
                    "invalid session lock transition '{action}' from {from:?}"
                )
            }
            Self::InvalidUsername(msg) => write!(f, "invalid username: {msg}"),
            Self::VerifierUnavailable(msg) => write!(f, "password verifier unavailable: {msg}"),
            Self::Render(msg) => write!(f, "lock screen render error: {msg}"),
        }
    }
}

impl std::error::Error for SessionLockError {}

impl From<ThemeError> for SessionLockError {
    fn from(value: ThemeError) -> Self {
        Self::Render(value.to_string())
    }
}

/// Policy decision for normal desktop window/panel input and rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockInputPolicy {
    /// Session is unlocked; route input to normal desktop windows and panels.
    AllowNormalShell,
    /// Session is locking or locked; suppress normal window/panel input and route to lock UI.
    SuppressToLockScreen,
}

/// State machine for `ext-session-lock-v1` session locking and suppression of normal shell I/O.
#[derive(Debug, Clone)]
pub struct SessionLockManager {
    state: LockState,
    lock_owner_id: Option<u64>,
    failed_attempts: u32,
    last_error: Option<String>,
    password_buffer: String,
}

impl Default for SessionLockManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionLockManager {
    /// Creates a new [`SessionLockManager`] in the [`LockState::Unlocked`] state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: LockState::Unlocked,
            lock_owner_id: None,
            failed_attempts: 0,
            last_error: None,
            password_buffer: String::new(),
        }
    }

    /// Returns the current [`LockState`].
    #[must_use]
    pub const fn state(&self) -> LockState {
        self.state
    }

    /// Returns `true` when the session is in [`LockState::Locked`].
    #[must_use]
    pub const fn is_locked(&self) -> bool {
        matches!(self.state, LockState::Locked)
    }

    /// Returns `true` when the session is either [`LockState::Locking`] or [`LockState::Locked`].
    #[must_use]
    pub const fn is_lock_active(&self) -> bool {
        matches!(self.state, LockState::Locking | LockState::Locked)
    }

    /// Returns `true` if normal window/panel input must be suppressed.
    #[must_use]
    pub const fn should_suppress_normal_input(&self) -> bool {
        self.is_lock_active()
    }

    /// Returns `true` if normal window/panel rendering must be suppressed.
    #[must_use]
    pub const fn should_suppress_normal_rendering(&self) -> bool {
        self.is_lock_active()
    }

    /// Returns the active [`LockInputPolicy`] for the compositor input router.
    #[must_use]
    pub const fn input_policy(&self) -> LockInputPolicy {
        if self.is_lock_active() {
            LockInputPolicy::SuppressToLockScreen
        } else {
            LockInputPolicy::AllowNormalShell
        }
    }

    /// Returns the Wayland lock owner ID if an external `ext-session-lock-v1` client holds the lock.
    #[must_use]
    pub const fn lock_owner_id(&self) -> Option<u64> {
        self.lock_owner_id
    }

    /// Returns the number of consecutive failed unlock attempts since the session was locked.
    #[must_use]
    pub const fn failed_attempts(&self) -> u32 {
        self.failed_attempts
    }

    /// Returns the most recent authentication error message, if any.
    #[must_use]
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Returns the number of characters currently entered in the lockscreen password buffer.
    #[must_use]
    pub fn password_len(&self) -> usize {
        self.password_buffer.chars().count()
    }

    /// Appends a character to the lockscreen password buffer while locked.
    pub fn push_password_char(&mut self, ch: char) {
        if self.is_lock_active() && !ch.is_control() {
            self.password_buffer.push(ch);
        }
    }

    /// Removes the last character from the lockscreen password buffer.
    pub fn pop_password_char(&mut self) {
        if self.is_lock_active() {
            self.password_buffer.pop();
        }
    }

    /// Begins a session lock (`Unlocked` -> `Locking`), rejecting duplicate lock requests.
    pub fn begin_lock(&mut self, owner_id: Option<u64>) -> Result<(), SessionLockError> {
        if self.is_lock_active() {
            return Err(SessionLockError::AlreadyLocked);
        }
        self.state = LockState::Locking;
        self.lock_owner_id = owner_id;
        self.failed_attempts = 0;
        self.last_error = None;
        self.password_buffer.clear();
        Ok(())
    }

    /// Completes the lock transition (`Locking` -> `Locked`) once a lock surface is committed.
    pub fn commit_lock_surface(&mut self) -> Result<(), SessionLockError> {
        if self.state != LockState::Locking {
            return Err(SessionLockError::InvalidStateTransition {
                from: self.state,
                action: "commit_lock_surface",
            });
        }
        self.state = LockState::Locked;
        Ok(())
    }

    /// Immediately locks the session (e.g., on idle timeout using the built-in lock screen).
    pub fn lock_on_idle(&mut self) {
        if self.state == LockState::Unlocked {
            self.state = LockState::Locked;
            self.lock_owner_id = None;
            self.failed_attempts = 0;
            self.last_error = None;
            self.password_buffer.clear();
        } else if self.state == LockState::Locking {
            self.state = LockState::Locked;
        }
    }

    /// Processes [`IdleEvent`]s for a designated lock timeout notification, transitioning
    /// the session to [`LockState::Locked`] when `lock_notification_id` idles.
    pub fn handle_idle_events(
        &mut self,
        events: &[IdleEvent],
        lock_notification_id: IdleNotificationId,
    ) -> bool {
        let should_lock = events
            .iter()
            .any(|event| matches!(event, IdleEvent::Idled { id } if *id == lock_notification_id));
        if should_lock {
            self.lock_on_idle();
        }
        should_lock
    }

    /// Verifies `password` for `username` using `verifier`.
    ///
    /// - Valid password (`Ok(true)`): unlocks the session (`Unlocked`), clears error/attempt state,
    ///   and returns `Ok(true)`.
    /// - Invalid password (`Ok(false)`): keeps the session `Locked`, increments `failed_attempts`,
    ///   records an error message, and returns `Ok(false)`.
    pub fn unlock_with_verifier(
        &mut self,
        verifier: &dyn PasswordVerifier,
        username: &str,
        password: &str,
    ) -> Result<bool, SessionLockError> {
        if !self.is_lock_active() {
            return Err(SessionLockError::NotLocked);
        }

        match verifier.verify(username, password) {
            Ok(true) => {
                self.state = LockState::Unlocked;
                self.lock_owner_id = None;
                self.failed_attempts = 0;
                self.last_error = None;
                self.password_buffer.clear();
                Ok(true)
            }
            Ok(false) => {
                self.state = LockState::Locked;
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.last_error = Some("Authentication failed. Please try again.".to_string());
                self.password_buffer.clear();
                Ok(false)
            }
            Err(err) => {
                self.state = LockState::Locked;
                self.failed_attempts = self.failed_attempts.saturating_add(1);
                self.last_error = Some(err.to_string());
                self.password_buffer.clear();
                Err(err)
            }
        }
    }

    /// Submits the internally buffered password for `username` and clears the buffer.
    pub fn submit_buffered_password(
        &mut self,
        verifier: &dyn PasswordVerifier,
        username: &str,
    ) -> Result<bool, SessionLockError> {
        let candidate = std::mem::take(&mut self.password_buffer);
        self.unlock_with_verifier(verifier, username, &candidate)
    }

    /// Unlocks the session unconditionally (e.g., when an `ext-session-lock-v1` client sends
    /// `unlock_and_destroy`).
    pub fn force_unlock(&mut self) {
        self.state = LockState::Unlocked;
        self.lock_owner_id = None;
        self.failed_attempts = 0;
        self.last_error = None;
        self.password_buffer.clear();
    }
}

/// Password verification backend for unlocking a locked session.
pub trait PasswordVerifier: Send + Sync {
    /// Verifies `password` for `username`, returning `Ok(true)` on match or `Ok(false)` on mismatch.
    fn verify(&self, username: &str, password: &str) -> Result<bool, SessionLockError>;
}

/// Production password verifier delegating to Linux `unix_chkpwd`.
#[derive(Debug, Clone)]
pub struct UnixChkpwdVerifier {
    binary_path: PathBuf,
}

impl Default for UnixChkpwdVerifier {
    fn default() -> Self {
        Self::new()
    }
}

impl UnixChkpwdVerifier {
    /// Creates a [`UnixChkpwdVerifier`] probing standard `unix_chkpwd` locations.
    #[must_use]
    pub fn new() -> Self {
        let candidates = ["/sbin/unix_chkpwd", "/usr/sbin/unix_chkpwd", "unix_chkpwd"];
        let binary_path = candidates
            .iter()
            .map(PathBuf::from)
            .find(|path| path.is_absolute() && path.exists())
            .unwrap_or_else(|| PathBuf::from("unix_chkpwd"));
        Self { binary_path }
    }

    /// Creates a [`UnixChkpwdVerifier`] using an explicit helper binary path.
    #[must_use]
    pub fn with_binary_path(binary_path: impl AsRef<Path>) -> Self {
        Self {
            binary_path: binary_path.as_ref().to_path_buf(),
        }
    }

    /// Returns the configured `unix_chkpwd` binary path.
    #[must_use]
    pub fn binary_path(&self) -> &Path {
        &self.binary_path
    }
}

impl PasswordVerifier for UnixChkpwdVerifier {
    fn verify(&self, username: &str, password: &str) -> Result<bool, SessionLockError> {
        if username.is_empty()
            || username.contains('\0')
            || username.contains('/')
            || username.chars().any(char::is_whitespace)
        {
            return Err(SessionLockError::InvalidUsername(username.to_string()));
        }

        let mut child = Command::new(&self.binary_path)
            .arg(username)
            .arg("nullok")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|err| {
                SessionLockError::VerifierUnavailable(format!(
                    "failed to spawn {}: {err}",
                    self.binary_path.display()
                ))
            })?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin.write_all(password.as_bytes()).map_err(|err| {
                SessionLockError::VerifierUnavailable(format!(
                    "failed to write password to unix_chkpwd stdin: {err}"
                ))
            })?;
            stdin.write_all(b"\0").map_err(|err| {
                SessionLockError::VerifierUnavailable(format!(
                    "failed to write terminator to unix_chkpwd stdin: {err}"
                ))
            })?;
        }

        let status = child.wait().map_err(|err| {
            SessionLockError::VerifierUnavailable(format!("failed waiting for unix_chkpwd: {err}"))
        })?;

        Ok(status.success())
    }
}

/// Deterministic in-memory [`PasswordVerifier`] for unit and integration tests.
#[derive(Debug, Clone)]
pub struct MockPasswordVerifier {
    expected_username: Option<String>,
    expected_password: String,
}

impl MockPasswordVerifier {
    /// Creates a [`MockPasswordVerifier`] accepting `expected_password` for any non-empty user.
    #[must_use]
    pub fn new(expected_password: impl Into<String>) -> Self {
        Self {
            expected_username: None,
            expected_password: expected_password.into(),
        }
    }

    /// Creates a [`MockPasswordVerifier`] requiring both `expected_username` and `expected_password`.
    #[must_use]
    pub fn with_credentials(
        expected_username: impl Into<String>,
        expected_password: impl Into<String>,
    ) -> Self {
        Self {
            expected_username: Some(expected_username.into()),
            expected_password: expected_password.into(),
        }
    }
}

impl PasswordVerifier for MockPasswordVerifier {
    fn verify(&self, username: &str, password: &str) -> Result<bool, SessionLockError> {
        if username.is_empty() {
            return Err(SessionLockError::InvalidUsername(
                "username cannot be empty".to_string(),
            ));
        }
        let user_ok = match &self.expected_username {
            Some(expected) => expected == username,
            None => true,
        };
        Ok(user_ok && password == self.expected_password)
    }
}

/// Offscreen rendered lock screen frame in premultiplied RGBA8 physical pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockScreenFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Renders the classic Krystal session lock dialog using [`VectorThemeRenderer`]
/// and [`TextEngine`] (`cosmic-text`), deriving all colors, metrics, and fonts from [`ThemeManifest`].
pub struct LockScreenRenderer {
    manifest: ThemeManifest,
    vector_renderer: VectorThemeRenderer,
    text_engine: TextEngine,
}

impl LockScreenRenderer {
    /// Creates a new [`LockScreenRenderer`] configured from `manifest`.
    #[must_use]
    pub fn new(manifest: ThemeManifest) -> Self {
        let vector_renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            vector_renderer,
            text_engine,
        }
    }

    /// Updates the active theme manifest and rebuilds the vector and text engines.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.manifest = manifest;
        self.vector_renderer = VectorThemeRenderer::new(self.manifest.clone());
        self.text_engine = TextEngine::from_manifest(&self.manifest);
    }

    /// Returns the active [`ThemeManifest`].
    #[must_use]
    pub const fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Renders a full-screen lock overlay with a centered classic Krystal unlock dialog.
    pub fn render_lock_screen(
        &mut self,
        physical_width: u32,
        physical_height: u32,
        scale: FractionalScale,
        username: &str,
        masked_password_len: usize,
        error_message: Option<&str>,
    ) -> Result<LockScreenFrame, SessionLockError> {
        if physical_width == 0 || physical_height == 0 {
            return Err(SessionLockError::Render(
                "lockscreen physical dimensions must be non-zero".to_string(),
            ));
        }

        let ctx = scale.to_render_context(physical_width, physical_height);
        let metrics = ScaledMetrics::from_manifest(&self.manifest, &ctx);

        // Backdrop using theme surface/shadow tokens (zero hardcoded colors).
        let backdrop_top = color_to_premul_rgba8(&self.manifest.colors.titlebar_inactive)?;
        let backdrop_bottom = color_to_premul_rgba8(&self.manifest.colors.shadow)?;
        let mut frame = vec![0u8; (physical_width * physical_height * 4) as usize];
        fill_vertical_gradient(
            &mut frame,
            physical_width,
            physical_height,
            backdrop_top,
            backdrop_bottom,
        );

        // Centered classic Krystal dialog dimensions scaled by physical `scale_factor`.
        let dialog_w = scale
            .scale_logical_size(DIALOG_LOGICAL_WIDTH)
            .min(physical_width.max(1));
        let dialog_h = scale
            .scale_logical_size(DIALOG_LOGICAL_HEIGHT)
            .min(physical_height.max(1));
        let dialog_x = (physical_width.saturating_sub(dialog_w) / 2) as i32;
        let dialog_y = (physical_height.saturating_sub(dialog_h) / 2) as i32;

        // 1. Outer dialog frame (`SemanticSurface::WindowFrame`).
        let frame_ctx = RenderContext::new(ctx.scale_factor, dialog_w, dialog_h);
        let frame_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &frame_ctx,
            SemanticSurface::WindowFrame { active: true },
            RenderRect {
                x: 0,
                y: 0,
                width: dialog_w,
                height: dialog_h,
            },
        )?;
        composite_premul_onto_premul(
            &mut frame,
            physical_width,
            physical_height,
            frame_pixmap.data(),
            frame_pixmap.width(),
            frame_pixmap.height(),
            dialog_x,
            dialog_y,
        );

        // 2. Dialog titlebar (`SemanticSurface::Titlebar`) + title text.
        let tb_h = (metrics.titlebar_height.round().max(16.0) as u32).min(dialog_h);
        let tb_ctx = RenderContext::new(ctx.scale_factor, dialog_w, tb_h);
        let tb_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &tb_ctx,
            SemanticSurface::Titlebar { active: true },
            RenderRect {
                x: 0,
                y: 0,
                width: dialog_w,
                height: tb_h,
            },
        )?;
        composite_premul_onto_premul(
            &mut frame,
            physical_width,
            physical_height,
            tb_pixmap.data(),
            tb_pixmap.width(),
            tb_pixmap.height(),
            dialog_x,
            dialog_y,
        );

        let text_rgba = color_to_straight_rgba8(&self.manifest.colors.text)?;
        let accent_rgba = color_to_straight_rgba8(&self.manifest.colors.accent)?;
        let pad = metrics.padding.round().max(4.0) as u32;

        let title_text = self.text_engine.rasterize_text(
            "Desktop Session Locked — Krystal",
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            text_rgba,
        );
        let title_y = dialog_y + ((tb_h.saturating_sub(title_text.height)) / 2) as i32;
        composite_straight_text_onto_premul_pixmap(
            &mut frame,
            physical_width,
            physical_height,
            &title_text.pixels,
            title_text.width,
            title_text.height,
            dialog_x + pad as i32,
            title_y,
            dialog_w.saturating_sub(pad * 2),
        );

        // 3. Inner dialog card (`SemanticSurface::Card`).
        let body_y = dialog_y + tb_h as i32;
        let body_h = dialog_h.saturating_sub(tb_h).max(1);
        let body_ctx = RenderContext::new(ctx.scale_factor, dialog_w, body_h);
        let card_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &body_ctx,
            SemanticSurface::Card,
            RenderRect {
                x: 0,
                y: 0,
                width: dialog_w,
                height: body_h,
            },
        )?;
        composite_premul_onto_premul(
            &mut frame,
            physical_width,
            physical_height,
            card_pixmap.data(),
            card_pixmap.width(),
            card_pixmap.height(),
            dialog_x,
            body_y,
        );

        // 4. User identity & password prompt via `TextEngine`.
        let content_x = dialog_x + pad as i32 * 2;
        let content_w = dialog_w.saturating_sub(pad * 4).max(1);
        let mut cursor_y = body_y + pad as i32 * 2;

        let heading_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.1);
        let user_line = format!("The current session is locked by {username}");
        let user_raster = self.text_engine.rasterize_text_with_style(
            &user_line,
            &heading_style,
            ctx.scale_factor,
            text_rgba,
        );
        composite_straight_text_onto_premul_pixmap(
            &mut frame,
            physical_width,
            physical_height,
            &user_raster.pixels,
            user_raster.width,
            user_raster.height,
            content_x,
            cursor_y,
            content_w,
        );
        cursor_y += user_raster.height as i32 + pad as i32;

        let prompt_raster = self.text_engine.rasterize_text(
            "Password:",
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            text_rgba,
        );
        composite_straight_text_onto_premul_pixmap(
            &mut frame,
            physical_width,
            physical_height,
            &prompt_raster.pixels,
            prompt_raster.width,
            prompt_raster.height,
            content_x,
            cursor_y,
            content_w,
        );
        cursor_y += prompt_raster.height as i32 + (pad / 2).max(2) as i32;

        // 5. Password input box (`SemanticSurface::Panel`) + masked bullet characters.
        let input_h = scale.scale_logical_size(28).max(18);
        let input_ctx = RenderContext::new(ctx.scale_factor, content_w, input_h);
        let input_pixmap = self.vector_renderer.render_surface_to_pixmap(
            &input_ctx,
            SemanticSurface::Panel,
            RenderRect {
                x: 0,
                y: 0,
                width: content_w,
                height: input_h,
            },
        )?;
        composite_premul_onto_premul(
            &mut frame,
            physical_width,
            physical_height,
            input_pixmap.data(),
            input_pixmap.width(),
            input_pixmap.height(),
            content_x,
            cursor_y,
        );

        if masked_password_len > 0 {
            let masked = "*".repeat(masked_password_len.min(32));
            let mono_style = TextStyle::from_manifest(&self.manifest).with_monospace(true);
            let masked_raster = self.text_engine.rasterize_text_with_style(
                &masked,
                &mono_style,
                ctx.scale_factor,
                text_rgba,
            );
            let text_y = cursor_y + ((input_h.saturating_sub(masked_raster.height)) / 2) as i32;
            composite_straight_text_onto_premul_pixmap(
                &mut frame,
                physical_width,
                physical_height,
                &masked_raster.pixels,
                masked_raster.width,
                masked_raster.height,
                content_x + pad as i32,
                text_y,
                content_w.saturating_sub(pad * 2),
            );
        }
        cursor_y += input_h as i32 + pad as i32;

        // 6. Optional authentication error message.
        if let Some(err_msg) = error_message {
            let err_raster = self.text_engine.rasterize_text(
                err_msg,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                accent_rgba,
            );
            composite_straight_text_onto_premul_pixmap(
                &mut frame,
                physical_width,
                physical_height,
                &err_raster.pixels,
                err_raster.width,
                err_raster.height,
                content_x,
                cursor_y,
                content_w,
            );
        }

        // 7. Classic "Unlock" & "Switch User" buttons at the bottom-right of the dialog.
        let btn_w = scale.scale_logical_size(104).min(content_w / 2);
        let btn_h = scale.scale_logical_size(30).max(20);
        let btn_y = dialog_y + dialog_h as i32 - pad as i32 * 2 - btn_h as i32;
        let unlock_x = dialog_x + dialog_w as i32 - pad as i32 * 2 - btn_w as i32;
        let switch_x = unlock_x - pad as i32 - btn_w as i32;

        self.draw_dialog_button(
            &mut frame,
            physical_width,
            physical_height,
            &ctx,
            switch_x,
            btn_y,
            btn_w,
            btn_h,
            "Switch User",
            false,
            text_rgba,
        )?;
        self.draw_dialog_button(
            &mut frame,
            physical_width,
            physical_height,
            &ctx,
            unlock_x,
            btn_y,
            btn_w,
            btn_h,
            "Unlock",
            true,
            text_rgba,
        )?;

        Ok(LockScreenFrame {
            width: physical_width,
            height: physical_height,
            rgba: frame,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_dialog_button(
        &mut self,
        dst_frame: &mut [u8],
        dst_w: u32,
        dst_h: u32,
        ctx: &RenderContext,
        btn_x: i32,
        btn_y: i32,
        btn_w: u32,
        btn_h: u32,
        label: &str,
        focused: bool,
        text_rgba: [u8; 4],
    ) -> Result<(), SessionLockError> {
        let btn_ctx = RenderContext::new(ctx.scale_factor, btn_w, btn_h);
        let btn_pixmap = self.vector_renderer.render_widget_to_pixmap(
            &btn_ctx,
            SemanticWidget::Button {
                label: label.to_string(),
                pressed: false,
                hovered: false,
                focused,
            },
            RenderRect {
                x: 0,
                y: 0,
                width: btn_w,
                height: btn_h,
            },
        )?;
        composite_premul_onto_premul(
            dst_frame,
            dst_w,
            dst_h,
            btn_pixmap.data(),
            btn_pixmap.width(),
            btn_pixmap.height(),
            btn_x,
            btn_y,
        );

        let label_raster = self.text_engine.rasterize_text(
            label,
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            text_rgba,
        );
        let text_x = btn_x + ((btn_w.saturating_sub(label_raster.width)) / 2) as i32;
        let text_y = btn_y + ((btn_h.saturating_sub(label_raster.height)) / 2) as i32;
        composite_straight_text_onto_premul_pixmap(
            dst_frame,
            dst_w,
            dst_h,
            &label_raster.pixels,
            label_raster.width,
            label_raster.height,
            text_x,
            text_y,
            btn_w,
        );
        Ok(())
    }
}

fn color_to_straight_rgba8(hex: &str) -> Result<[u8; 4], SessionLockError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.alpha() * 255.0).round().clamp(0.0, 255.0) as u8,
    ])
}

fn color_to_premul_rgba8(hex: &str) -> Result<[u8; 4], SessionLockError> {
    let c = parse_hex_color(hex)?;
    let a = c.alpha().clamp(0.0, 1.0);
    Ok([
        (c.red() * a * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.green() * a * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.blue() * a * 255.0).round().clamp(0.0, 255.0) as u8,
        (a * 255.0).round().clamp(0.0, 255.0) as u8,
    ])
}

fn fill_vertical_gradient(
    dst_premul: &mut [u8],
    width: u32,
    height: u32,
    top: [u8; 4],
    bottom: [u8; 4],
) {
    let h_denom = (height.saturating_sub(1)).max(1) as f32;
    for y in 0..height {
        let t = y as f32 / h_denom;
        let inv = 1.0 - t;
        let r = (f32::from(top[0]) * inv + f32::from(bottom[0]) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let g = (f32::from(top[1]) * inv + f32::from(bottom[1]) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let b = (f32::from(top[2]) * inv + f32::from(bottom[2]) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let a = (f32::from(top[3]) * inv + f32::from(bottom[3]) * t)
            .round()
            .clamp(0.0, 255.0) as u8;

        for x in 0..width {
            let idx = ((y * width + x) * 4) as usize;
            dst_premul[idx] = r;
            dst_premul[idx + 1] = g;
            dst_premul[idx + 2] = b;
            dst_premul[idx + 3] = a;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn composite_premul_onto_premul(
    dst_premul: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src_premul: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    for sy in 0..src_h {
        let py = dst_y + sy as i32;
        if py < 0 || py >= dst_h as i32 {
            continue;
        }
        for sx in 0..src_w {
            let px = dst_x + sx as i32;
            if px < 0 || px >= dst_w as i32 {
                continue;
            }
            let s_idx = ((sy * src_w + sx) * 4) as usize;
            let sa = src_premul[s_idx + 3];
            if sa == 0 {
                continue;
            }
            let d_idx = ((py as u32 * dst_w + px as u32) * 4) as usize;
            if sa == 255 {
                dst_premul[d_idx..d_idx + 4].copy_from_slice(&src_premul[s_idx..s_idx + 4]);
                continue;
            }
            let inv_a = 1.0 - (f32::from(sa) / 255.0);
            for ch in 0..4 {
                let blended =
                    f32::from(src_premul[s_idx + ch]) + f32::from(dst_premul[d_idx + ch]) * inv_a;
                dst_premul[d_idx + ch] = blended.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use theme_engine::ThemeLoader;

    use super::*;

    fn load_all_preset_manifests() -> Vec<(&'static str, ThemeManifest)> {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join("themes");
        let files = [
            "plastik.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
            "liquid-glass.toml",
        ];
        files
            .into_iter()
            .map(|name| {
                let path = dir.join(name);
                let manifest = ThemeLoader::load_from_file(&path)
                    .unwrap_or_else(|err| panic!("failed to load {}: {err}", path.display()));
                (name, manifest)
            })
            .collect()
    }

    #[test]
    fn idle_notifier_emits_idled_and_resumed_events() {
        let t0 = Instant::now();
        let mut notifier = IdleNotifier::new(t0);
        let short_id = notifier.register_notification(Duration::from_secs(5));
        let long_id = notifier.register_notification(Duration::from_secs(30));

        assert_eq!(notifier.notification_count(), 2);
        assert!(notifier.tick(t0 + Duration::from_secs(4), None).is_empty());

        let idled_at_5 = notifier.tick(t0 + Duration::from_secs(5), None);
        assert_eq!(idled_at_5, vec![IdleEvent::Idled { id: short_id }]);
        assert_eq!(notifier.is_idled(short_id), Some(true));
        assert_eq!(notifier.is_idled(long_id), Some(false));

        // Duplicate tick must not re-emit `Idled`.
        assert!(notifier.tick(t0 + Duration::from_secs(6), None).is_empty());

        let resumed = notifier.record_activity(t0 + Duration::from_secs(7));
        assert_eq!(resumed, vec![IdleEvent::Resumed { id: short_id }]);
        assert_eq!(notifier.is_idled(short_id), Some(false));

        // Timeout starts over from `t0 + 7s`.
        assert!(notifier.tick(t0 + Duration::from_secs(11), None).is_empty());
        assert_eq!(
            notifier.tick(t0 + Duration::from_secs(12), None),
            vec![IdleEvent::Idled { id: short_id }]
        );
    }

    #[test]
    fn idle_timeout_triggers_session_lock_transition() {
        let t0 = Instant::now();
        let mut notifier = IdleNotifier::new(t0);
        let lock_id = notifier.register_notification(Duration::from_secs(300));
        let mut lock_mgr = SessionLockManager::new();

        assert_eq!(lock_mgr.state(), LockState::Unlocked);
        assert!(!lock_mgr.should_suppress_normal_input());
        assert!(!lock_mgr.should_suppress_normal_rendering());
        assert_eq!(lock_mgr.input_policy(), LockInputPolicy::AllowNormalShell);

        // Before idle timeout, session remains unlocked.
        let early_events = notifier.tick(t0 + Duration::from_secs(299), None);
        assert!(!lock_mgr.handle_idle_events(&early_events, lock_id));
        assert_eq!(lock_mgr.state(), LockState::Unlocked);

        // Reaching idle timeout transitions session to `Locked` and suppresses shell I/O.
        let timeout_events = notifier.tick(t0 + Duration::from_secs(300), None);
        assert!(lock_mgr.handle_idle_events(&timeout_events, lock_id));
        assert_eq!(lock_mgr.state(), LockState::Locked);
        assert!(lock_mgr.is_locked());
        assert!(lock_mgr.should_suppress_normal_input());
        assert!(lock_mgr.should_suppress_normal_rendering());
        assert_eq!(
            lock_mgr.input_policy(),
            LockInputPolicy::SuppressToLockScreen
        );
    }

    #[test]
    fn idle_inhibit_tracker_prevents_lock_and_resumes_after_release() {
        use crate::protocols::IdleInhibitReason;

        let t0 = Instant::now();
        let mut notifier = IdleNotifier::new(t0);
        let lock_id = notifier.register_notification(Duration::from_secs(300));
        let mut lock_mgr = SessionLockManager::new();
        let mut inhibitor = IdleInhibitTracker::new();

        let video_token = inhibitor.acquire("video:mpv", IdleInhibitReason::VideoPlayback);
        assert!(inhibitor.is_inhibited());

        // Even well past the 300s timeout, active video inhibitor prevents locking.
        let inhibited_events = notifier.tick(t0 + Duration::from_secs(600), Some(&inhibitor));
        assert!(inhibited_events.is_empty());
        assert!(!lock_mgr.handle_idle_events(&inhibited_events, lock_id));
        assert_eq!(lock_mgr.state(), LockState::Unlocked);

        // Releasing the inhibitor resumes the countdown from t0 + 600s.
        assert!(inhibitor.release(video_token));
        assert!(!inhibitor.is_inhibited());

        // 299s after release (t0 + 899s): still unlocked.
        let pre_lock = notifier.tick(t0 + Duration::from_secs(899), Some(&inhibitor));
        assert!(pre_lock.is_empty());
        assert!(!lock_mgr.handle_idle_events(&pre_lock, lock_id));
        assert_eq!(lock_mgr.state(), LockState::Unlocked);

        // 300s after release (t0 + 900s): locks cleanly.
        let post_lock = notifier.tick(t0 + Duration::from_secs(900), Some(&inhibitor));
        assert_eq!(post_lock, vec![IdleEvent::Idled { id: lock_id }]);
        assert!(lock_mgr.handle_idle_events(&post_lock, lock_id));
        assert_eq!(lock_mgr.state(), LockState::Locked);
    }

    #[test]
    fn failed_password_keeps_session_locked_and_valid_password_unlocks() {
        let verifier = MockPasswordVerifier::with_credentials("pedryvo", "krystal-forever");
        let mut lock_mgr = SessionLockManager::new();

        lock_mgr.begin_lock(Some(42)).expect("begin lock");
        assert_eq!(lock_mgr.state(), LockState::Locking);
        assert!(lock_mgr.should_suppress_normal_input());
        assert!(lock_mgr.should_suppress_normal_rendering());

        // Duplicate lock attempt must be rejected.
        assert_eq!(
            lock_mgr.begin_lock(Some(99)),
            Err(SessionLockError::AlreadyLocked)
        );

        lock_mgr.commit_lock_surface().expect("commit lock surface");
        assert_eq!(lock_mgr.state(), LockState::Locked);

        // Failed password keeps session locked and records failure.
        let wrong = lock_mgr
            .unlock_with_verifier(&verifier, "pedryvo", "wrong-pass")
            .expect("verification call succeeds");
        assert!(!wrong);
        assert_eq!(lock_mgr.state(), LockState::Locked);
        assert_eq!(lock_mgr.failed_attempts(), 1);
        assert!(lock_mgr.last_error().is_some());
        assert!(lock_mgr.should_suppress_normal_input());

        // Buffered password submission with valid password unlocks the session.
        for ch in "krystal-forever".chars() {
            lock_mgr.push_password_char(ch);
        }
        assert_eq!(lock_mgr.password_len(), "krystal-forever".len());

        let unlocked = lock_mgr
            .submit_buffered_password(&verifier, "pedryvo")
            .expect("valid unlock call succeeds");
        assert!(unlocked);
        assert_eq!(lock_mgr.state(), LockState::Unlocked);
        assert_eq!(lock_mgr.failed_attempts(), 0);
        assert_eq!(lock_mgr.last_error(), None);
        assert_eq!(lock_mgr.password_len(), 0);
        assert!(!lock_mgr.should_suppress_normal_input());
        assert!(!lock_mgr.should_suppress_normal_rendering());
    }

    #[test]
    fn offscreen_lockscreen_renders_across_all_four_presets() {
        let presets = load_all_preset_manifests();
        assert!(presets.len() >= 4, "expected at least 4 theme presets");

        let scale_1x = FractionalScale::from_f32(1.0);
        let scale_15x = FractionalScale::from_f32(1.5);
        let mut rendered_buffers = Vec::new();

        for (file_name, manifest) in presets {
            let mut renderer = LockScreenRenderer::new(manifest);

            let frame_1x = renderer
                .render_lock_screen(
                    800,
                    600,
                    scale_1x,
                    "pedryvo",
                    8,
                    Some("Authentication failed. Please try again."),
                )
                .unwrap_or_else(|err| panic!("1x lockscreen render failed for {file_name}: {err}"));

            assert_eq!(frame_1x.width, 800);
            assert_eq!(frame_1x.height, 600);
            assert_eq!(frame_1x.rgba.len(), 800 * 600 * 4);
            assert!(
                frame_1x.rgba.chunks_exact(4).any(|px| px[3] > 0),
                "1x lockscreen should contain visible pixels for {file_name}"
            );

            let frame_15x = renderer
                .render_lock_screen(1200, 900, scale_15x, "pedryvo", 4, None)
                .unwrap_or_else(|err| {
                    panic!("1.5x lockscreen render failed for {file_name}: {err}")
                });

            assert_eq!(frame_15x.width, 1200);
            assert_eq!(frame_15x.height, 900);
            assert_eq!(frame_15x.rgba.len(), 1200 * 900 * 4);
            assert!(
                frame_15x.rgba.chunks_exact(4).any(|px| px[3] > 0),
                "1.5x lockscreen should contain visible pixels for {file_name}"
            );

            rendered_buffers.push((file_name, frame_1x.rgba));
        }

        // Verify each preset produces a distinct themed lockscreen frame.
        for i in 0..rendered_buffers.len() {
            for j in (i + 1)..rendered_buffers.len() {
                assert_ne!(
                    rendered_buffers[i].1, rendered_buffers[j].1,
                    "presets {} and {} should render distinct lockscreens",
                    rendered_buffers[i].0, rendered_buffers[j].0
                );
            }
        }
    }
}
