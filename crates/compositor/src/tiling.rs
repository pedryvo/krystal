//! Hybrid Stacking (Floating default) + Tiling layout engine for `compositor`.
//!
//! All Server-Side Decoration (SSD) margins, panel exclusive zones, and tiling gaps
//! are derived from [`theme_engine::MetricTokens`] — zero UI geometry is hardcoded.

use std::collections::HashMap;

use krystal_protocol::TileDirection;
use theme_engine::MetricTokens;

/// Unique compositor window identifier.
pub type WindowId = u64;

/// Virtual workspace identifier (1-indexed by convention in `krystal`).
pub type WorkspaceId = u32;

/// Axis-aligned integer rectangle in logical compositor coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// Creates a new rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Right edge X coordinate (`x + width`).
    #[must_use]
    pub fn right(self) -> i32 {
        self.x.saturating_add(self.width as i32)
    }

    /// Bottom edge Y coordinate (`y + height`).
    #[must_use]
    pub fn bottom(self) -> i32 {
        self.y.saturating_add(self.height as i32)
    }

    /// Center point `(cx, cy)` of the rectangle.
    #[must_use]
    pub fn center(self) -> (i32, i32) {
        (
            self.x.saturating_add((self.width / 2) as i32),
            self.y.saturating_add((self.height / 2) as i32),
        )
    }

    /// Returns `true` if `self` and `other` have a non-empty intersection.
    #[must_use]
    pub fn intersects(self, other: Self) -> bool {
        self.width > 0
            && self.height > 0
            && other.width > 0
            && other.height > 0
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    /// Returns `true` if `self` is completely contained within `bounds`.
    #[must_use]
    pub fn is_within(self, bounds: Self) -> bool {
        self.x >= bounds.x
            && self.y >= bounds.y
            && self.right() <= bounds.right()
            && self.bottom() <= bounds.bottom()
    }

    /// Insets this rectangle by `margins`, clamping width/height so they never underflow.
    #[must_use]
    pub fn inset_by(self, margins: SsdMargins) -> Self {
        let horiz = margins.left.saturating_add(margins.right);
        let vert = margins.top.saturating_add(margins.bottom);
        Self {
            x: self.x.saturating_add(margins.left as i32),
            y: self.y.saturating_add(margins.top as i32),
            width: self.width.saturating_sub(horiz),
            height: self.height.saturating_sub(vert),
        }
    }
}

/// Reserved screen edge zones (e.g., `shell-kicker` docked at the bottom).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExclusiveZone {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

impl ExclusiveZone {
    /// Derives the bottom exclusive zone for `shell-kicker` from `theme-engine` metrics.
    #[must_use]
    pub fn from_kicker_theme(metrics: &MetricTokens) -> Self {
        Self {
            bottom: metrics.panel_height.round().max(0.0) as u32,
            ..Self::default()
        }
    }

    /// Computes the usable workarea inside `output` after subtracting all reserved edges.
    #[must_use]
    pub fn usable_workarea(self, output: Rect) -> Rect {
        let horiz = self.left.saturating_add(self.right);
        let vert = self.top.saturating_add(self.bottom);
        Rect {
            x: output.x.saturating_add(self.left as i32),
            y: output.y.saturating_add(self.top as i32),
            width: output.width.saturating_sub(horiz),
            height: output.height.saturating_sub(vert),
        }
    }
}

/// Server-Side Decoration (SSD) frame insets sourced from `theme-engine`.
///
/// The compositor allocates each window an outer `frame` rectangle; the inner
/// `client` surface rectangle is inset by these margins so titlebars and borders
/// never overlap adjacent tiled windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SsdMargins {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

impl SsdMargins {
    /// Derives SSD titlebar and border insets from [`MetricTokens`].
    #[must_use]
    pub fn from_theme(metrics: &MetricTokens) -> Self {
        let border = metrics.border_width.round().max(0.0) as u32;
        let titlebar = metrics.titlebar_height.round().max(0.0) as u32;
        Self {
            top: titlebar.saturating_add(border),
            bottom: border,
            left: border,
            right: border,
        }
    }
}

/// Layout mode for a single virtual workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WorkspaceLayoutMode {
    /// Classic KDE 3.5 stacking/floating mode (default).
    #[default]
    Floating,
    /// Automatic non-overlapping tiling mode.
    Tiled,
}

/// Tiling algorithm used when a workspace is in [`WorkspaceLayoutMode::Tiled`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TilingAlgorithm {
    /// One master pane on the left, remaining windows stacked vertically on the right.
    #[default]
    MasterStack,
    /// Recursive Binary Space Partitioning alternating horizontal/vertical splits.
    Bsp,
}

