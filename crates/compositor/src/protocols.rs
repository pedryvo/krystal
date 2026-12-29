//! Clean Wayland protocol state trackers for compositor subsystems:
//! - [`IdleInhibitTracker`] (`zwp_idle_inhibit_manager_v1` + video/call inhibitors)
//! - [`PointerConstraintState`] (`zwp_pointer_constraints_v1` lock/confine clamping)
//! - [`XdgActivationTracker`] (`xdg_activation_v1` token handoff & expiration)
//! - [`ImeInputState`] (`zwp_text_input_v3` & `zwp_input_method_v2` IME state)

use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

use smithay::utils::{Logical, Point, Rectangle};

/// Default lifetime of an `xdg_activation_v1` token before it expires.
pub const DEFAULT_ACTIVATION_TOKEN_TTL: Duration = Duration::from_secs(10);

/// Reason an idle inhibitor is held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdleInhibitReason {
    /// Wayland client surface created a `zwp_idle_inhibitor_v1` object.
    Surface,
    /// Active video playback inhibitor (e.g., media player / fullscreen video).
    VideoPlayback,
    /// Active voice or video call inhibitor.
    Call,
    /// Active presentation / screen-sharing session.
    Presentation,
    /// Custom named inhibitor reason.
    Custom(String),
}

/// Tracks active idle inhibitors from Wayland `zwp_idle_inhibit_manager_v1` surfaces
/// and compositor/application-level video or call inhibitors.
#[derive(Debug, Default, Clone)]
pub struct IdleInhibitTracker {
    surface_inhibitors: HashMap<String, usize>,
    token_inhibitors: HashMap<u64, (String, IdleInhibitReason)>,
    next_id: u64,
}

impl IdleInhibitTracker {
    /// Creates an empty [`IdleInhibitTracker`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            surface_inhibitors: HashMap::new(),
            token_inhibitors: HashMap::new(),
            next_id: 1,
        }
    }

    /// Registers a Wayland surface inhibitor (`zwp_idle_inhibitor_v1`).
    /// Multiple inhibitors on the same surface are reference-counted.
    pub fn inhibit_surface(&mut self, surface_id: impl Into<String>) {
        let key = surface_id.into();
        *self.surface_inhibitors.entry(key).or_insert(0) += 1;
    }

    /// Releases one Wayland surface inhibitor for `surface_id`.
    /// Returns `true` if an inhibitor was present.
    pub fn uninhibit_surface(&mut self, surface_id: &str) -> bool {
        let Some(count) = self.surface_inhibitors.get_mut(surface_id) else {
            return false;
        };
        if *count <= 1 {
            self.surface_inhibitors.remove(surface_id);
        } else {
            *count -= 1;
        }
        true
    }

    /// Acquires a named idle inhibitor (e.g., video playback or call) and returns its handle ID.
    pub fn acquire(&mut self, label: impl Into<String>, reason: IdleInhibitReason) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        self.token_inhibitors.insert(id, (label.into(), reason));
        id
    }

    /// Releases a previously acquired idle inhibitor handle, returning `true` if it was active.
    pub fn release(&mut self, id: u64) -> bool {
        self.token_inhibitors.remove(&id).is_some()
    }

    /// Returns `true` when at least one idle inhibitor is currently active.
    #[must_use]
    pub fn is_inhibited(&self) -> bool {
        !self.surface_inhibitors.is_empty() || !self.token_inhibitors.is_empty()
    }

    /// Returns the total number of active surface and token inhibitors.
    #[must_use]
    pub fn active_count(&self) -> usize {
        let surface_total: usize = self.surface_inhibitors.values().sum();
        surface_total + self.token_inhibitors.len()
    }

    /// Clears all active inhibitors.
    pub fn clear(&mut self) {
        self.surface_inhibitors.clear();
        self.token_inhibitors.clear();
    }
}

/// Mode of an active `zwp_pointer_constraints_v1` constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerConstraintMode {
    /// Pointer is locked in place (e.g., FPS games / 3D viewports).
    Locked,
    /// Pointer is confined within a surface's logical bounding region.
    Confined,
}

/// Active pointer lock or confinement constraint for a Wayland surface.
#[derive(Debug, Clone, PartialEq)]
pub struct ActivePointerConstraint {
    pub surface_id: String,
    pub mode: PointerConstraintMode,
    pub region: Rectangle<i32, Logical>,
    pub anchor: Point<f64, Logical>,
    pub cursor_hint: Option<Point<f64, Logical>>,
    pub active: bool,
}

