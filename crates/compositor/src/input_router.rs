//! Unified compositor input router connecting keyboard shortcuts, tiling,
//! server-side decoration (SSD) pointer hit-testing/grabs, and lazy `Xwayland` startup.

use std::collections::HashMap;
use std::path::Path;

use anyhow::Result;
use theme_engine::ThemeManifest;
use tracing::{debug, info};

use crate::compat::XwaylandManager;
use crate::keybinds::{KeybindAction, KeybindRegistry};
use crate::ssd::{ResizeEdge, SsdGeometry, SsdHitTarget};
use crate::tiling::{
    ActionOutcome, KeyAction, KeyCode, KeyModifiers, Rect, TilingEngine, WindowId,
};

/// Minimum window dimensions (in physical pixels) enforced during interactive resize.
const MIN_RESIZE_WIDTH: u32 = 120;
const MIN_RESIZE_HEIGHT: u32 = 80;

/// Logical key symbols recognized by [`InputRouter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InputKey {
    Left,
    Right,
    Up,
    Down,
    Return,
    Escape,
    Tab,
    Space,
    Print,
    BackSpace,
    Delete,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    KeyT,
    KeyF,
    KeyD,
    KeyQ,
    KeyE,
    KeyC,
    KeyM,
    KeyL,
    KeyS,
    KeyR,
    Char(char),
    Digit(u8),
    XF86AudioRaiseVolume,
    XF86AudioLowerVolume,
    XF86AudioMute,
    XF86AudioPlay,
    XF86AudioNext,
    XF86AudioPrev,
    XF86MonBrightnessUp,
    XF86MonBrightnessDown,
    Other(u32),
}

impl InputKey {
    /// Parses a key name from TOML or Hyprland `.conf` (case-insensitive).
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "left" => Some(Self::Left),
            "right" => Some(Self::Right),
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "return" | "enter" | "kp_enter" => Some(Self::Return),
            "escape" | "esc" => Some(Self::Escape),
            "tab" | "iso_left_tab" => Some(Self::Tab),
            "space" => Some(Self::Space),
            "print" | "sys_req" => Some(Self::Print),
            "backspace" => Some(Self::BackSpace),
            "delete" => Some(Self::Delete),
            "f1" => Some(Self::F1),
            "f2" => Some(Self::F2),
            "f3" => Some(Self::F3),
            "f4" => Some(Self::F4),
            "f5" => Some(Self::F5),
            "f6" => Some(Self::F6),
            "f7" => Some(Self::F7),
            "f8" => Some(Self::F8),
            "f9" => Some(Self::F9),
            "f10" => Some(Self::F10),
            "f11" => Some(Self::F11),
            "f12" => Some(Self::F12),
            "t" => Some(Self::KeyT),
            "f" => Some(Self::KeyF),
            "d" => Some(Self::KeyD),
            "q" => Some(Self::KeyQ),
            "e" => Some(Self::KeyE),
            "c" => Some(Self::KeyC),
            "m" => Some(Self::KeyM),
            "l" => Some(Self::KeyL),
            "s" => Some(Self::KeyS),
            "r" => Some(Self::KeyR),
            "xf86audioraisevolume" => Some(Self::XF86AudioRaiseVolume),
            "xf86audiolowervolume" => Some(Self::XF86AudioLowerVolume),
            "xf86audiomute" => Some(Self::XF86AudioMute),
            "xf86audioplay" => Some(Self::XF86AudioPlay),
            "xf86audionext" => Some(Self::XF86AudioNext),
            "xf86audioprev" => Some(Self::XF86AudioPrev),
            "xf86monbrightnessup" => Some(Self::XF86MonBrightnessUp),
            "xf86monbrightnessdown" => Some(Self::XF86MonBrightnessDown),
            _ if lower.len() == 1 => {
                let ch = lower.chars().next()?;
                if let Some(d) = ch.to_digit(10) {
                    Some(Self::Digit(d as u8))
                } else if ch.is_ascii_alphabetic() {
                    Some(Self::Char(ch))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

impl From<KeyCode> for InputKey {
    fn from(value: KeyCode) -> Self {
        match value {
            KeyCode::Left => Self::Left,
            KeyCode::Right => Self::Right,
            KeyCode::Up => Self::Up,
            KeyCode::Down => Self::Down,
            KeyCode::KeyT => Self::KeyT,
            KeyCode::KeyF => Self::KeyF,
        }
    }
}

/// Global desktop shell shortcut actions dispatched by the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GlobalShortcut {
    /// `Alt+F2` or `Super+Space`: open/toggle KRunner command launcher.
    KRunner,
    /// `Super+Alt+Space`: open/toggle the Power User Menu.
    PowerUserMenu,
    /// `Super+D`: toggle voice dictation via Superwhisper.
    DictationToggle,
}

/// Result of routing a keyboard press event through [`InputRouter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyDispatchOutcome {
    /// A global shell shortcut was triggered.
    GlobalShortcut(GlobalShortcut),
    /// A tiling/window-management keybinding was routed to [`TilingEngine`].
    Tiling(ActionOutcome),
    /// A configurable keybinding action (exec, close, maximize, desktops, media, lock, switcher).
    Action(KeybindAction),
    /// The key event was not consumed by the compositor and should go to the focused client.
    Unhandled,
}

/// Mouse pointer buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
    Other(u32),
}