/// Computed outer SSD frame and inner client surface rectangles for a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowLayoutRect {
    pub window_id: WindowId,
    /// Outer decorated frame rect (SSD titlebar + borders + client).
    pub frame: Rect,
    /// Inner `xdg_toplevel` client rect inset by [`SsdMargins`].
    pub client: Rect,
}

/// Tracked window state inside the hybrid layout engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedWindow {
    pub id: WindowId,
    pub workspace: WorkspaceId,
    /// Per-window floating override (always honored, even in `Tiled` workspaces).
    pub floating: bool,
    /// Saved floating geometry, preserved across `Tiled` <-> `Floating` transitions.
    pub floating_frame: Rect,
    /// Currently active outer SSD frame rect.
    pub current_frame: Rect,
    /// Currently active inner client surface rect.
    pub current_client: Rect,
}

/// Per-workspace layout state.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspaceState {
    pub id: WorkspaceId,
    pub mode: WorkspaceLayoutMode,
    pub algorithm: TilingAlgorithm,
    /// Ratio of the master pane width in `[0.2, 0.8]` (used by Master-Stack).
    pub master_ratio: f32,
    /// Ordered list of windows belonging to this workspace (tiling order).
    pub windows: Vec<WindowId>,
    /// Currently focused window on this workspace, if any.
    pub focused: Option<WindowId>,
}

impl WorkspaceState {
    /// Creates a new workspace in the default [`WorkspaceLayoutMode::Floating`] mode.
    #[must_use]
    pub fn new(id: WorkspaceId) -> Self {
        Self {
            id,
            mode: WorkspaceLayoutMode::Floating,
            algorithm: TilingAlgorithm::MasterStack,
            master_ratio: 0.55,
            windows: Vec::new(),
            focused: None,
        }
    }
}

/// Cardinal direction for focus navigation, window swapping, and half-screen snapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl TryFrom<TileDirection> for Direction {
    type Error = ();

    fn try_from(value: TileDirection) -> Result<Self, Self::Error> {
        match value {
            TileDirection::Left => Ok(Self::Left),
            TileDirection::Right => Ok(Self::Right),
            TileDirection::Up => Ok(Self::Up),
            TileDirection::Down => Ok(Self::Down),
            TileDirection::Grid | TileDirection::MasterStack => Err(()),
        }
    }
}

/// Modifier state for compositor keybinding dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct KeyModifiers {
    pub super_key: bool,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

/// Logical key symbols handled by the tiling/window-management keybinder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Left,
    Right,
    Up,
    Down,
    KeyT,
    KeyF,
}

/// High-level action produced by keybinding translation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// `Super + Arrow`: move focus to the nearest window in `Direction`.
    FocusDirection(Direction),
    /// `Super + Shift + Arrow`: swap in tiled mode, or snap to half-screen in floating mode.
    MoveOrSnap(Direction),
    /// `Super + T`: toggle active workspace between `Floating` and `Tiled`.
    ToggleWorkspaceTiling,
    /// `Super + F`: toggle focused window between floating and tiled.
    ToggleWindowFloating,
}

/// Outcome returned after executing a [`KeyAction`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    /// No-op (e.g., no focused window or no neighbor in that direction).
    NoOp,
    /// Focus moved from `previous` to `current`.
    FocusChanged {
        previous: Option<WindowId>,
        current: WindowId,
    },
    /// Workspace layout mode toggled and windows re-laid out.
    WorkspaceModeChanged {
        workspace: WorkspaceId,
        mode: WorkspaceLayoutMode,
        updated: Vec<WindowLayoutRect>,
    },
    /// Focused window floating state toggled and layout updated.
    WindowFloatingChanged {
        window_id: WindowId,
        floating: bool,
        updated: Vec<WindowLayoutRect>,
    },
    /// Window(s) moved, snapped, or swapped.
    LayoutUpdated(Vec<WindowLayoutRect>),
}

