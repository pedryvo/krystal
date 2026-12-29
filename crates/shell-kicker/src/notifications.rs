//! Desktop Notification daemon (`org.freedesktop.Notifications`), queue/DND
//! state manager (`NotificationCenter`), and classic Krystal passive popup
//! toast renderer (`NotificationToastRenderer`).

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use krystal_protocol::{NotificationSignal, NotificationUrgency};
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    IconCache, RasterizedText, RenderContext, RenderRect, SemanticSurface, SemanticWidget,
    TextEngine, ThemeManifest, ThemeRenderer, VectorThemeRenderer,
};
use tiny_skia::{Color, Paint, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Transform};
use tokio::sync::{RwLock, broadcast};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::OwnedValue;
use zbus::{Connection, fdo, interface};

use crate::panel::load_theme_manifest;

/// Well-known D-Bus bus name for the Freedesktop Notifications specification.
pub const NOTIFICATIONS_BUS_NAME: &str = "org.freedesktop.Notifications";
/// Standard D-Bus object path for the Freedesktop Notifications specification.
pub const NOTIFICATIONS_OBJECT_PATH: &str = "/org/freedesktop/Notifications";
/// Default toast expiration timeout in milliseconds for `Normal` urgency.
pub const DEFAULT_NOTIFICATION_TIMEOUT_MS: u32 = 5_000;
/// Maximum number of archived notifications retained in history.
pub const DEFAULT_MAX_HISTORY: usize = 100;
/// Maximum number of simultaneously visible popup toasts.
pub const DEFAULT_MAX_VISIBLE_TOASTS: usize = 4;

/// Type alias matching the `org.krystal.ShellKicker1.NotificationPosted` signal payload.
pub type NotificationPostedSignal = NotificationSignal;

/// Reason code emitted in `org.freedesktop.Notifications.NotificationClosed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum CloseReason {
    /// The notification expired due to its timeout.
    Expired = 1,
    /// The notification was dismissed by the user.
    Dismissed = 2,
    /// The notification was closed by a `CloseNotification` D-Bus call.
    ClosedByCall = 3,
    /// Undefined/reserved reason.
    Undefined = 4,
}

impl From<CloseReason> for u32 {
    fn from(reason: CloseReason) -> Self {
        reason as u32
    }
}

/// Errors produced by [`NotificationCenter`] operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyError {
    /// Referenced notification ID was not found in the active queue.
    NotFound(u32),
    /// Referenced action key does not exist on the target notification.
    UnknownAction { id: u32, action_key: String },
}

impl fmt::Display for NotifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(id) => write!(f, "notification {id} not found"),
            Self::UnknownAction { id, action_key } => {
                write!(f, "action '{action_key}' not found on notification {id}")
            }
        }
    }
}

impl std::error::Error for NotifyError {}

/// Interactive action button attached to a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationAction {
    pub key: String,
    pub label: String,
}

/// Active or archived desktop notification record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub id: u32,
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<NotificationAction>,
    pub urgency: NotificationUrgency,
    pub timeout_ms: Option<u32>,
    pub resident: bool,
    pub transient: bool,
    pub category: Option<String>,
    pub desktop_entry: Option<String>,
    pub created_at: Instant,
    pub expires_at: Option<Instant>,
}

impl Notification {
    /// Converts this notification into the typed `org.krystal.ShellKicker1.NotificationPosted` payload.
    #[must_use]
    pub fn to_posted_signal(&self) -> NotificationPostedSignal {
        NotificationPostedSignal {
            id: u64::from(self.id),
            app_name: self.app_name.clone(),
            summary: self.summary.clone(),
            body: self.body.clone(),
            urgency: self.urgency,
            timeout_ms: self.timeout_ms,
        }
    }

    /// Returns `true` if the notification has expired at `now`.
    #[must_use]
    pub fn is_expired_at(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|deadline| now >= deadline)
    }
}

/// Input parameters for posting a notification into [`NotificationCenter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotifyRequest {
    pub app_name: String,
    pub replaces_id: u32,
    pub app_icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<String>,
    pub urgency: NotificationUrgency,
    /// Per `org.freedesktop.Notifications`: `< 0` = server default, `0` = never expires, `> 0` = ms.
    pub expire_timeout: i32,
    pub resident: bool,
    pub transient: bool,
    pub category: Option<String>,
    pub desktop_entry: Option<String>,
}

impl Default for NotifyRequest {
    fn default() -> Self {
        Self {
            app_name: String::new(),
            replaces_id: 0,
            app_icon: String::new(),
            summary: String::new(),
            body: String::new(),
            actions: Vec::new(),
            urgency: NotificationUrgency::Normal,
            expire_timeout: -1,
            resident: false,
            transient: false,
            category: None,
            desktop_entry: None,
        }
    }
}