/// Pointer button state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ButtonState {
    Pressed,
    Released,
}

/// Window SSD geometry and screen-space origin used for pointer hit-testing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SsdWindowTarget {
    pub window_id: WindowId,
    /// Top-left corner of the decorated frame in physical compositor coordinates.
    pub frame_origin: (i32, i32),
    /// Physical SSD geometry (relative to `(0, 0)` of the frame).
    pub geometry: SsdGeometry,
}

impl SsdWindowTarget {
    /// Returns the window's outer frame rectangle in physical compositor coordinates.
    #[must_use]
    pub const fn frame_rect(&self) -> Rect {
        Rect::new(
            self.frame_origin.0,
            self.frame_origin.1,
            self.geometry.frame_rect.width,
            self.geometry.frame_rect.height,
        )
    }

    /// Hit-tests physical compositor coordinates `(px, py)` against this window's SSD.
    #[must_use]
    pub fn hit_test(&self, px: i32, py: i32) -> Option<SsdHitTarget> {
        let local_x = px.saturating_sub(self.frame_origin.0);
        let local_y = py.saturating_sub(self.frame_origin.1);
        self.geometry.hit_test(local_x, local_y)
    }
}

/// Active interactive pointer grab state (titlebar drag-move or edge resize).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerGrab {
    Move {
        window_id: WindowId,
        start_pointer: (i32, i32),
        initial_frame: Rect,
    },
    Resize {
        window_id: WindowId,
        edge: ResizeEdge,
        start_pointer: (i32, i32),
        initial_frame: Rect,
        min_width: u32,
        min_height: u32,
    },
}

/// Result of routing a pointer button or motion event through [`InputRouter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerOutcome {
    /// Close button clicked on a window's SSD titlebar.
    CloseRequested { window_id: WindowId },
    /// Maximize/restore button clicked on a window's SSD titlebar.
    MaximizeToggled {
        window_id: WindowId,
        maximized: bool,
        target_frame: Rect,
    },
    /// Minimize button clicked on a window's SSD titlebar.
    MinimizeRequested { window_id: WindowId },
    /// Interactive titlebar drag-move started.
    MoveStarted { window_id: WindowId },
    /// Interactive titlebar drag-move updated the window's frame rectangle.
    MoveUpdated { window_id: WindowId, frame: Rect },
    /// Interactive SSD edge/corner resize started.
    ResizeStarted {
        window_id: WindowId,
        edge: ResizeEdge,
    },
    /// Interactive SSD edge/corner resize updated the window's frame rectangle.
    ResizeUpdated {
        window_id: WindowId,
        edge: ResizeEdge,
        frame: Rect,
    },
    /// Active interactive move/resize grab ended on button release.
    GrabEnded { window_id: WindowId },
    /// Pointer clicked inside the client surface; focus window and forward event.
    FocusClient {
        window_id: WindowId,
        local_x: i32,
        local_y: i32,
    },
    /// Pointer hovered over a target without an active grab.
    Hover {
        target: Option<(WindowId, SsdHitTarget)>,
    },
    /// No window or SSD target handled the event.
    PassThrough,
}