/// Tracks `zwp_pointer_constraints_v1` lock/confine constraints and clamps pointer motion.
#[derive(Debug, Default, Clone)]
pub struct PointerConstraintState {
    constraints: HashMap<String, ActivePointerConstraint>,
}

impl PointerConstraintState {
    /// Creates an empty [`PointerConstraintState`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers or updates a locked pointer constraint on `surface_id`.
    pub fn lock_pointer(
        &mut self,
        surface_id: impl Into<String>,
        region: Rectangle<i32, Logical>,
        anchor: Point<f64, Logical>,
    ) {
        let key = surface_id.into();
        let clamped_anchor = clamp_point_to_rect(anchor, region);
        self.constraints.insert(
            key.clone(),
            ActivePointerConstraint {
                surface_id: key,
                mode: PointerConstraintMode::Locked,
                region,
                anchor: clamped_anchor,
                cursor_hint: None,
                active: true,
            },
        );
    }

    /// Registers or updates a confined pointer constraint on `surface_id`.
    pub fn confine_pointer(
        &mut self,
        surface_id: impl Into<String>,
        region: Rectangle<i32, Logical>,
    ) {
        let key = surface_id.into();
        let center = Point::from((
            f64::from(region.loc.x) + f64::from(region.size.w.max(0)) / 2.0,
            f64::from(region.loc.y) + f64::from(region.size.h.max(0)) / 2.0,
        ));
        self.constraints.insert(
            key.clone(),
            ActivePointerConstraint {
                surface_id: key,
                mode: PointerConstraintMode::Confined,
                region,
                anchor: center,
                cursor_hint: None,
                active: true,
            },
        );
    }

    /// Updates the client-committed `set_cursor_position_hint` for a locked pointer.
    pub fn set_cursor_hint(&mut self, surface_id: &str, hint: Point<f64, Logical>) -> bool {
        let Some(constraint) = self.constraints.get_mut(surface_id) else {
            return false;
        };
        constraint.cursor_hint = Some(clamp_point_to_rect(hint, constraint.region));
        true
    }

    /// Removes the pointer constraint for `surface_id`, returning `true` if one existed.
    pub fn release_constraint(&mut self, surface_id: &str) -> bool {
        self.constraints.remove(surface_id).is_some()
    }

    /// Returns the active constraint for `surface_id`, if any.
    #[must_use]
    pub fn active_constraint(&self, surface_id: &str) -> Option<&ActivePointerConstraint> {
        self.constraints.get(surface_id).filter(|c| c.active)
    }

    /// Clamps or locks `proposed` pointer coordinates according to the active constraint on `surface_id`.
    #[must_use]
    pub fn clamp_pointer(
        &self,
        surface_id: &str,
        current: Point<f64, Logical>,
        proposed: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        let Some(constraint) = self.active_constraint(surface_id) else {
            return proposed;
        };
        match constraint.mode {
            PointerConstraintMode::Locked => {
                let locked_pos = constraint.cursor_hint.unwrap_or(constraint.anchor);
                if constraint.region.size.w > 0 && constraint.region.size.h > 0 {
                    clamp_point_to_rect(locked_pos, constraint.region)
                } else {
                    current
                }
            }
            PointerConstraintMode::Confined => clamp_point_to_rect(proposed, constraint.region),
        }
    }

    /// Returns the number of tracked pointer constraints.
    #[must_use]
    pub fn len(&self) -> usize {
        self.constraints.len()
    }

    /// Returns `true` when no pointer constraints are active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.constraints.is_empty()
    }
}

fn clamp_point_to_rect(
    point: Point<f64, Logical>,
    rect: Rectangle<i32, Logical>,
) -> Point<f64, Logical> {
    if rect.size.w <= 0 || rect.size.h <= 0 {
        return point;
    }
    let min_x = f64::from(rect.loc.x);
    let min_y = f64::from(rect.loc.y);
    let max_x = f64::from(rect.loc.x + rect.size.w - 1);
    let max_y = f64::from(rect.loc.y + rect.size.h - 1);
    Point::from((point.x.clamp(min_x, max_x), point.y.clamp(min_y, max_y)))
}

/// Stored `xdg_activation_v1` token metadata awaiting handoff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationTokenEntry {
    pub token: String,
    pub app_id: Option<String>,
    pub source_surface: Option<String>,
    pub created_at: Instant,
}

/// Validated `xdg_activation_v1` handoff request ready for compositor focus transfer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationHandoff {
    pub token: String,
    pub target_surface: String,
    pub app_id: Option<String>,
    pub source_surface: Option<String>,
}