impl NotifyRequest {
    /// Parses a [`NotifyRequest`] from raw `org.freedesktop.Notifications.Notify` D-Bus arguments.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub fn from_dbus(
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: &HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> Self {
        let urgency = parse_urgency_hint(hints);
        let resident = parse_bool_hint(hints, "resident");
        let transient = parse_bool_hint(hints, "transient");
        let category = parse_string_hint(hints, "category");
        let desktop_entry = parse_string_hint(hints, "desktop-entry");

        Self {
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            urgency,
            expire_timeout,
            resident,
            transient,
            category,
            desktop_entry,
        }
    }
}

/// Manages active notifications, expiration, Do-Not-Disturb state, and signal emission.
pub struct NotificationCenter {
    next_id: u32,
    active: Vec<Notification>,
    history: VecDeque<Notification>,
    do_not_disturb: bool,
    default_timeout_ms: u32,
    max_history: usize,
    max_visible_toasts: usize,
    posted_tx: broadcast::Sender<NotificationPostedSignal>,
}

impl Default for NotificationCenter {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationCenter {
    /// Creates a new [`NotificationCenter`] with default timeout and capacity settings.
    #[must_use]
    pub fn new() -> Self {
        let (posted_tx, _) = broadcast::channel(64);
        Self {
            next_id: 1,
            active: Vec::new(),
            history: VecDeque::new(),
            do_not_disturb: false,
            default_timeout_ms: DEFAULT_NOTIFICATION_TIMEOUT_MS,
            max_history: DEFAULT_MAX_HISTORY,
            max_visible_toasts: DEFAULT_MAX_VISIBLE_TOASTS,
            posted_tx,
        }
    }

    /// Overrides the default server expiration timeout (in milliseconds) for `Normal` notifications.
    #[must_use]
    pub fn with_default_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.default_timeout_ms = timeout_ms.max(500);
        self
    }

    /// Subscribes to `krystal_protocol::NotificationSignal` (`NotificationPosted`) events.
    #[must_use]
    pub fn subscribe_posted(&self) -> broadcast::Receiver<NotificationPostedSignal> {
        self.posted_tx.subscribe()
    }

    /// Returns whether Do-Not-Disturb mode is currently enabled.
    #[must_use]
    pub fn is_do_not_disturb(&self) -> bool {
        self.do_not_disturb
    }

    /// Enables or disables Do-Not-Disturb mode.
    pub fn set_do_not_disturb(&mut self, enabled: bool) {
        self.do_not_disturb = enabled;
    }

    /// Toggles Do-Not-Disturb mode and returns the new state.
    pub fn toggle_do_not_disturb(&mut self) -> bool {
        self.do_not_disturb = !self.do_not_disturb;
        self.do_not_disturb
    }

    /// Posts a notification using `Instant::now()`, returning its assigned ID and `NotificationPosted` signal.
    pub fn notify(&mut self, req: NotifyRequest) -> (u32, NotificationPostedSignal) {
        self.notify_at(req, Instant::now())
    }

    /// Posts a notification at an explicit `now` timestamp (deterministic for testing).
    pub fn notify_at(
        &mut self,
        req: NotifyRequest,
        now: Instant,
    ) -> (u32, NotificationPostedSignal) {
        let existing_idx = if req.replaces_id > 0 {
            self.active.iter().position(|n| n.id == req.replaces_id)
        } else {
            None
        };

        let id = if existing_idx.is_some() {
            req.replaces_id
        } else {
            self.allocate_id()
        };

        let timeout_ms =
            resolve_timeout_ms(req.urgency, req.expire_timeout, self.default_timeout_ms);
        let expires_at = timeout_ms.map(|ms| now + Duration::from_millis(u64::from(ms)));

        let notification = Notification {
            id,
            app_name: req.app_name,
            replaces_id: req.replaces_id,
            app_icon: req.app_icon,
            summary: req.summary,
            body: req.body,
            actions: parse_actions(&req.actions),
            urgency: req.urgency,
            timeout_ms,
            resident: req.resident,
            transient: req.transient,
            category: req.category,
            desktop_entry: req.desktop_entry,
            created_at: now,
            expires_at,
        };

        let signal = notification.to_posted_signal();

        if let Some(idx) = existing_idx {
            self.active[idx] = notification;
        } else {
            self.active.push(notification);
        }

        let _ = self.posted_tx.send(signal.clone());
        (id, signal)
    }

    /// Closes an active notification by `id`, returning it if it was active.
    pub fn close_notification(&mut self, id: u32, _reason: CloseReason) -> Option<Notification> {
        let idx = self.active.iter().position(|n| n.id == id)?;
        let removed = self.active.remove(idx);
        self.archive_if_not_transient(removed.clone());
        Some(removed)
    }