/// Reason for triggering lazy `Xwayland` startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum XwaylandLaunchReason {
    /// An X11 client attempted to connect or was spawned.
    X11ClientConnected,
    /// An explicit compositor/IPC request asked to start `Xwayland`.
    ExplicitLaunchRequest,
}

/// Central compositor input router connecting keyboard shortcuts, [`TilingEngine`],
/// [`SsdGeometry`] pointer interactions, and [`XwaylandManager`].
#[derive(Debug)]
pub struct InputRouter {
    tiling: TilingEngine,
    xwayland: XwaylandManager,
    keybinds: KeybindRegistry,
    active_grab: Option<PointerGrab>,
    maximized_restore_frames: HashMap<WindowId, Rect>,
    pointer_position: (i32, i32),
}

impl InputRouter {
    /// Creates a new [`InputRouter`] from an initialized [`TilingEngine`] and [`XwaylandManager`].
    #[must_use]
    pub fn new(tiling: TilingEngine, xwayland: XwaylandManager) -> Self {
        Self {
            tiling,
            xwayland,
            keybinds: KeybindRegistry::defaults(),
            active_grab: None,
            maximized_restore_frames: HashMap::new(),
            pointer_position: (0, 0),
        }
    }

    /// Creates an [`InputRouter`] using `output_geometry` and theme metrics from `manifest`.
    #[must_use]
    pub fn with_defaults(output_geometry: Rect, manifest: &ThemeManifest) -> Self {
        Self::new(
            TilingEngine::new(output_geometry, &manifest.metrics),
            XwaylandManager::default(),
        )
    }

    /// Returns a shared reference to the [`TilingEngine`].
    #[must_use]
    pub const fn tiling(&self) -> &TilingEngine {
        &self.tiling
    }

    /// Returns a mutable reference to the [`TilingEngine`].
    pub fn tiling_mut(&mut self) -> &mut TilingEngine {
        &mut self.tiling
    }

    /// Returns a shared reference to the [`XwaylandManager`].
    #[must_use]
    pub const fn xwayland(&self) -> &XwaylandManager {
        &self.xwayland
    }

    /// Returns a mutable reference to the [`XwaylandManager`].
    pub fn xwayland_mut(&mut self) -> &mut XwaylandManager {
        &mut self.xwayland
    }

    /// Returns the currently active pointer grab, if any.
    #[must_use]
    pub const fn active_grab(&self) -> Option<PointerGrab> {
        self.active_grab
    }

    /// Returns the last recorded pointer position in physical coordinates.
    #[must_use]
    pub const fn pointer_position(&self) -> (i32, i32) {
        self.pointer_position
    }

    /// Returns a shared reference to the active [`KeybindRegistry`].
    #[must_use]
    pub const fn keybinds(&self) -> &KeybindRegistry {
        &self.keybinds
    }

    /// Replaces the active [`KeybindRegistry`] (e.g. after hot-reload).
    pub fn set_keybinds(&mut self, keybinds: KeybindRegistry) {
        self.keybinds = keybinds;
    }

    /// Reloads keybindings from `path` (`.toml` or `.conf`) into this router.
    pub fn reload_keybinds(&mut self, path: &Path) -> Result<()> {
        let reg = KeybindRegistry::from_file(path)?;
        self.keybinds = reg;
        Ok(())
    }