/// Tracks `xdg_activation_v1` tokens, expiration, and surface activation handoffs.
#[derive(Debug, Clone)]
pub struct XdgActivationTracker {
    tokens: HashMap<String, ActivationTokenEntry>,
    pending_handoffs: Vec<ActivationHandoff>,
    ttl: Duration,
    next_seq: u64,
}

impl Default for XdgActivationTracker {
    fn default() -> Self {
        Self::new(DEFAULT_ACTIVATION_TOKEN_TTL)
    }
}

impl XdgActivationTracker {
    /// Creates a new [`XdgActivationTracker`] with the given token time-to-live.
    #[must_use]
    pub fn new(ttl: Duration) -> Self {
        Self {
            tokens: HashMap::new(),
            pending_handoffs: Vec::new(),
            ttl,
            next_seq: 1,
        }
    }

    /// Generates and registers a new activation token at `now`.
    pub fn create_token(
        &mut self,
        app_id: Option<String>,
        source_surface: Option<String>,
        now: Instant,
    ) -> String {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let token = format!("krystal-act-{seq:08x}");
        self.register_token(token.clone(), app_id, source_surface, now);
        token
    }

    /// Registers an externally generated `XdgActivationToken` (e.g., from Smithay).
    pub fn register_token(
        &mut self,
        token: impl Into<String>,
        app_id: Option<String>,
        source_surface: Option<String>,
        now: Instant,
    ) {
        let token = token.into();
        self.tokens.insert(
            token.clone(),
            ActivationTokenEntry {
                token,
                app_id,
                source_surface,
                created_at: now,
            },
        );
    }

    /// Consumes `token` to activate `target_surface` if it exists and has not expired at `now`.
    pub fn activate(
        &mut self,
        token: &str,
        target_surface: impl Into<String>,
        now: Instant,
    ) -> Option<ActivationHandoff> {
        let entry = self.tokens.remove(token)?;
        if now.saturating_duration_since(entry.created_at) > self.ttl {
            return None;
        }
        let handoff = ActivationHandoff {
            token: entry.token,
            target_surface: target_surface.into(),
            app_id: entry.app_id,
            source_surface: entry.source_surface,
        };
        self.pending_handoffs.push(handoff.clone());
        Some(handoff)
    }

    /// Drains all validated activation handoffs queued for focus transfer.
    pub fn drain_pending_handoffs(&mut self) -> Vec<ActivationHandoff> {
        std::mem::take(&mut self.pending_handoffs)
    }

    /// Prunes expired tokens relative to `now` and returns how many were removed.
    pub fn prune_expired(&mut self, now: Instant) -> usize {
        let ttl = self.ttl;
        let before = self.tokens.len();
        self.tokens
            .retain(|_, entry| now.saturating_duration_since(entry.created_at) <= ttl);
        before.saturating_sub(self.tokens.len())
    }

    /// Returns the number of currently stored (unconsumed) activation tokens.
    #[must_use]
    pub fn active_token_count(&self) -> usize {
        self.tokens.len()
    }
}

/// Tracks `zwp_text_input_v3` and `zwp_input_method_v2` IME composition state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImeInputState {
    pub enabled: bool,
    pub focused_surface: Option<String>,
    pub surrounding_text: String,
    pub cursor_byte: u32,
    pub anchor_byte: u32,
    pub preedit_text: Option<String>,
    pub cursor_rect: Rectangle<i32, Logical>,
    pub serial: u32,
    pub active_popups: usize,
}

impl ImeInputState {
    /// Creates a disabled [`ImeInputState`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables text input for `surface_id`.
    pub fn enable_for_surface(&mut self, surface_id: impl Into<String>) {
        self.enabled = true;
        self.focused_surface = Some(surface_id.into());
        self.serial = self.serial.saturating_add(1);
    }

    /// Disables text input and clears active preedit composition.
    pub fn disable(&mut self) {
        self.enabled = false;
        self.focused_surface = None;
        self.preedit_text = None;
        self.serial = self.serial.saturating_add(1);
    }

    /// Updates surrounding text and byte cursor/anchor offsets.
    pub fn set_surrounding_text(&mut self, text: impl Into<String>, cursor: u32, anchor: u32) {
        self.surrounding_text = text.into();
        self.cursor_byte = cursor;
        self.anchor_byte = anchor;
    }

    /// Updates the active IME preedit string.
    pub fn set_preedit(&mut self, text: Option<String>) {
        self.preedit_text = text;
    }