    /// Expires all active notifications whose deadline has passed at `now`, returning their IDs.
    pub fn expire_due(&mut self, now: Instant) -> Vec<u32> {
        let mut expired_ids = Vec::new();
        let mut remaining = Vec::with_capacity(self.active.len());

        for notif in std::mem::take(&mut self.active) {
            if notif.is_expired_at(now) {
                expired_ids.push(notif.id);
                self.archive_if_not_transient(notif);
            } else {
                remaining.push(notif);
            }
        }

        self.active = remaining;
        expired_ids
    }

    /// Invokes an action key on an active notification.
    ///
    /// Returns `(id, action_key, closed_by_invocation)` where `closed_by_invocation` is `true`
    /// for non-resident notifications.
    pub fn invoke_action(
        &mut self,
        id: u32,
        action_key: &str,
    ) -> Result<(u32, String, bool), NotifyError> {
        let idx = self
            .active
            .iter()
            .position(|n| n.id == id)
            .ok_or(NotifyError::NotFound(id))?;

        let has_action = self.active[idx].actions.iter().any(|a| a.key == action_key);
        if !has_action {
            return Err(NotifyError::UnknownAction {
                id,
                action_key: action_key.to_string(),
            });
        }

        let should_close = !self.active[idx].resident;
        if should_close {
            let removed = self.active.remove(idx);
            self.archive_if_not_transient(removed);
        }

        Ok((id, action_key.to_string(), should_close))
    }

    /// Returns all currently active notifications in queue order.
    #[must_use]
    pub fn active_notifications(&self) -> &[Notification] {
        &self.active
    }

    /// Returns popup toasts currently visible to the user (empty when Do-Not-Disturb is active).
    #[must_use]
    pub fn visible_toasts(&self) -> Vec<&Notification> {
        if self.do_not_disturb {
            return Vec::new();
        }
        self.active
            .iter()
            .rev()
            .take(self.max_visible_toasts)
            .collect()
    }

    /// Looks up an active notification by `id`.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Notification> {
        self.active.iter().find(|n| n.id == id)
    }

    /// Returns archived notifications (most recent last).
    #[must_use]
    pub fn history(&self) -> &VecDeque<Notification> {
        &self.history
    }

    /// Number of active notifications in the queue.
    #[must_use]
    pub fn len(&self) -> usize {
        self.active.len()
    }

    /// Returns `true` if there are no active notifications.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.active.is_empty()
    }

    fn allocate_id(&mut self) -> u32 {
        loop {
            let candidate = self.next_id;
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if !self.active.iter().any(|n| n.id == candidate) {
                return candidate;
            }
        }
    }

    fn archive_if_not_transient(&mut self, notif: Notification) {
        if notif.transient {
            return;
        }
        if self.history.len() >= self.max_history {
            self.history.pop_front();
        }
        self.history.push_back(notif);
    }
}

/// D-Bus `org.freedesktop.Notifications` service backed by [`NotificationCenter`].
pub struct NotificationsDaemon {
    center: Arc<RwLock<NotificationCenter>>,
}

impl NotificationsDaemon {
    /// Creates a new [`NotificationsDaemon`] sharing `center`.
    #[must_use]
    pub fn new(center: Arc<RwLock<NotificationCenter>>) -> Self {
        Self { center }
    }

    /// Returns a reference to the underlying [`NotificationCenter`].
    #[must_use]
    pub fn center(&self) -> &Arc<RwLock<NotificationCenter>> {
        &self.center
    }

    /// Expires due notifications at `now` and emits `NotificationClosed(id, 1)` for each.
    pub async fn expire_due_and_emit(
        &self,
        now: Instant,
        emitter: &SignalEmitter<'_>,
    ) -> zbus::Result<Vec<u32>> {
        let expired = {
            let mut center = self.center.write().await;
            center.expire_due(now)
        };
        for &id in &expired {
            Self::notification_closed(emitter, id, CloseReason::Expired.into()).await?;
        }
        Ok(expired)
    }

    /// Invokes an action on notification `id` and emits `ActionInvoked` (and `NotificationClosed` if non-resident).
    pub async fn invoke_action_and_emit(
        &self,
        id: u32,
        action_key: &str,
        emitter: &SignalEmitter<'_>,
    ) -> Result<(), NotifyError> {
        let (id, key, closed) = {
            let mut center = self.center.write().await;
            center.invoke_action(id, action_key)?
        };
        let _ = Self::action_invoked(emitter, id, &key).await;
        if closed {
            let _ = Self::notification_closed(emitter, id, CloseReason::Dismissed.into()).await;
        }
        Ok(())
    }
}