    /// Routes a keyboard press event through [`KeybindRegistry`] and [`TilingEngine`].
    pub fn handle_key_press(&mut self, mods: KeyModifiers, key: InputKey) -> KeyDispatchOutcome {
        let Some(action) = self.keybinds.lookup(mods, key).cloned() else {
            return KeyDispatchOutcome::Unhandled;
        };

        match action {
            KeybindAction::KRunner => {
                debug!("dispatched global shortcut KRunner");
                KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::KRunner)
            }
            KeybindAction::PowerUserMenu => {
                debug!("dispatched global shortcut PowerUserMenu");
                KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::PowerUserMenu)
            }
            KeybindAction::DictationToggle => {
                debug!("dispatched global shortcut DictationToggle");
                KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::DictationToggle)
            }
            KeybindAction::ToggleWorkspaceTiling => {
                let outcome = self.tiling.handle_action(KeyAction::ToggleWorkspaceTiling);
                debug!(?outcome, "dispatched tiling keybinding");
                KeyDispatchOutcome::Tiling(outcome)
            }
            KeybindAction::ToggleWindowFloating => {
                let outcome = self.tiling.handle_action(KeyAction::ToggleWindowFloating);
                debug!(?outcome, "dispatched tiling keybinding");
                KeyDispatchOutcome::Tiling(outcome)
            }
            KeybindAction::FocusDir(dir) => {
                let outcome = self.tiling.handle_action(KeyAction::FocusDirection(dir));
                debug!(?outcome, "dispatched tiling keybinding");
                KeyDispatchOutcome::Tiling(outcome)
            }
            KeybindAction::MoveOrSnapDir(dir) => {
                let outcome = self.tiling.handle_action(KeyAction::MoveOrSnap(dir));
                debug!(?outcome, "dispatched tiling keybinding");
                KeyDispatchOutcome::Tiling(outcome)
            }
            other => {
                debug!(?other, "dispatched keybind action");
                KeyDispatchOutcome::Action(other)
            }
        }
    }

    /// Routes a pointer button press/release event against an optional top-most [`SsdWindowTarget`].
    pub fn handle_pointer_button(
        &mut self,
        px: i32,
        py: i32,
        button: PointerButton,
        state: ButtonState,
        target: Option<&SsdWindowTarget>,
    ) -> PointerOutcome {
        self.pointer_position = (px, py);

        if state == ButtonState::Released {
            if let Some(grab) = self.active_grab.take() {
                let window_id = match grab {
                    PointerGrab::Move { window_id, .. } | PointerGrab::Resize { window_id, .. } => {
                        window_id
                    }
                };
                debug!(window_id, "ended pointer grab");
                return PointerOutcome::GrabEnded { window_id };
            }
            return PointerOutcome::PassThrough;
        }

        if button != PointerButton::Left {
            return PointerOutcome::PassThrough;
        }

        let Some(win) = target else {
            return PointerOutcome::PassThrough;
        };

        let Some(hit) = win.hit_test(px, py) else {
            return PointerOutcome::PassThrough;
        };

        let window_id = win.window_id;
        let current_frame = win.frame_rect();

        match hit {
            SsdHitTarget::CloseButton => {
                self.maximized_restore_frames.remove(&window_id);
                PointerOutcome::CloseRequested { window_id }
            }
            SsdHitTarget::MaximizeButton => {
                let (maximized, target_frame) =
                    if let Some(restore_rect) = self.maximized_restore_frames.remove(&window_id) {
                        (false, restore_rect)
                    } else {
                        self.maximized_restore_frames
                            .insert(window_id, current_frame);
                        (true, self.tiling.usable_workarea())
                    };
                PointerOutcome::MaximizeToggled {
                    window_id,
                    maximized,
                    target_frame,
                }
            }
            SsdHitTarget::MinimizeButton => PointerOutcome::MinimizeRequested { window_id },
            SsdHitTarget::Titlebar => {
                self.active_grab = Some(PointerGrab::Move {
                    window_id,
                    start_pointer: (px, py),
                    initial_frame: current_frame,
                });
                PointerOutcome::MoveStarted { window_id }
            }
            SsdHitTarget::ResizeEdge(edge) => {
                let min_width = MIN_RESIZE_WIDTH.max(win.geometry.border_width * 2 + 32);
                let min_height = MIN_RESIZE_HEIGHT
                    .max(win.geometry.titlebar_rect.height + win.geometry.border_width * 2 + 16);
                self.active_grab = Some(PointerGrab::Resize {
                    window_id,
                    edge,
                    start_pointer: (px, py),
                    initial_frame: current_frame,
                    min_width,
                    min_height,
                });
                PointerOutcome::ResizeStarted { window_id, edge }
            }
            SsdHitTarget::ClientArea => PointerOutcome::FocusClient {
                window_id,
                local_x: px - win.frame_origin.0 - win.geometry.client_rect.x,
                local_y: py - win.frame_origin.1 - win.geometry.client_rect.y,
            },
        }
    }

    /// Routes pointer motion `(px, py)`, updating any active move/resize grab or returning hover info.
    pub fn handle_pointer_motion(
        &mut self,
        px: i32,
        py: i32,
        hover_target: Option<&SsdWindowTarget>,
    ) -> PointerOutcome {
        self.pointer_position = (px, py);

        if let Some(grab) = self.active_grab {
            return match grab {
                PointerGrab::Move {
                    window_id,
                    start_pointer,
                    initial_frame,
                } => {
                    let dx = px - start_pointer.0;
                    let dy = py - start_pointer.1;
                    let frame = Rect::new(
                        initial_frame.x.saturating_add(dx),
                        initial_frame.y.saturating_add(dy),
                        initial_frame.width,
                        initial_frame.height,
                    );
                    PointerOutcome::MoveUpdated { window_id, frame }
                }
                PointerGrab::Resize {
                    window_id,
                    edge,
                    start_pointer,
                    initial_frame,
                    min_width,
                    min_height,
                } => {
                    let dx = px - start_pointer.0;
                    let dy = py - start_pointer.1;
                    let frame =
                        apply_resize_delta(initial_frame, edge, dx, dy, min_width, min_height);
                    PointerOutcome::ResizeUpdated {
                        window_id,
                        edge,
                        frame,
                    }
                }
            };
        }

        let target = hover_target.and_then(|win| win.hit_test(px, py).map(|h| (win.window_id, h)));
        PointerOutcome::Hover { target }
    }

    /// Lazy-starts `Xwayland` when an X11 client connects or an explicit launch request arrives.
    ///
    /// Returns the active X11 `DISPLAY` string (e.g. `":0"`).
    pub fn handle_xwayland_request(&mut self, reason: XwaylandLaunchReason) -> Result<&str> {
        info!(?reason, "processing Xwayland lazy-start hook");
        self.xwayland.ensure_started()
    }
}