/// Translates a key press with modifiers into a [`KeyAction`], if bound.
#[must_use]
pub const fn match_keybinding(mods: KeyModifiers, key: KeyCode) -> Option<KeyAction> {
    if !mods.super_key || mods.ctrl || mods.alt {
        return None;
    }

    match (mods.shift, key) {
        (false, KeyCode::Left) => Some(KeyAction::FocusDirection(Direction::Left)),
        (false, KeyCode::Right) => Some(KeyAction::FocusDirection(Direction::Right)),
        (false, KeyCode::Up) => Some(KeyAction::FocusDirection(Direction::Up)),
        (false, KeyCode::Down) => Some(KeyAction::FocusDirection(Direction::Down)),
        (true, KeyCode::Left) => Some(KeyAction::MoveOrSnap(Direction::Left)),
        (true, KeyCode::Right) => Some(KeyAction::MoveOrSnap(Direction::Right)),
        (true, KeyCode::Up) => Some(KeyAction::MoveOrSnap(Direction::Up)),
        (true, KeyCode::Down) => Some(KeyAction::MoveOrSnap(Direction::Down)),
        (false, KeyCode::KeyT) => Some(KeyAction::ToggleWorkspaceTiling),
        (false, KeyCode::KeyF) => Some(KeyAction::ToggleWindowFloating),
        (true, KeyCode::KeyT | KeyCode::KeyF) => None,
    }
}

/// Computes non-overlapping outer frame rectangles for `count` windows inside `workarea`.
#[must_use]
pub fn solve_tiling_rects(
    workarea: Rect,
    count: usize,
    algorithm: TilingAlgorithm,
    master_ratio: f32,
    gap: u32,
) -> Vec<Rect> {
    if count == 0 || workarea.width == 0 || workarea.height == 0 {
        return Vec::new();
    }
    if count == 1 {
        return vec![workarea];
    }

    match algorithm {
        TilingAlgorithm::MasterStack => solve_master_stack(workarea, count, master_ratio, gap),
        TilingAlgorithm::Bsp => {
            let mut out = Vec::with_capacity(count);
            solve_bsp_recursive(workarea, count, 0, gap, &mut out);
            out
        }
    }
}

fn solve_master_stack(workarea: Rect, count: usize, master_ratio: f32, gap: u32) -> Vec<Rect> {
    let ratio = master_ratio.clamp(0.2, 0.8);
    let usable_w = workarea.width.saturating_sub(gap);
    let master_w = ((usable_w as f32) * ratio).round().max(1.0) as u32;
    let master_w = master_w.min(usable_w.max(1));
    let stack_w = usable_w.saturating_sub(master_w);

    let mut rects = Vec::with_capacity(count);
    rects.push(Rect::new(workarea.x, workarea.y, master_w, workarea.height));

    let stack_count = count - 1;
    let stack_x = workarea
        .x
        .saturating_add(master_w as i32)
        .saturating_add(gap as i32);
    let total_stack_gaps = gap.saturating_mul((stack_count - 1) as u32);
    let avail_h = workarea.height.saturating_sub(total_stack_gaps);
    let base_h = avail_h / stack_count as u32;
    let remainder = avail_h % stack_count as u32;

    let mut cur_y = workarea.y;
    for idx in 0..stack_count {
        let extra = u32::from((idx as u32) < remainder);
        let h = base_h.saturating_add(extra);
        rects.push(Rect::new(stack_x, cur_y, stack_w, h));
        cur_y = cur_y.saturating_add(h as i32).saturating_add(gap as i32);
    }

    rects
}

fn solve_bsp_recursive(area: Rect, count: usize, depth: usize, gap: u32, out: &mut Vec<Rect>) {
    if count == 0 {
        return;
    }
    if count == 1 {
        out.push(area);
        return;
    }

    let first_count = count / 2;
    let second_count = count - first_count;
    let split_horizontal = if area.width == area.height {
        depth.is_multiple_of(2)
    } else {
        area.width > area.height
    };

    if split_horizontal {
        let usable_w = area.width.saturating_sub(gap);
        let left_w = usable_w / 2;
        let right_w = usable_w.saturating_sub(left_w);
        let left_area = Rect::new(area.x, area.y, left_w, area.height);
        let right_area = Rect::new(
            area.x
                .saturating_add(left_w as i32)
                .saturating_add(gap as i32),
            area.y,
            right_w,
            area.height,
        );
        solve_bsp_recursive(left_area, first_count, depth + 1, gap, out);
        solve_bsp_recursive(right_area, second_count, depth + 1, gap, out);
    } else {
        let usable_h = area.height.saturating_sub(gap);
        let top_h = usable_h / 2;
        let bottom_h = usable_h.saturating_sub(top_h);
        let top_area = Rect::new(area.x, area.y, area.width, top_h);
        let bottom_area = Rect::new(
            area.x,
            area.y
                .saturating_add(top_h as i32)
                .saturating_add(gap as i32),
            area.width,
            bottom_h,
        );
        solve_bsp_recursive(top_area, first_count, depth + 1, gap, out);
        solve_bsp_recursive(bottom_area, second_count, depth + 1, gap, out);
    }
}