#[interface(name = "org.freedesktop.Notifications")]
impl NotificationsDaemon {
    /// Returns the list of optional capabilities supported by this notification server.
    async fn get_capabilities(&self) -> Vec<String> {
        vec![
            "actions".to_string(),
            "action-icons".to_string(),
            "body".to_string(),
            "body-markup".to_string(),
            "icon-static".to_string(),
            "persistence".to_string(),
        ]
    }

    /// Sends a notification to the notification server and returns its assigned ID.
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> fdo::Result<u32> {
        let req = NotifyRequest::from_dbus(
            app_name,
            replaces_id,
            app_icon,
            summary,
            body,
            actions,
            &hints,
            expire_timeout,
        );
        let mut center = self.center.write().await;
        let (id, _signal) = center.notify(req);
        Ok(id)
    }

    /// Causes a notification to be forcefully closed and removed from the user's view.
    async fn close_notification(
        &self,
        id: u32,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let removed = {
            let mut center = self.center.write().await;
            center.close_notification(id, CloseReason::ClosedByCall)
        };
        if removed.is_some() {
            Self::notification_closed(&emitter, id, CloseReason::ClosedByCall.into()).await?;
        }
        Ok(())
    }

    /// Returns `(name, vendor, version, spec_version)` identifying this server.
    async fn get_server_information(&self) -> (String, String, String, String) {
        (
            "krystal-notify-daemon".to_string(),
            "krystal".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }

    /// Emitted when a notification is closed (expired, dismissed, or closed via D-Bus).
    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    /// Emitted when the user invokes one of the notification's action buttons.
    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

/// Registers [`NotificationsDaemon`] at `/org/freedesktop/Notifications` and claims `org.freedesktop.Notifications`.
pub async fn serve_notifications_daemon(
    connection: &Connection,
    center: Arc<RwLock<NotificationCenter>>,
) -> zbus::Result<()> {
    let daemon = NotificationsDaemon::new(center);
    connection
        .object_server()
        .at(NOTIFICATIONS_OBJECT_PATH, daemon)
        .await?;
    connection.request_name(NOTIFICATIONS_BUS_NAME).await?;
    Ok(())
}

/// Renders classic Krystal passive popup toasts using `VectorThemeRenderer`, `TextEngine`, and `IconCache`.
pub struct NotificationToastRenderer {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    icon_cache: IconCache,
    scale_factor: f32,
}

impl NotificationToastRenderer {
    /// Creates a new [`NotificationToastRenderer`] from an active [`ThemeManifest`] and `scale_factor`.
    #[must_use]
    pub fn new(manifest: ThemeManifest, scale_factor: f32) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let icon_cache = IconCache::new();
        Self {
            manifest,
            renderer,
            text_engine,
            icon_cache,
            scale_factor: sanitize_scale(scale_factor),
        }
    }

    /// Loads a theme TOML preset from disk and constructs a [`NotificationToastRenderer`].
    pub fn from_theme_path(path: impl AsRef<Path>, scale_factor: f32) -> Result<Self> {
        let manifest = load_theme_manifest(path.as_ref())?;
        Ok(Self::new(manifest, scale_factor))
    }

    /// Hot-reloads the active theme manifest for toast rendering.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.renderer = VectorThemeRenderer::new(manifest.clone());
        self.text_engine = TextEngine::from_manifest(&manifest);
        self.manifest = manifest;
    }