    /// Commits IME text, clearing preedit and advancing the serial.
    pub fn commit_text(&mut self, text: &str) -> String {
        self.preedit_text = None;
        self.serial = self.serial.saturating_add(1);
        text.to_string()
    }

    /// Updates the logical cursor rectangle for positioning IME candidate popups.
    pub fn set_cursor_rect(&mut self, rect: Rectangle<i32, Logical>) {
        self.cursor_rect = rect;
    }

    /// Records a newly created `zwp_input_popup_surface_v2`.
    pub fn popup_opened(&mut self) {
        self.active_popups = self.active_popups.saturating_add(1);
    }

    /// Records a dismissed `zwp_input_popup_surface_v2`.
    pub fn popup_dismissed(&mut self) {
        self.active_popups = self.active_popups.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_constraint_lock_and_confine_clamping() {
        let mut state = PointerConstraintState::new();
        let region = Rectangle::new((100, 50).into(), (800, 600).into());

        // Confined pointer clamps out-of-bounds proposals inside [100..=899, 50..=649].
        state.confine_pointer("surf-confine", region);
        assert_eq!(state.len(), 1);
        let inside = state.clamp_pointer(
            "surf-confine",
            Point::from((200.0, 200.0)),
            Point::from((350.0, 400.0)),
        );
        assert_eq!(inside, Point::from((350.0, 400.0)));

        let clamped = state.clamp_pointer(
            "surf-confine",
            Point::from((200.0, 200.0)),
            Point::from((1200.0, -10.0)),
        );
        assert_eq!(clamped, Point::from((899.0, 50.0)));

        // Locked pointer holds anchor (or cursor_hint when set) despite motion proposals.
        state.lock_pointer("surf-lock", region, Point::from((500.0, 350.0)));
        let locked = state.clamp_pointer(
            "surf-lock",
            Point::from((500.0, 350.0)),
            Point::from((700.0, 500.0)),
        );
        assert_eq!(locked, Point::from((500.0, 350.0)));

        assert!(state.set_cursor_hint("surf-lock", Point::from((950.0, 700.0))));
        let hinted = state.clamp_pointer(
            "surf-lock",
            Point::from((500.0, 350.0)),
            Point::from((10.0, 10.0)),
        );
        assert_eq!(hinted, Point::from((899.0, 649.0)));

        assert!(state.release_constraint("surf-confine"));
        assert!(state.release_constraint("surf-lock"));
        assert!(state.is_empty());
    }

    #[test]
    fn xdg_activation_token_handoff_and_expiry() {
        let t0 = Instant::now();
        let mut tracker = XdgActivationTracker::new(Duration::from_secs(10));

        let token = tracker.create_token(
            Some("org.krystal.Konqueror".to_string()),
            Some("surf-launcher".to_string()),
            t0,
        );
        assert_eq!(tracker.active_token_count(), 1);

        // Valid handoff within TTL succeeds and consumes the token once.
        let handoff = tracker
            .activate(&token, "surf-konqueror", t0 + Duration::from_secs(2))
            .expect("valid activation token");
        assert_eq!(handoff.target_surface, "surf-konqueror");
        assert_eq!(handoff.app_id.as_deref(), Some("org.krystal.Konqueror"));
        assert_eq!(handoff.source_surface.as_deref(), Some("surf-launcher"));
        assert_eq!(tracker.active_token_count(), 0);
        assert!(
            tracker
                .activate(&token, "surf-other", t0 + Duration::from_secs(3))
                .is_none()
        );
        assert_eq!(tracker.drain_pending_handoffs().len(), 1);

        // Expired token is rejected.
        let expired_tok = tracker.create_token(None, None, t0);
        assert!(
            tracker
                .activate(&expired_tok, "surf-late", t0 + Duration::from_secs(11))
                .is_none()
        );
    }

    #[test]
    fn ime_input_state_lifecycle() {
        let mut ime = ImeInputState::new();
        assert!(!ime.enabled);

        ime.enable_for_surface("surf-editor");
        ime.set_surrounding_text("hello", 5, 5);
        ime.set_preedit(Some("wo".to_string()));
        ime.set_cursor_rect(Rectangle::new((120, 240).into(), (2, 18).into()));
        ime.popup_opened();
        assert!(ime.enabled);
        assert_eq!(ime.active_popups, 1);

        let committed = ime.commit_text("world");
        assert_eq!(committed, "world");
        assert!(ime.preedit_text.is_none());

        ime.popup_dismissed();
        ime.disable();
        assert!(!ime.enabled);
        assert_eq!(ime.active_popups, 0);
    }
}