/// Hybrid Stacking + Tiling compositor layout engine.
#[derive(Debug, Clone)]
pub struct TilingEngine {
    output_geometry: Rect,
    exclusive_zone: ExclusiveZone,
    ssd_margins: SsdMargins,
    tiling_gap: u32,
    active_workspace: WorkspaceId,
    workspaces: HashMap<WorkspaceId, WorkspaceState>,
    windows: HashMap<WindowId, ManagedWindow>,
}

impl TilingEngine {
    /// Creates a new hybrid layout engine using geometry metrics from `theme-engine`.
    #[must_use]
    pub fn new(output_geometry: Rect, metrics: &MetricTokens) -> Self {
        let mut workspaces = HashMap::new();
        workspaces.insert(1, WorkspaceState::new(1));
        Self {
            output_geometry,
            exclusive_zone: ExclusiveZone::from_kicker_theme(metrics),
            ssd_margins: SsdMargins::from_theme(metrics),
            tiling_gap: metrics.padding.round().max(0.0) as u32,
            active_workspace: 1,
            workspaces,
            windows: HashMap::new(),
        }
    }

    /// Returns the usable workarea after subtracting the `shell-kicker` exclusive zone.
    #[must_use]
    pub fn usable_workarea(&self) -> Rect {
        self.exclusive_zone.usable_workarea(self.output_geometry)
    }

    /// Returns the SSD margins derived from `theme-engine`.
    #[must_use]
    pub const fn ssd_margins(&self) -> SsdMargins {
        self.ssd_margins
    }

    /// Updates the output geometry (e.g. on display resize) and re-layouts the active workspace.
    pub fn set_output_geometry(&mut self, output_geometry: Rect) -> Vec<WindowLayoutRect> {
        self.output_geometry = output_geometry;
        self.relayout_workspace(self.active_workspace)
    }

    /// Sets the focused window on the active workspace if it exists there.
    pub fn set_focused_window(&mut self, id: WindowId) -> bool {
        let Some(ws_id) = self.windows.get(&id).map(|w| w.workspace) else {
            return false;
        };
        self.active_workspace = ws_id;
        if let Some(ws) = self.workspaces.get_mut(&ws_id) {
            ws.focused = Some(id);
            true
        } else {
            false
        }
    }

    /// Updates theme-derived metrics (e.g. on theme hot-reload) and re-layouts the active workspace.
    pub fn apply_theme_metrics(&mut self, metrics: &MetricTokens) -> Vec<WindowLayoutRect> {
        self.exclusive_zone = ExclusiveZone::from_kicker_theme(metrics);
        self.ssd_margins = SsdMargins::from_theme(metrics);
        self.tiling_gap = metrics.padding.round().max(0.0) as u32;
        self.relayout_workspace(self.active_workspace)
    }

    /// Sets the tiling algorithm for `workspace` and re-layouts if it is in `Tiled` mode.
    pub fn set_workspace_algorithm(
        &mut self,
        workspace: WorkspaceId,
        algorithm: TilingAlgorithm,
    ) -> Vec<WindowLayoutRect> {
        let ws = self
            .workspaces
            .entry(workspace)
            .or_insert_with(|| WorkspaceState::new(workspace));
        ws.algorithm = algorithm;
        self.relayout_workspace(workspace)
    }

    /// Returns the current layout mode of `workspace`.
    #[must_use]
    pub fn workspace_mode(&self, workspace: WorkspaceId) -> WorkspaceLayoutMode {
        self.workspaces
            .get(&workspace)
            .map_or(WorkspaceLayoutMode::Floating, |ws| ws.mode)
    }

    /// Returns the active workspace ID.
    #[must_use]
    pub const fn active_workspace(&self) -> WorkspaceId {
        self.active_workspace
    }

    /// Switches the active workspace, creating it in default `Floating` mode if needed.
    pub fn switch_workspace(&mut self, workspace: WorkspaceId) {
        self.workspaces
            .entry(workspace)
            .or_insert_with(|| WorkspaceState::new(workspace));
        self.active_workspace = workspace;
    }