    /// Updates the physical display scale factor.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        self.scale_factor = sanitize_scale(scale_factor);
    }

    /// Returns the active [`ThemeManifest`].
    #[must_use]
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Computes physical `(width, height)` for a passive popup toast of `notification`.
    #[must_use]
    pub fn toast_size_physical(&self, notification: &Notification) -> (u32, u32) {
        let probe = RenderContext::new(self.scale_factor, 1, 1);
        let metrics = self.renderer.scaled_metrics(&probe);
        let pad = metrics.padding.round().max(2.0) as u32;
        let width = (metrics.base_font_px * 26.0 + metrics.padding * 4.0)
            .round()
            .max(metrics.icon_large * 6.0) as u32;

        let header_h = metrics.titlebar_height.round().max(16.0) as u32;
        let text_lines_h = if notification.body.is_empty() {
            (metrics.base_font_px * 1.6).round() as u32
        } else {
            (metrics.base_font_px * 3.4).round() as u32
        };
        let body_h = (metrics.icon_large.round() as u32)
            .max(text_lines_h)
            .saturating_add(pad * 2);
        let actions_h = if notification.actions.is_empty() {
            0
        } else {
            (metrics.base_font_px * 1.8 + metrics.padding)
                .round()
                .max(18.0) as u32
                + pad
        };

        let height = header_h + body_h + actions_h + pad;
        (width.max(1), height.max(1))
    }

    /// Renders a single classic Krystal passive popup toast into an offscreen `tiny_skia::Pixmap`.
    pub fn render_toast(&mut self, notification: &Notification) -> Result<Pixmap> {
        let (width, height) = self.toast_size_physical(notification);
        let ctx = RenderContext::new(self.scale_factor, width, height);
        let metrics = self.renderer.scaled_metrics(&ctx);
        let pad = metrics.padding.round().max(2.0) as u32;
        let text_rgba = parse_hex_rgba(&self.manifest.colors.text)?;
        let header_text_rgba = parse_hex_rgba(&self.manifest.colors.highlight)?;

        let total_bounds = RenderRect {
            x: 0,
            y: 0,
            width,
            height,
        };
        let mut pixmap = self
            .renderer
            .render_surface_to_pixmap(&ctx, SemanticSurface::Tooltip, total_bounds)
            .context("failed to render notification toast background")?;

        // Classic Krystal passive popup titlebar strip
        let header_h = metrics.titlebar_height.round().max(16.0) as u32;
        let header_bounds = RenderRect {
            x: 0,
            y: 0,
            width,
            height: header_h.min(height),
        };
        let header_pixmap = self
            .renderer
            .render_surface_to_pixmap(
                &ctx,
                SemanticSurface::Titlebar {
                    active: notification.urgency != NotificationUrgency::Low,
                },
                header_bounds,
            )
            .context("failed to render notification toast header")?;
        composite_pixmap(&mut pixmap, &header_pixmap, 0, 0);

        // Urgency accent stripe along the left edge using theme color tokens only
        let stripe_w = metrics.border_width.max(2.0) * 2.0;
        let urgency_hex = match notification.urgency {
            NotificationUrgency::Low => &self.manifest.colors.border,
            NotificationUrgency::Normal => &self.manifest.colors.accent,
            NotificationUrgency::Critical => &self.manifest.colors.titlebar_active,
        };
        let urgency_color = parse_hex_color(urgency_hex)
            .context("failed to parse urgency color from theme manifest")?;
        fill_rect(
            &mut pixmap,
            0.0,
            0.0,
            stripe_w,
            height as f32,
            urgency_color,
        );

        // Header label (app_name)
        let header_title = if notification.app_name.is_empty() {
            "Notification"
        } else {
            notification.app_name.as_str()
        };
        let header_raster = self.text_engine.rasterize_text(
            header_title,
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            header_text_rgba,
        );
        let header_text_x = (stripe_w.round() as i32) + pad as i32;
        let header_text_y = ((header_h as i32 - header_raster.height as i32) / 2).max(0);
        composite_raster_text(&mut pixmap, &header_raster, header_text_x, header_text_y);

        // App / notification icon via IconCache
        let logical_icon_size = self.manifest.metrics.icon_sizes.large.round().max(16.0) as u32;
        let icon_name = if notification.app_icon.is_empty() {
            if notification.app_name.is_empty() {
                "dialog-information"
            } else {
                notification.app_name.as_str()
            }
        } else {
            notification.app_icon.as_str()
        };
        let icon_x = (stripe_w.round() as i32) + pad as i32;
        let icon_y = header_h as i32 + pad as i32;
        if let Ok(icon_pixmap) =
            self.icon_cache
                .get_or_load_icon(icon_name, logical_icon_size, ctx.scale_factor)
        {
            composite_pixmap(&mut pixmap, &icon_pixmap, icon_x, icon_y);
        }

        // Summary + body text
        let text_x = icon_x + metrics.icon_large.round() as i32 + pad as i32;
        let summary_raster = self.text_engine.rasterize_text(
            &notification.summary,
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            text_rgba,
        );
        composite_raster_text(&mut pixmap, &summary_raster, text_x, icon_y);

        if !notification.body.is_empty() {
            let body_y = icon_y + summary_raster.height.max(1) as i32 + (pad / 2) as i32;
            let body_raster = self.text_engine.rasterize_text(
                &notification.body,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_raster_text(&mut pixmap, &body_raster, text_x, body_y);
        }

        // Action buttons
        if !notification.actions.is_empty() {
            let btn_h = (metrics.base_font_px * 1.8 + metrics.padding)
                .round()
                .max(18.0) as u32;
            let btn_y = height.saturating_sub(btn_h + pad) as i32;
            let mut btn_x = text_x;
            let max_x = width.saturating_sub(pad) as i32;

            for action in &notification.actions {
                let label_raster = self.text_engine.rasterize_text(
                    &action.label,
                    ctx.scale_factor,
                    self.manifest.text.hinting_mode,
                    text_rgba,
                );
                let btn_w = (label_raster.width + pad * 2).max(btn_h);
                if btn_x + btn_w as i32 > max_x {
                    break;
                }
                let btn_bounds = RenderRect {
                    x: btn_x,
                    y: btn_y,
                    width: btn_w,
                    height: btn_h,
                };
                let btn_pixmap = self
                    .renderer
                    .render_widget_to_pixmap(
                        &ctx,
                        SemanticWidget::Button {
                            label: action.label.clone(),
                            pressed: false,
                            hovered: false,
                            focused: false,
                        },
                        btn_bounds,
                    )
                    .context("failed to render notification action button")?;
                composite_pixmap(&mut pixmap, &btn_pixmap, btn_bounds.x, btn_bounds.y);
                let label_x =
                    btn_bounds.x + ((btn_bounds.width as i32 - label_raster.width as i32) / 2);
                let label_y =
                    btn_bounds.y + ((btn_bounds.height as i32 - label_raster.height as i32) / 2);
                composite_raster_text(&mut pixmap, &label_raster, label_x, label_y);
                btn_x += btn_w as i32 + pad as i32;
            }
        }

        Ok(pixmap)
    }

    /// Renders a vertical stack of visible notification toasts into a single `Pixmap`.
    /// Returns `Ok(None)` if `notifications` is empty (e.g. when Do-Not-Disturb is active).
    pub fn render_toast_stack(
        &mut self,
        notifications: &[&Notification],
    ) -> Result<Option<Pixmap>> {
        if notifications.is_empty() {
            return Ok(None);
        }

        let probe = RenderContext::new(self.scale_factor, 1, 1);
        let gap = self
            .renderer
            .scaled_metrics(&probe)
            .padding
            .round()
            .max(4.0) as u32;

        let mut rendered = Vec::with_capacity(notifications.len());
        let mut max_w = 0_u32;
        let mut total_h = 0_u32;

        for (idx, notif) in notifications.iter().enumerate() {
            let toast = self.render_toast(notif)?;
            max_w = max_w.max(toast.width());
            total_h = total_h.saturating_add(toast.height());
            if idx > 0 {
                total_h = total_h.saturating_add(gap);
            }
            rendered.push(toast);
        }

        let mut stack = Pixmap::new(max_w.max(1), total_h.max(1))
            .context("failed to allocate notification stack pixmap")?;
        let mut y = 0_i32;
        for toast in &rendered {
            composite_pixmap(&mut stack, toast, 0, y);
            y += toast.height() as i32 + gap as i32;
        }
        Ok(Some(stack))
    }
}