/// Matches global shell shortcuts (`Alt+F2`, `Super+Space`, `Super+Alt+Space`, `Super+D`).
#[must_use]
pub const fn match_global_shortcut(mods: KeyModifiers, key: InputKey) -> Option<GlobalShortcut> {
    if mods.ctrl || mods.shift {
        return None;
    }

    match (mods.super_key, mods.alt, key) {
        // Alt+F2 -> KRunner
        (false, true, InputKey::F2) => Some(GlobalShortcut::KRunner),
        // Super+Space -> KRunner
        (true, false, InputKey::Space) => Some(GlobalShortcut::KRunner),
        // Super+Alt+Space -> Power User Menu
        (true, true, InputKey::Space) => Some(GlobalShortcut::PowerUserMenu),
        // Super+D -> Dictation toggle
        (true, false, InputKey::KeyD) => Some(GlobalShortcut::DictationToggle),
        _ => None,
    }
}

fn apply_resize_delta(
    initial: Rect,
    edge: ResizeEdge,
    dx: i32,
    dy: i32,
    min_width: u32,
    min_height: u32,
) -> Rect {
    let mut left = initial.x;
    let mut top = initial.y;
    let mut right = initial.right();
    let mut bottom = initial.bottom();

    let resize_left = matches!(
        edge,
        ResizeEdge::Left | ResizeEdge::TopLeft | ResizeEdge::BottomLeft
    );
    let resize_right = matches!(
        edge,
        ResizeEdge::Right | ResizeEdge::TopRight | ResizeEdge::BottomRight
    );
    let resize_top = matches!(
        edge,
        ResizeEdge::Top | ResizeEdge::TopLeft | ResizeEdge::TopRight
    );
    let resize_bottom = matches!(
        edge,
        ResizeEdge::Bottom | ResizeEdge::BottomLeft | ResizeEdge::BottomRight
    );

    if resize_left {
        let max_left = right - min_width as i32;
        left = (initial.x + dx).min(max_left);
    }
    if resize_right {
        let min_right = left + min_width as i32;
        right = (initial.right() + dx).max(min_right);
    }
    if resize_top {
        let max_top = bottom - min_height as i32;
        top = (initial.y + dy).min(max_top);
    }
    if resize_bottom {
        let min_bottom = top + min_height as i32;
        bottom = (initial.bottom() + dy).max(min_bottom);
    }

    Rect::new(
        left,
        top,
        (right - left).max(min_width as i32) as u32,
        (bottom - top).max(min_height as i32) as u32,
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use theme_engine::{RenderRect, WindowButtonLayout};

    use super::*;
    use crate::compat::{XwaylandConfig, XwaylandState};
    use crate::ssd::FractionalScale;
    use crate::tiling::WorkspaceLayoutMode;

    fn rect_center(rect: &RenderRect, origin: (i32, i32)) -> (i32, i32) {
        (
            origin.0 + rect.x + (rect.width / 2) as i32,
            origin.1 + rect.y + (rect.height / 2) as i32,
        )
    }

    fn make_router(manifest: &ThemeManifest) -> InputRouter {
        let output = Rect::new(0, 0, 1920, 1080);
        InputRouter::with_defaults(output, manifest)
    }

    fn make_ssd_target(
        window_id: WindowId,
        manifest: &ThemeManifest,
        origin: (i32, i32),
    ) -> SsdWindowTarget {
        let geom = SsdGeometry::from_manifest(manifest, FractionalScale::from_f32(1.0), 800, 600);
        SsdWindowTarget {
            window_id,
            frame_origin: origin,
            geometry: geom,
        }
    }

    #[test]
    fn pointer_ssd_interactions_left_aqua_and_right_plastik() {
        let mut aqua_manifest = ThemeManifest::plastik_2026();
        aqua_manifest.window_button_layout = WindowButtonLayout::Left;

        for (manifest, expected_layout) in [
            (aqua_manifest, WindowButtonLayout::Left),
            (ThemeManifest::plastik_2026(), WindowButtonLayout::Right),
        ] {
            assert_eq!(manifest.window_button_layout, expected_layout);
            let mut router = make_router(&manifest);
            let origin = (100, 80);
            let target = make_ssd_target(42, &manifest, origin);

            // 1. CloseButton click
            let (cx, cy) = rect_center(&target.geometry.close_button, origin);
            let close_out = router.handle_pointer_button(
                cx,
                cy,
                PointerButton::Left,
                ButtonState::Pressed,
                Some(&target),
            );
            assert_eq!(close_out, PointerOutcome::CloseRequested { window_id: 42 });

            // 2. MaximizeButton click -> maximizes to usable_workarea, second click restores
            let (mx, my) = rect_center(&target.geometry.maximize_button, origin);
            let max_out = router.handle_pointer_button(
                mx,
                my,
                PointerButton::Left,
                ButtonState::Pressed,
                Some(&target),
            );
            assert_eq!(
                max_out,
                PointerOutcome::MaximizeToggled {
                    window_id: 42,
                    maximized: true,
                    target_frame: router.tiling().usable_workarea(),
                }
            );
            let restore_out = router.handle_pointer_button(
                mx,
                my,
                PointerButton::Left,
                ButtonState::Pressed,
                Some(&target),
            );
            assert_eq!(
                restore_out,
                PointerOutcome::MaximizeToggled {
                    window_id: 42,
                    maximized: false,
                    target_frame: target.frame_rect(),
                }
            );

            // 3. Titlebar drag-move
            let (tx, ty) = rect_center(&target.geometry.title_text_rect, origin);
            let move_start = router.handle_pointer_button(
                tx,
                ty,
                PointerButton::Left,
                ButtonState::Pressed,
                Some(&target),
            );
            assert_eq!(move_start, PointerOutcome::MoveStarted { window_id: 42 });

            let move_update = router.handle_pointer_motion(tx + 50, ty + 30, Some(&target));
            assert_eq!(
                move_update,
                PointerOutcome::MoveUpdated {
                    window_id: 42,
                    frame: Rect::new(
                        origin.0 + 50,
                        origin.1 + 30,
                        target.geometry.frame_rect.width,
                        target.geometry.frame_rect.height,
                    ),
                }
            );

            let move_end = router.handle_pointer_button(
                tx + 50,
                ty + 30,
                PointerButton::Left,
                ButtonState::Released,
                Some(&target),
            );
            assert_eq!(move_end, PointerOutcome::GrabEnded { window_id: 42 });
            assert!(router.active_grab().is_none());

            // 4. ResizeEdge interactive resize (BottomRight corner)
            let rx = origin.0 + target.geometry.frame_rect.width as i32 - 1;
            let ry = origin.1 + target.geometry.frame_rect.height as i32 - 1;
            let resize_start = router.handle_pointer_button(
                rx,
                ry,
                PointerButton::Left,
                ButtonState::Pressed,
                Some(&target),
            );
            assert_eq!(
                resize_start,
                PointerOutcome::ResizeStarted {
                    window_id: 42,
                    edge: ResizeEdge::BottomRight,
                }
            );

            let resize_update = router.handle_pointer_motion(rx + 100, ry + 60, Some(&target));
            assert_eq!(
                resize_update,
                PointerOutcome::ResizeUpdated {
                    window_id: 42,
                    edge: ResizeEdge::BottomRight,
                    frame: Rect::new(
                        origin.0,
                        origin.1,
                        target.geometry.frame_rect.width + 100,
                        target.geometry.frame_rect.height + 60,
                    ),
                }
            );

            let resize_end = router.handle_pointer_button(
                rx + 100,
                ry + 60,
                PointerButton::Left,
                ButtonState::Released,
                Some(&target),
            );
            assert_eq!(resize_end, PointerOutcome::GrabEnded { window_id: 42 });
        }
    }

    #[test]
    fn keyboard_tiling_routing_super_t_and_super_arrows() {
        let manifest = ThemeManifest::plastik_2026();
        let mut router = make_router(&manifest);

        router
            .tiling_mut()
            .add_window(1, 1, Rect::new(50, 50, 500, 400), false);
        router
            .tiling_mut()
            .add_window(2, 1, Rect::new(600, 50, 500, 400), false);

        // Window 2 was added last, so it is focused.
        assert_eq!(router.tiling().focused_window(), Some(2));
        assert_eq!(
            router.tiling().workspace_mode(1),
            WorkspaceLayoutMode::Floating
        );

        let super_mods = KeyModifiers {
            super_key: true,
            ..Default::default()
        };

        // Super+T toggles active workspace to Tiled.
        let toggle_outcome = router.handle_key_press(super_mods, InputKey::KeyT);
        assert!(matches!(
            toggle_outcome,
            KeyDispatchOutcome::Tiling(ActionOutcome::WorkspaceModeChanged {
                workspace: 1,
                mode: WorkspaceLayoutMode::Tiled,
                ..
            })
        ));

        // Super+Left moves focus from window 2 to window 1.
        let focus_outcome = router.handle_key_press(super_mods, InputKey::Left);
        assert_eq!(
            focus_outcome,
            KeyDispatchOutcome::Tiling(ActionOutcome::FocusChanged {
                previous: Some(2),
                current: 1,
            })
        );
        assert_eq!(router.tiling().focused_window(), Some(1));

        // Super+Right moves focus back to window 2.
        let focus_right = router.handle_key_press(super_mods, InputKey::Right);
        assert_eq!(
            focus_right,
            KeyDispatchOutcome::Tiling(ActionOutcome::FocusChanged {
                previous: Some(1),
                current: 2,
            })
        );
    }

    #[test]
    fn global_shortcut_dispatch_krunner_and_power_user_menu() {
        let manifest = ThemeManifest::plastik_2026();
        let mut router = make_router(&manifest);

        // Alt+F2 -> KRunner
        let alt_mods = KeyModifiers {
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            router.handle_key_press(alt_mods, InputKey::F2),
            KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::KRunner)
        );

        // Super+Space -> KRunner
        let super_mods = KeyModifiers {
            super_key: true,
            ..Default::default()
        };
        assert_eq!(
            router.handle_key_press(super_mods, InputKey::Space),
            KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::KRunner)
        );

        // Super+Alt+Space -> PowerUserMenu
        let super_alt_mods = KeyModifiers {
            super_key: true,
            alt: true,
            ..Default::default()
        };
        assert_eq!(
            router.handle_key_press(super_alt_mods, InputKey::Space),
            KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::PowerUserMenu)
        );

        // Super+D -> DictationToggle
        assert_eq!(
            router.handle_key_press(super_mods, InputKey::KeyD),
            KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::DictationToggle)
        );

        // Unbound key -> Unhandled
        assert_eq!(
            router.handle_key_press(KeyModifiers::default(), InputKey::Space),
            KeyDispatchOutcome::Unhandled
        );
    }

    #[test]
    fn xwayland_lazy_start_hook_transitions_from_stopped_on_request() {
        let manifest = ThemeManifest::plastik_2026();
        let tiling = TilingEngine::new(Rect::new(0, 0, 1920, 1080), &manifest.metrics);
        let xwayland = XwaylandManager::new(XwaylandConfig {
            binary: PathBuf::from("/nonexistent/krystal-test-xwayland"),
            ..Default::default()
        });
        let mut router = InputRouter::new(tiling, xwayland);

        assert_eq!(*router.xwayland().state(), XwaylandState::Stopped);

        let err = router
            .handle_xwayland_request(XwaylandLaunchReason::X11ClientConnected)
            .expect_err("nonexistent Xwayland binary should fail cleanly");
        assert!(err.to_string().contains("failed to spawn Xwayland"));
        assert!(matches!(
            router.xwayland().state(),
            XwaylandState::Failed { .. }
        ));
    }

    #[test]
    fn dispatches_default_desktop_close_and_media_keybinds() {
        let manifest = ThemeManifest::plastik_2026();
        let mut router = make_router(&manifest);

        let super_mods = KeyModifiers {
            super_key: true,
            ..Default::default()
        };

        for desktop in 1..=8u32 {
            assert_eq!(
                router.handle_key_press(super_mods, InputKey::Digit(desktop as u8)),
                KeyDispatchOutcome::Action(KeybindAction::SwitchDesktop(desktop))
            );
        }

        assert_eq!(
            router.handle_key_press(super_mods, InputKey::KeyQ),
            KeyDispatchOutcome::Action(KeybindAction::CloseWindow)
        );
        assert_eq!(
            router.handle_key_press(KeyModifiers::default(), InputKey::XF86AudioMute),
            KeyDispatchOutcome::Action(KeybindAction::AudioMute)
        );
    }

    #[test]
    fn dispatches_user_customized_keybinds_rebind_and_unbind() {
        let manifest = ThemeManifest::plastik_2026();
        let mut router = make_router(&manifest);

        let custom = KeybindRegistry::from_conf_str(
            r#"
$mainMod = SUPER
unbind = ALT, F2
unbind = ALT, F4
bind = $mainMod, R, krunner
"#,
            None,
        )
        .expect("parse custom keybinds");
        router.set_keybinds(custom);

        let alt_mods = KeyModifiers {
            alt: true,
            ..Default::default()
        };
        let super_mods = KeyModifiers {
            super_key: true,
            ..Default::default()
        };

        // Alt+F2 and Alt+F4 were unbound
        assert_eq!(
            router.handle_key_press(alt_mods, InputKey::F2),
            KeyDispatchOutcome::Unhandled
        );
        assert_eq!(
            router.handle_key_press(alt_mods, InputKey::F4),
            KeyDispatchOutcome::Unhandled
        );

        // Super+R now dispatches KRunner
        assert_eq!(
            router.handle_key_press(super_mods, InputKey::KeyR),
            KeyDispatchOutcome::GlobalShortcut(GlobalShortcut::KRunner)
        );
    }
}