    /// Adds a new window with its initial floating outer frame rectangle and focuses it.
    pub fn add_window(
        &mut self,
        id: WindowId,
        workspace: WorkspaceId,
        initial_frame: Rect,
        floating: bool,
    ) -> Vec<WindowLayoutRect> {
        let clamped_frame = self.clamp_frame_to_workarea(initial_frame);
        let client = clamped_frame.inset_by(self.ssd_margins);
        self.windows.insert(
            id,
            ManagedWindow {
                id,
                workspace,
                floating,
                floating_frame: clamped_frame,
                current_frame: clamped_frame,
                current_client: client,
            },
        );

        let ws = self
            .workspaces
            .entry(workspace)
            .or_insert_with(|| WorkspaceState::new(workspace));
        if !ws.windows.contains(&id) {
            ws.windows.push(id);
        }
        ws.focused = Some(id);

        self.relayout_workspace(workspace)
    }

    /// Removes a window and re-layouts its workspace.
    pub fn remove_window(&mut self, id: WindowId) -> Vec<WindowLayoutRect> {
        let Some(win) = self.windows.remove(&id) else {
            return Vec::new();
        };
        if let Some(ws) = self.workspaces.get_mut(&win.workspace) {
            ws.windows.retain(|&w| w != id);
            if ws.focused == Some(id) {
                ws.focused = ws.windows.last().copied();
            }
        }
        self.relayout_workspace(win.workspace)
    }

    /// Returns a reference to a managed window.
    #[must_use]
    pub fn window(&self, id: WindowId) -> Option<&ManagedWindow> {
        self.windows.get(&id)
    }

    /// Returns the currently focused window ID on the active workspace.
    #[must_use]
    pub fn focused_window(&self) -> Option<WindowId> {
        self.workspaces
            .get(&self.active_workspace)
            .and_then(|ws| ws.focused)
    }

    /// Handles a raw keybinding event (`mods`, `key`) on the active workspace.
    pub fn handle_key_event(&mut self, mods: KeyModifiers, key: KeyCode) -> ActionOutcome {
        match match_keybinding(mods, key) {
            Some(action) => self.handle_action(action),
            None => ActionOutcome::NoOp,
        }
    }

    /// Executes a [`KeyAction`] on the active workspace.
    pub fn handle_action(&mut self, action: KeyAction) -> ActionOutcome {
        match action {
            KeyAction::FocusDirection(dir) => self.focus_in_direction(dir),
            KeyAction::MoveOrSnap(dir) => self.move_or_snap_focused(dir),
            KeyAction::ToggleWorkspaceTiling => self.toggle_workspace_tiling(),
            KeyAction::ToggleWindowFloating => self.toggle_focused_floating(),
        }
    }

    /// Toggles the active workspace between [`WorkspaceLayoutMode::Floating`] and
    /// [`WorkspaceLayoutMode::Tiled`].
    pub fn toggle_workspace_tiling(&mut self) -> ActionOutcome {
        let ws_id = self.active_workspace;
        let ws = self
            .workspaces
            .entry(ws_id)
            .or_insert_with(|| WorkspaceState::new(ws_id));
        ws.mode = match ws.mode {
            WorkspaceLayoutMode::Floating => WorkspaceLayoutMode::Tiled,
            WorkspaceLayoutMode::Tiled => WorkspaceLayoutMode::Floating,
        };
        let mode = ws.mode;
        let updated = self.relayout_workspace(ws_id);
        ActionOutcome::WorkspaceModeChanged {
            workspace: ws_id,
            mode,
            updated,
        }
    }

    /// Toggles the focused window's `floating` flag on the active workspace.
    pub fn toggle_focused_floating(&mut self) -> ActionOutcome {
        let Some(focused_id) = self.focused_window() else {
            return ActionOutcome::NoOp;
        };
        let Some(win) = self.windows.get_mut(&focused_id) else {
            return ActionOutcome::NoOp;
        };
        win.floating = !win.floating;
        let floating = win.floating;
        let ws_id = win.workspace;
        let updated = self.relayout_workspace(ws_id);
        ActionOutcome::WindowFloatingChanged {
            window_id: focused_id,
            floating,
            updated,
        }
    }

    /// Moves focus to the nearest window in `dir` on the active workspace.
    pub fn focus_in_direction(&mut self, dir: Direction) -> ActionOutcome {
        let Some(ws) = self.workspaces.get(&self.active_workspace) else {
            return ActionOutcome::NoOp;
        };
        let Some(current_id) = ws.focused else {
            return ActionOutcome::NoOp;
        };
        let Some(target_id) = self.find_neighbor(current_id, dir) else {
            return ActionOutcome::NoOp;
        };

        if let Some(ws_mut) = self.workspaces.get_mut(&self.active_workspace) {
            ws_mut.focused = Some(target_id);
        }

        ActionOutcome::FocusChanged {
            previous: Some(current_id),
            current: target_id,
        }
    }