fn sanitize_scale(scale_factor: f32) -> f32 {
    if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    }
}

fn parse_actions(raw: &[String]) -> Vec<NotificationAction> {
    raw.as_chunks::<2>()
        .0
        .iter()
        .map(|pair| NotificationAction {
            key: pair[0].clone(),
            label: pair[1].clone(),
        })
        .collect()
}

fn parse_urgency_hint(hints: &HashMap<String, OwnedValue>) -> NotificationUrgency {
    let Some(val) = hints.get("urgency") else {
        return NotificationUrgency::Normal;
    };
    let level = val
        .downcast_ref::<u8>()
        .ok()
        .map(i64::from)
        .or_else(|| val.downcast_ref::<i32>().ok().map(i64::from))
        .or_else(|| val.downcast_ref::<u32>().ok().map(i64::from))
        .or_else(|| val.downcast_ref::<i16>().ok().map(i64::from))
        .or_else(|| val.downcast_ref::<u16>().ok().map(i64::from))
        .unwrap_or(1);

    match level {
        0 => NotificationUrgency::Low,
        2 => NotificationUrgency::Critical,
        _ => NotificationUrgency::Normal,
    }
}

fn parse_bool_hint(hints: &HashMap<String, OwnedValue>, key: &str) -> bool {
    hints
        .get(key)
        .and_then(|v| v.downcast_ref::<bool>().ok())
        .unwrap_or(false)
}

fn parse_string_hint(hints: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
    hints
        .get(key)
        .and_then(|v| v.downcast_ref::<String>().ok())
        .map(|s| s.to_string())
}

fn resolve_timeout_ms(
    urgency: NotificationUrgency,
    expire_timeout: i32,
    default_timeout_ms: u32,
) -> Option<u32> {
    if expire_timeout == 0 {
        return None;
    }
    if expire_timeout > 0 {
        return Some(expire_timeout as u32);
    }
    match urgency {
        NotificationUrgency::Low => Some((default_timeout_ms / 2).max(1_500)),
        NotificationUrgency::Normal => Some(default_timeout_ms),
        NotificationUrgency::Critical => None,
    }
}