    /// In `Tiled` mode (for non-floating windows), swaps the focused window with its
    /// neighbor in `dir`. In `Floating` mode (or for a floating window), snaps the
    /// window to the corresponding half of the usable workarea.
    pub fn move_or_snap_focused(&mut self, dir: Direction) -> ActionOutcome {
        let Some(focused_id) = self.focused_window() else {
            return ActionOutcome::NoOp;
        };
        let ws_id = self.active_workspace;
        let is_ws_tiled = self.workspace_mode(ws_id) == WorkspaceLayoutMode::Tiled;
        let is_win_floating = self.windows.get(&focused_id).is_none_or(|w| w.floating);

        if is_ws_tiled && !is_win_floating {
            let Some(neighbor_id) = self.find_neighbor(focused_id, dir) else {
                return ActionOutcome::NoOp;
            };
            if let Some(ws) = self.workspaces.get_mut(&ws_id) {
                let pos_a = ws.windows.iter().position(|&id| id == focused_id);
                let pos_b = ws.windows.iter().position(|&id| id == neighbor_id);
                if let (Some(a), Some(b)) = (pos_a, pos_b) {
                    ws.windows.swap(a, b);
                }
            }
            let updated = self.relayout_workspace(ws_id);
            return ActionOutcome::LayoutUpdated(updated);
        }

        let snap_rect = self.half_screen_snap_rect(dir);
        let client_rect = snap_rect.inset_by(self.ssd_margins);
        if let Some(win) = self.windows.get_mut(&focused_id) {
            win.floating_frame = snap_rect;
            win.current_frame = snap_rect;
            win.current_client = client_rect;
            return ActionOutcome::LayoutUpdated(vec![WindowLayoutRect {
                window_id: focused_id,
                frame: snap_rect,
                client: client_rect,
            }]);
        }

        ActionOutcome::NoOp
    }

    /// Recomputes layout rectangles for all windows on `workspace`.
    pub fn relayout_workspace(&mut self, workspace: WorkspaceId) -> Vec<WindowLayoutRect> {
        let Some(ws) = self.workspaces.get(&workspace).cloned() else {
            return Vec::new();
        };

        let workarea = self.usable_workarea();
        let mut results = Vec::with_capacity(ws.windows.len());

        if ws.mode == WorkspaceLayoutMode::Floating {
            for &id in &ws.windows {
                if let Some(win) = self.windows.get_mut(&id) {
                    let frame = win.floating_frame;
                    let client = frame.inset_by(self.ssd_margins);
                    win.current_frame = frame;
                    win.current_client = client;
                    results.push(WindowLayoutRect {
                        window_id: id,
                        frame,
                        client,
                    });
                }
            }
            return results;
        }

        let mut tiled_ids = Vec::new();
        let mut floating_ids = Vec::new();
        for &id in &ws.windows {
            if self.windows.get(&id).is_some_and(|w| !w.floating) {
                tiled_ids.push(id);
            } else {
                floating_ids.push(id);
            }
        }

        let tiled_rects = solve_tiling_rects(
            workarea,
            tiled_ids.len(),
            ws.algorithm,
            ws.master_ratio,
            self.tiling_gap,
        );

        for (id, frame) in tiled_ids.into_iter().zip(tiled_rects) {
            let client = frame.inset_by(self.ssd_margins);
            if let Some(win) = self.windows.get_mut(&id) {
                win.current_frame = frame;
                win.current_client = client;
            }
            results.push(WindowLayoutRect {
                window_id: id,
                frame,
                client,
            });
        }

        for id in floating_ids {
            if let Some(win) = self.windows.get_mut(&id) {
                let frame = win.floating_frame;
                let client = frame.inset_by(self.ssd_margins);
                win.current_frame = frame;
                win.current_client = client;
                results.push(WindowLayoutRect {
                    window_id: id,
                    frame,
                    client,
                });
            }
        }

        results
    }

    fn find_neighbor(&self, source_id: WindowId, dir: Direction) -> Option<WindowId> {
        let ws = self.workspaces.get(&self.active_workspace)?;
        let source = self.windows.get(&source_id)?;
        let (sx, sy) = source.current_frame.center();

        let mut best: Option<(i64, WindowId)> = None;
        for &cand_id in &ws.windows {
            if cand_id == source_id {
                continue;
            }
            let Some(cand) = self.windows.get(&cand_id) else {
                continue;
            };
            let (cx, cy) = cand.current_frame.center();
            let dx = i64::from(cx) - i64::from(sx);
            let dy = i64::from(cy) - i64::from(sy);

            let (primary, secondary) = match dir {
                Direction::Left if dx < 0 => (-dx, dy.abs()),
                Direction::Right if dx > 0 => (dx, dy.abs()),
                Direction::Up if dy < 0 => (-dy, dx.abs()),
                Direction::Down if dy > 0 => (dy, dx.abs()),
                _ => continue,
            };

            let score = primary + secondary * 2;
            if best.is_none_or(|(best_score, _)| score < best_score) {
                best = Some((score, cand_id));
            }
        }

        best.map(|(_, id)| id)
    }

    fn half_screen_snap_rect(&self, dir: Direction) -> Rect {
        let workarea = self.usable_workarea();
        let half_w = workarea.width / 2;
        let half_h = workarea.height / 2;
        match dir {
            Direction::Left => Rect::new(workarea.x, workarea.y, half_w, workarea.height),
            Direction::Right => Rect::new(
                workarea.x.saturating_add(half_w as i32),
                workarea.y,
                workarea.width.saturating_sub(half_w),
                workarea.height,
            ),
            Direction::Up => Rect::new(workarea.x, workarea.y, workarea.width, half_h),
            Direction::Down => Rect::new(
                workarea.x,
                workarea.y.saturating_add(half_h as i32),
                workarea.width,
                workarea.height.saturating_sub(half_h),
            ),
        }
    }

    fn clamp_frame_to_workarea(&self, frame: Rect) -> Rect {
        let workarea = self.usable_workarea();
        let max_x = workarea.right().saturating_sub(frame.width as i32);
        let max_y = workarea.bottom().saturating_sub(frame.height as i32);
        Rect {
            x: frame.x.clamp(workarea.x, max_x.max(workarea.x)),
            y: frame.y.clamp(workarea.y, max_y.max(workarea.y)),
            width: frame.width.min(workarea.width),
            height: frame.height.min(workarea.height),
        }
    }
}

#[cfg(test)]
mod tests {
    use theme_engine::ThemeManifest;

    use super::*;

    fn default_metrics() -> MetricTokens {
        ThemeManifest::plastik_2026().metrics
    }

    fn full_hd_output() -> Rect {
        Rect::new(0, 0, 1920, 1080)
    }

    #[test]
    fn floating_mode_is_default_and_preserves_geometry() {
        let metrics = default_metrics();
        let mut engine = TilingEngine::new(full_hd_output(), &metrics);
        assert_eq!(engine.workspace_mode(1), WorkspaceLayoutMode::Floating);

        let initial_a = Rect::new(120, 90, 800, 600);
        let initial_b = Rect::new(400, 220, 640, 480);
        engine.add_window(1, 1, initial_a, false);
        engine.add_window(2, 1, initial_b, false);

        assert_eq!(engine.window(1).unwrap().current_frame, initial_a);
        assert_eq!(engine.window(2).unwrap().current_frame, initial_b);

        // Toggle to Tiled, then back to Floating: original floating rects must be restored.
        let _ = engine.toggle_workspace_tiling();
        assert_eq!(engine.workspace_mode(1), WorkspaceLayoutMode::Tiled);
        assert_ne!(engine.window(1).unwrap().current_frame, initial_a);

        let _ = engine.toggle_workspace_tiling();
        assert_eq!(engine.workspace_mode(1), WorkspaceLayoutMode::Floating);
        assert_eq!(engine.window(1).unwrap().current_frame, initial_a);
        assert_eq!(engine.window(2).unwrap().current_frame, initial_b);
    }