fn parse_hex_rgba(hex: &str) -> Result<[u8; 4]> {
    let color = parse_hex_color(hex)
        .with_context(|| format!("invalid hex color token '{hex}' in theme manifest"))?;
    Ok([
        (color.red() * 255.0).round() as u8,
        (color.green() * 255.0).round() as u8,
        (color.blue() * 255.0).round() as u8,
        (color.alpha() * 255.0).round() as u8,
    ])
}

fn fill_rect(dst: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    if let Some(rect) = Rect::from_xywh(x, y, w, h) {
        let mut paint = Paint::default();
        paint.set_color(color);
        dst.fill_rect(rect, &paint, Transform::identity(), None);
    }
}

fn composite_pixmap(dst: &mut Pixmap, src: &Pixmap, x: i32, y: i32) {
    dst.draw_pixmap(
        x,
        y,
        src.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

fn composite_raster_text(dst: &mut Pixmap, raster: &RasterizedText, x: i32, y: i32) {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return;
    }
    let Some(mut text_pixmap) = Pixmap::new(raster.width, raster.height) else {
        return;
    };
    for (dst_px, rgba) in text_pixmap
        .pixels_mut()
        .iter_mut()
        .zip(raster.pixels.as_chunks::<4>().0.iter())
    {
        let a = rgba[3];
        let premul_r = ((u16::from(rgba[0]) * u16::from(a)) / 255) as u8;
        let premul_g = ((u16::from(rgba[1]) * u16::from(a)) / 255) as u8;
        let premul_b = ((u16::from(rgba[2]) * u16::from(a)) / 255) as u8;
        if let Some(premul) = PremultipliedColorU8::from_rgba(premul_r, premul_g, premul_b, a) {
            *dst_px = premul;
        }
    }
    composite_pixmap(dst, &text_pixmap, x, y);
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn workspace_themes_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("themes")
    }

    #[test]
    fn notify_queue_replace_expiration_and_close() {
        let mut center = NotificationCenter::new().with_default_timeout_ms(4_000);
        let mut rx = center.subscribe_posted();
        let t0 = Instant::now();

        let (id1, sig1) = center.notify_at(
            NotifyRequest {
                app_name: "Konqueror".to_string(),
                app_icon: "konqueror".to_string(),
                summary: "Download Complete".to_string(),
                body: "kde-3.5.10.tar.bz2 finished".to_string(),
                urgency: NotificationUrgency::Normal,
                expire_timeout: -1,
                ..Default::default()
            },
            t0,
        );
        assert_eq!(id1, 1);
        assert_eq!(sig1.id, 1);
        assert_eq!(sig1.timeout_ms, Some(4_000));
        assert_eq!(rx.try_recv().expect("posted signal"), sig1);

        // Critical notification defaults to persistent (no auto-expiry)
        let (id2, sig2) = center.notify_at(
            NotifyRequest {
                app_name: "PowerDevil".to_string(),
                summary: "Battery Critical".to_string(),
                urgency: NotificationUrgency::Critical,
                expire_timeout: -1,
                ..Default::default()
            },
            t0,
        );
        assert_eq!(id2, 2);
        assert_eq!(sig2.timeout_ms, None);
        assert_eq!(center.len(), 2);

        // Replace notification 1 in-place
        let (replaced_id, _) = center.notify_at(
            NotifyRequest {
                app_name: "Konqueror".to_string(),
                replaces_id: id1,
                summary: "Download Verified".to_string(),
                expire_timeout: 2_000,
                ..Default::default()
            },
            t0,
        );
        assert_eq!(replaced_id, id1);
        assert_eq!(center.len(), 2);
        assert_eq!(
            center.get(id1).expect("replaced notification").summary,
            "Download Verified"
        );

        // Expire at t0 + 2500ms -> id1 expires, id2 (Critical) stays active
        let expired = center.expire_due(t0 + Duration::from_millis(2_500));
        assert_eq!(expired, vec![id1]);
        assert_eq!(center.len(), 1);
        assert!(center.get(id1).is_none());
        assert!(center.get(id2).is_some());

        // CloseNotification removes id2 and archives it in history
        let closed = center
            .close_notification(id2, CloseReason::ClosedByCall)
            .expect("id2 should close");
        assert_eq!(closed.id, id2);
        assert!(center.is_empty());
        assert_eq!(center.history().len(), 2);
    }

    #[test]
    fn do_not_disturb_suppresses_visible_toasts_without_dropping_queue() {
        let mut center = NotificationCenter::new();
        assert!(!center.is_do_not_disturb());

        let (id, _) = center.notify(NotifyRequest {
            app_name: "Amarok".to_string(),
            summary: "Now Playing".to_string(),
            ..Default::default()
        });
        assert_eq!(center.visible_toasts().len(), 1);

        assert!(center.toggle_do_not_disturb());
        assert!(center.is_do_not_disturb());
        assert!(center.visible_toasts().is_empty());
        assert!(center.get(id).is_some());

        center.set_do_not_disturb(false);
        assert_eq!(center.visible_toasts().len(), 1);
    }

    #[test]
    fn action_invoked_validates_key_and_respects_resident_flag() {
        let mut center = NotificationCenter::new();

        let (non_resident_id, _) = center.notify(NotifyRequest {
            app_name: "KMail".to_string(),
            summary: "New Email".to_string(),
            actions: vec![
                "open".to_string(),
                "Open".to_string(),
                "dismiss".to_string(),
                "Dismiss".to_string(),
            ],
            resident: false,
            ..Default::default()
        });

        assert!(matches!(
            center.invoke_action(non_resident_id, "missing"),
            Err(NotifyError::UnknownAction { .. })
        ));

        let (id, key, closed) = center
            .invoke_action(non_resident_id, "open")
            .expect("valid action should succeed");
        assert_eq!((id, key.as_str(), closed), (non_resident_id, "open", true));
        assert!(center.get(non_resident_id).is_none());

        let (resident_id, _) = center.notify(NotifyRequest {
            app_name: "Kopete".to_string(),
            summary: "Message".to_string(),
            actions: vec!["reply".to_string(), "Reply".to_string()],
            resident: true,
            ..Default::default()
        });
        let (_, _, closed_resident) = center
            .invoke_action(resident_id, "reply")
            .expect("resident action should succeed");
        assert!(!closed_resident);
        assert!(center.get(resident_id).is_some());
    }

    #[tokio::test]
    async fn dbus_interface_notify_capabilities_server_info_and_close() {
        let center = Arc::new(RwLock::new(NotificationCenter::new()));
        let daemon = NotificationsDaemon::new(Arc::clone(&center));

        let caps = daemon.get_capabilities().await;
        assert!(caps.iter().any(|c| c == "body"));
        assert!(caps.iter().any(|c| c == "actions"));

        let (name, vendor, _version, spec) = daemon.get_server_information().await;
        assert_eq!(name, "krystal-notify-daemon");
        assert_eq!(vendor, "krystal");
        assert_eq!(spec, "1.2");

        let mut hints = HashMap::new();
        hints.insert("urgency".to_string(), OwnedValue::from(2_u8));
        hints.insert("resident".to_string(), OwnedValue::from(true));

        let id = daemon
            .notify(
                "app-files".to_string(),
                0,
                "folder".to_string(),
                "Batch Rename".to_string(),
                "Confirm 12 changes".to_string(),
                vec!["review".to_string(), "Review Diff".to_string()],
                hints,
                -1,
            )
            .await
            .expect("D-Bus Notify should succeed");
        assert_eq!(id, 1);

        let guard = center.read().await;
        let stored = guard.get(id).expect("notification should be queued");
        assert_eq!(stored.urgency, NotificationUrgency::Critical);
        assert!(stored.resident);
        assert_eq!(stored.actions.len(), 1);
        assert_eq!(stored.actions[0].key, "review");
    }

    #[test]
    fn offscreen_toast_rendering_all_four_theme_presets() {
        let themes_dir = workspace_themes_dir();
        let presets = [
            "plastik.toml",
            "liquid-glass.toml",
            "frutiger-aero.toml",
            "aqua-fruit-2000.toml",
        ];

        let mut center = NotificationCenter::new();
        let (id, _) = center.notify(NotifyRequest {
            app_name: "Amarok".to_string(),
            app_icon: "amarok".to_string(),
            summary: "Now Playing: Plastik Dreams".to_string(),
            body: "Krystal Classic Audio".to_string(),
            actions: vec![
                "next".to_string(),
                "Next".to_string(),
                "pause".to_string(),
                "Pause".to_string(),
            ],
            urgency: NotificationUrgency::Normal,
            ..Default::default()
        });
        let notif = center.get(id).expect("notification should exist").clone();

        for preset in presets {
            let path = themes_dir.join(preset);
            assert!(path.exists(), "missing theme preset at {}", path.display());

            let mut renderer_1x = NotificationToastRenderer::from_theme_path(&path, 1.0)
                .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
            let pixmap_1x = renderer_1x
                .render_toast(&notif)
                .expect("1x toast render should succeed");
            assert!(pixmap_1x.width() > 0 && pixmap_1x.height() > 0);
            assert!(pixmap_1x.data().iter().any(|&b| b != 0));

            let mut renderer_2x = NotificationToastRenderer::from_theme_path(&path, 2.0)
                .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
            let pixmap_2x = renderer_2x
                .render_toast(&notif)
                .expect("2x toast render should succeed");
            assert!(pixmap_2x.width() > pixmap_1x.width());
            assert!(pixmap_2x.height() > pixmap_1x.height());
        }
    }
}