    #[test]
    fn tiled_rects_for_1_to_4_windows_respect_exclusive_zone_and_ssd_margins() {
        let metrics = default_metrics();
        let expected_panel_h = metrics.panel_height.round() as u32;
        let expected_ssd = SsdMargins::from_theme(&metrics);

        for algorithm in [TilingAlgorithm::MasterStack, TilingAlgorithm::Bsp] {
            for count in 1..=4 {
                let mut engine = TilingEngine::new(full_hd_output(), &metrics);
                engine.set_workspace_algorithm(1, algorithm);
                let _ = engine.toggle_workspace_tiling();

                let workarea = engine.usable_workarea();
                assert_eq!(workarea.height, 1080 - expected_panel_h);
                assert_eq!(workarea.bottom(), 1080 - expected_panel_h as i32);

                for id in 1..=count as u64 {
                    engine.add_window(id, 1, Rect::new(50, 50, 500, 400), false);
                }

                let frames: Vec<Rect> = (1..=count as u64)
                    .map(|id| engine.window(id).unwrap().current_frame)
                    .collect();

                for (idx, frame) in frames.iter().enumerate() {
                    assert!(
                        frame.is_within(workarea),
                        "algo={algorithm:?} count={count} win={idx} frame={frame:?} outside workarea={workarea:?}"
                    );
                    assert!(frame.width > 0 && frame.height > 0);

                    let win = engine.window((idx + 1) as u64).unwrap();
                    assert_eq!(win.current_client, frame.inset_by(expected_ssd));
                    assert_eq!(
                        win.current_client.width,
                        frame.width - expected_ssd.left - expected_ssd.right
                    );
                    assert_eq!(
                        win.current_client.height,
                        frame.height - expected_ssd.top - expected_ssd.bottom
                    );
                }

                for i in 0..frames.len() {
                    for j in (i + 1)..frames.len() {
                        assert!(
                            !frames[i].intersects(frames[j]),
                            "algo={algorithm:?} count={count} overlap between {i} ({:?}) and {j} ({:?})",
                            frames[i],
                            frames[j]
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn super_f_toggles_floating_window_above_tiled_workspace() {
        let metrics = default_metrics();
        let mut engine = TilingEngine::new(full_hd_output(), &metrics);
        let float_rect = Rect::new(200, 150, 700, 500);
        engine.add_window(1, 1, Rect::new(0, 0, 500, 500), false);
        engine.add_window(2, 1, float_rect, false);

        // Toggle workspace to Tiled (window 2 is focused).
        let _ = engine.handle_key_event(
            KeyModifiers {
                super_key: true,
                ..Default::default()
            },
            KeyCode::KeyT,
        );
        assert_eq!(engine.workspace_mode(1), WorkspaceLayoutMode::Tiled);
        let workarea = engine.usable_workarea();
        assert!(engine.window(1).unwrap().current_frame.width < workarea.width);

        // Super+F floats window 2 back to its floating_frame, so window 1 takes full workarea.
        let outcome = engine.handle_key_event(
            KeyModifiers {
                super_key: true,
                ..Default::default()
            },
            KeyCode::KeyF,
        );
        assert!(matches!(
            outcome,
            ActionOutcome::WindowFloatingChanged {
                window_id: 2,
                floating: true,
                ..
            }
        ));
        assert_eq!(engine.window(2).unwrap().current_frame, float_rect);
        assert_eq!(engine.window(1).unwrap().current_frame, workarea);
    }

    #[test]
    fn directional_focus_navigation_and_snap() {
        let metrics = default_metrics();
        let mut engine = TilingEngine::new(full_hd_output(), &metrics);
        let _ = engine.toggle_workspace_tiling();

        // Add 3 windows in Master-Stack:
        // 1 = Left Master, 2 = Top-Right, 3 = Bottom-Right.
        engine.add_window(1, 1, Rect::new(0, 0, 400, 400), false);
        engine.add_window(2, 1, Rect::new(0, 0, 400, 400), false);
        engine.add_window(3, 1, Rect::new(0, 0, 400, 400), false);
        assert_eq!(engine.focused_window(), Some(3));

        let super_only = KeyModifiers {
            super_key: true,
            ..Default::default()
        };

        // Super+Up from 3 -> 2
        assert_eq!(
            engine.handle_key_event(super_only, KeyCode::Up),
            ActionOutcome::FocusChanged {
                previous: Some(3),
                current: 2,
            }
        );

        // Super+Left from 2 -> 1
        assert_eq!(
            engine.handle_key_event(super_only, KeyCode::Left),
            ActionOutcome::FocusChanged {
                previous: Some(2),
                current: 1,
            }
        );

        // Super+Right from 1 -> 2 or 3
        let right_outcome = engine.handle_key_event(super_only, KeyCode::Right);
        assert!(matches!(
            right_outcome,
            ActionOutcome::FocusChanged {
                previous: Some(1),
                current: 2 | 3
            }
        ));

        // Switch back to Floating and test Super+Shift+Left snap
        let _ = engine.handle_key_event(super_only, KeyCode::KeyT);
        let super_shift = KeyModifiers {
            super_key: true,
            shift: true,
            ..Default::default()
        };
        let snap_outcome = engine.handle_key_event(super_shift, KeyCode::Left);
        assert!(matches!(snap_outcome, ActionOutcome::LayoutUpdated(_)));
        let workarea = engine.usable_workarea();
        let focused = engine.window(engine.focused_window().unwrap()).unwrap();
        assert_eq!(
            focused.current_frame,
            Rect::new(workarea.x, workarea.y, workarea.width / 2, workarea.height)
        );
    }
}
