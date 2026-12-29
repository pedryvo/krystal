//! Taskbar & workspace switcher model for `shell-kicker`.
//!
//! Consumes `wlr-foreign-toplevel-management` lifecycle events, computes
//! HiDPI-aware taskbar and workspace pager button geometries using
//! `theme_engine::RenderContext` and `MetricTokens`, and resolves
//! click-to-focus / click-to-toggle-minimize actions.

use std::collections::HashMap;

use theme_engine::{RenderContext, RenderRect, ScaledMetrics, ThemeManifest};

/// Unique handle identifier for a foreign toplevel window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ToplevelId(pub u64);

/// Window state flags reported by `zwlr_foreign_toplevel_handle_v1::state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToplevelState {
    pub activated: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub fullscreen: bool,
}

/// Events emitted by a `wlr-foreign-toplevel-management` Wayland client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForeignToplevelEvent {
    /// A new foreign toplevel handle was announced by the compositor.
    Created { id: ToplevelId },
    /// The toplevel's window title changed (`zwlr_foreign_toplevel_handle_v1::title`).
    TitleUpdated { id: ToplevelId, title: String },
    /// The toplevel's application ID changed (`zwlr_foreign_toplevel_handle_v1::app_id`).
    AppIdUpdated { id: ToplevelId, app_id: String },
    /// The toplevel's state flags changed (`zwlr_foreign_toplevel_handle_v1::state`).
    StateChanged {
        id: ToplevelId,
        state: ToplevelState,
    },
    /// Workspace assignment updated for the toplevel (1-indexed).
    WorkspaceUpdated { id: ToplevelId, workspace: u32 },
    /// Atomic state commit marker (`zwlr_foreign_toplevel_handle_v1::done`).
    Done { id: ToplevelId },
    /// The toplevel was closed (`zwlr_foreign_toplevel_handle_v1::closed`).
    Closed { id: ToplevelId },
}

/// Visual state classification for a taskbar or pager button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskVisualState {
    Active,
    Normal,
    Minimized,
}

/// Tracked metadata for a single foreign toplevel window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToplevelEntry {
    pub id: ToplevelId,
    pub title: String,
    pub app_id: String,
    pub state: ToplevelState,
    pub workspace: u32,
    pub order: u64,
}

impl ToplevelEntry {
    /// Returns the visual state derived from `activated` and `minimized` flags.
    pub fn visual_state(&self) -> TaskVisualState {
        if self.state.minimized {
            TaskVisualState::Minimized
        } else if self.state.activated {
            TaskVisualState::Active
        } else {
            TaskVisualState::Normal
        }
    }
}

/// Theme-derived visual tokens for rendering a taskbar or pager button.
///
/// All colors, radii, borders, shadows, and typography are sourced directly from
/// `ThemeManifest` and scaled by `RenderContext`.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskButtonVisualTokens {
    pub state: TaskVisualState,
    pub background: String,
    pub foreground: String,
    pub border: String,
    pub shadow: String,
    pub corner_radius_px: f32,
    pub border_width_px: f32,
    pub icon_size_px: u32,
    pub font_family: String,
    pub font_size_px: f32,
}

impl TaskButtonVisualTokens {
    /// Resolves visual tokens from the active `ThemeManifest` and `RenderContext`.
    pub fn from_theme(
        manifest: &ThemeManifest,
        ctx: &RenderContext,
        state: TaskVisualState,
    ) -> Self {
        let scaled = ScaledMetrics::from_manifest(manifest, ctx);
        let (background, foreground) = match state {
            TaskVisualState::Active => (
                manifest.colors.titlebar_active.clone(),
                manifest.colors.highlight.clone(),
            ),
            TaskVisualState::Normal => (
                manifest.colors.surface.clone(),
                manifest.colors.text.clone(),
            ),
            TaskVisualState::Minimized => (
                manifest.colors.panel.clone(),
                manifest.colors.titlebar_inactive.clone(),
            ),
        };

        Self {
            state,
            background,
            foreground,
            border: manifest.colors.border.clone(),
            shadow: manifest.colors.shadow.clone(),
            corner_radius_px: scaled.corner_radius,
            border_width_px: scaled.border_width,
            icon_size_px: ctx.scale_px_rounded(manifest.metrics.icon_sizes.small),
            font_family: manifest.text.font_family.clone(),
            font_size_px: scaled.base_font_px,
        }
    }
}

/// Wayland compositor request emitted when a user clicks a taskbar button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskbarAction {
    /// Focus/activate a non-minimized inactive window.
    Activate(ToplevelId),
    /// Restore a minimized window and focus it.
    UnminimizeAndActivate(ToplevelId),
    /// Minimize the currently active window.
    Minimize(ToplevelId),
}

/// Sizing constraints for the multi-window taskbar layout calculator.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaskbarLayoutConfig {
    /// Maximum button width in logical pixels (capped so 1–2 windows do not stretch across the panel).
    pub max_button_width_logical: f32,
    /// Preferred minimum button width in logical pixels before shrinking below threshold.
    pub min_button_width_logical: f32,
}

impl Default for TaskbarLayoutConfig {
    fn default() -> Self {
        Self {
            max_button_width_logical: 200.0,
            min_button_width_logical: 48.0,
        }
    }
}

/// Computed physical-pixel geometry and visual tokens for a single taskbar button.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskbarButtonLayout {
    pub id: ToplevelId,
    pub title: String,
    pub app_id: String,
    pub workspace: u32,
    pub bounds: RenderRect,
    pub icon_bounds: RenderRect,
    pub label_bounds: RenderRect,
    pub tokens: TaskButtonVisualTokens,
}

impl TaskbarButtonLayout {
    /// Returns `true` if the physical coordinate `(x, y)` lies within this button's bounds.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        rect_contains(self.bounds, x, y)
    }
}

/// Stateful taskbar model tracking foreign toplevels across workspaces.
#[derive(Debug, Default)]
pub struct TaskbarModel {
    entries: HashMap<ToplevelId, ToplevelEntry>,
    next_order: u64,
}

impl TaskbarModel {
    /// Creates an empty `TaskbarModel`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Applies a `ForeignToplevelEvent`, assigning newly created windows to workspace `1` by default.
    pub fn apply_event(&mut self, event: ForeignToplevelEvent) {
        self.apply_event_with_default_workspace(event, 1);
    }

    /// Applies a `ForeignToplevelEvent`, assigning newly created windows to `default_workspace`.
    pub fn apply_event_with_default_workspace(
        &mut self,
        event: ForeignToplevelEvent,
        default_workspace: u32,
    ) {
        let fallback_ws = default_workspace.max(1);
        match event {
            ForeignToplevelEvent::Created { id } => {
                self.next_order += 1;
                let order = self.next_order;
                self.entries.entry(id).or_insert_with(|| ToplevelEntry {
                    id,
                    title: String::new(),
                    app_id: String::new(),
                    state: ToplevelState::default(),
                    workspace: fallback_ws,
                    order,
                });
            }
            ForeignToplevelEvent::TitleUpdated { id, title } => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.title = title;
                }
            }
            ForeignToplevelEvent::AppIdUpdated { id, app_id } => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.app_id = app_id;
                }
            }
            ForeignToplevelEvent::StateChanged { id, state } => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.state = state;
                }
            }
            ForeignToplevelEvent::WorkspaceUpdated { id, workspace } => {
                if let Some(entry) = self.entries.get_mut(&id) {
                    entry.workspace = workspace.max(1);
                }
            }
            ForeignToplevelEvent::Done { .. } => {}
            ForeignToplevelEvent::Closed { id } => {
                self.entries.remove(&id);
            }
        }
    }

    /// Returns a tracked toplevel entry by ID.
    pub fn get(&self, id: ToplevelId) -> Option<&ToplevelEntry> {
        self.entries.get(&id)
    }

    /// Returns the total number of tracked toplevels across all workspaces.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` if no toplevels are currently tracked.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns all windows on `workspace` ordered deterministically by creation order.
    pub fn windows_in_workspace(&self, workspace: u32) -> Vec<&ToplevelEntry> {
        let target = workspace.max(1);
        let mut list: Vec<&ToplevelEntry> = self
            .entries
            .values()
            .filter(|entry| entry.workspace == target)
            .collect();
        list.sort_by_key(|entry| entry.order);
        list
    }

    /// Returns the currently activated (and non-minimized) toplevel, if any.
    pub fn active_toplevel(&self) -> Option<&ToplevelEntry> {
        self.entries
            .values()
            .find(|entry| entry.state.activated && !entry.state.minimized)
    }

    /// Resolves the click action for a taskbar button (focus/unminimize or toggle-minimize).
    pub fn click_toplevel(&self, id: ToplevelId) -> Option<TaskbarAction> {
        let entry = self.entries.get(&id)?;
        if entry.state.minimized {
            Some(TaskbarAction::UnminimizeAndActivate(id))
        } else if entry.state.activated {
            Some(TaskbarAction::Minimize(id))
        } else {
            Some(TaskbarAction::Activate(id))
        }
    }

    /// Hit-tests `(x, y)` against computed taskbar button layouts and returns the resulting action.
    pub fn click_at(
        &self,
        x: i32,
        y: i32,
        buttons: &[TaskbarButtonLayout],
    ) -> Option<TaskbarAction> {
        buttons
            .iter()
            .find(|btn| btn.contains(x, y))
            .and_then(|btn| self.click_toplevel(btn.id))
    }

    /// Computes equal/capped taskbar button rectangles inside `slot_bounds` for `workspace`.
    pub fn compute_layout(
        &self,
        workspace: u32,
        slot_bounds: RenderRect,
        ctx: &RenderContext,
        manifest: &ThemeManifest,
        config: &TaskbarLayoutConfig,
    ) -> Vec<TaskbarButtonLayout> {
        let windows = self.windows_in_workspace(workspace);
        if windows.is_empty() || slot_bounds.width == 0 || slot_bounds.height == 0 {
            return Vec::new();
        }

        let count = windows.len() as u32;
        let gap = ctx.scale_px_rounded(manifest.metrics.padding * 0.5).max(1);
        let total_gaps = gap.saturating_mul(count.saturating_sub(1));
        let available_width = slot_bounds.width.saturating_sub(total_gaps);
        if available_width == 0 {
            return Vec::new();
        }

        let max_width = ctx.scale_px_rounded(config.max_button_width_logical).max(1);
        let equal_width = (available_width / count).max(1);
        let button_width = equal_width.min(max_width);

        let inner_pad = ctx.scale_px_rounded(manifest.metrics.padding * 0.5);
        let icon_size = ctx
            .scale_px_rounded(manifest.metrics.icon_sizes.small)
            .min(slot_bounds.height);

        windows
            .into_iter()
            .enumerate()
            .map(|(idx, entry)| {
                let x_offset = (idx as u32).saturating_mul(button_width.saturating_add(gap));
                let bounds = RenderRect {
                    x: slot_bounds.x + x_offset as i32,
                    y: slot_bounds.y,
                    width: button_width,
                    height: slot_bounds.height,
                };

                let icon_x = bounds.x + inner_pad.min(bounds.width) as i32;
                let icon_y = bounds.y + ((bounds.height.saturating_sub(icon_size)) / 2) as i32;
                let icon_bounds = RenderRect {
                    x: icon_x,
                    y: icon_y,
                    width: icon_size.min(bounds.width.saturating_sub(inner_pad)),
                    height: icon_size,
                };

                let label_start_offset = inner_pad
                    .saturating_add(icon_bounds.width)
                    .saturating_add(inner_pad);
                let label_width = bounds
                    .width
                    .saturating_sub(label_start_offset)
                    .saturating_sub(inner_pad);
                let label_bounds = RenderRect {
                    x: bounds.x + label_start_offset.min(bounds.width) as i32,
                    y: bounds.y,
                    width: label_width,
                    height: bounds.height,
                };

                let tokens =
                    TaskButtonVisualTokens::from_theme(manifest, ctx, entry.visual_state());

                TaskbarButtonLayout {
                    id: entry.id,
                    title: entry.title.clone(),
                    app_id: entry.app_id.clone(),
                    workspace: entry.workspace,
                    bounds,
                    icon_bounds,
                    label_bounds,
                    tokens,
                }
            })
            .collect()
    }
}

/// Action emitted when the user selects a workspace in the pager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceAction {
    SwitchTo(u32),
}

/// Computed layout and summary state for a single workspace pager button (`1..=N`).
#[derive(Debug, Clone, PartialEq)]
pub struct WorkspacePagerButton {
    pub workspace: u32,
    pub is_active: bool,
    pub window_count: usize,
    pub has_active_window: bool,
    pub bounds: RenderRect,
    pub tokens: TaskButtonVisualTokens,
}

impl WorkspacePagerButton {
    /// Returns `true` if `(x, y)` lies within this pager button's bounds.
    pub fn contains(&self, x: i32, y: i32) -> bool {
        rect_contains(self.bounds, x, y)
    }
}

/// Virtual workspace pager (`1..=N`) filtering and highlighting windows per workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspacePager {
    workspace_count: u32,
    active_workspace: u32,
}

impl WorkspacePager {
    /// Creates a new `WorkspacePager` with `workspace_count` workspaces (minimum `1`) and workspace `1` active.
    pub fn new(workspace_count: u32) -> Self {
        Self {
            workspace_count: workspace_count.max(1),
            active_workspace: 1,
        }
    }

    /// Returns the total number of configured workspaces.
    pub fn workspace_count(&self) -> u32 {
        self.workspace_count
    }

    /// Returns the currently active 1-indexed workspace.
    pub fn active_workspace(&self) -> u32 {
        self.active_workspace
    }

    /// Switches to `workspace` if it is within `1..=workspace_count`.
    pub fn switch_workspace(&mut self, workspace: u32) -> Option<WorkspaceAction> {
        if workspace < 1 || workspace > self.workspace_count {
            return None;
        }
        self.active_workspace = workspace;
        Some(WorkspaceAction::SwitchTo(workspace))
    }

    /// Returns all windows in `model` belonging to the currently active workspace.
    pub fn visible_windows<'a>(&self, model: &'a TaskbarModel) -> Vec<&'a ToplevelEntry> {
        model.windows_in_workspace(self.active_workspace)
    }

    /// Computes equal-width workspace pager buttons inside `slot_bounds` for `1..=workspace_count`.
    pub fn compute_layout(
        &self,
        slot_bounds: RenderRect,
        ctx: &RenderContext,
        manifest: &ThemeManifest,
        model: &TaskbarModel,
    ) -> Vec<WorkspacePagerButton> {
        if slot_bounds.width == 0 || slot_bounds.height == 0 {
            return Vec::new();
        }

        let count = self.workspace_count;
        let gap = ctx.scale_px_rounded(manifest.metrics.padding * 0.25).max(1);
        let total_gaps = gap.saturating_mul(count.saturating_sub(1));
        let available_width = slot_bounds.width.saturating_sub(total_gaps);
        if available_width == 0 {
            return Vec::new();
        }

        let button_width = (available_width / count).max(1);

        (1..=count)
            .enumerate()
            .map(|(idx, ws)| {
                let x_offset = (idx as u32).saturating_mul(button_width.saturating_add(gap));
                let bounds = RenderRect {
                    x: slot_bounds.x + x_offset as i32,
                    y: slot_bounds.y,
                    width: button_width,
                    height: slot_bounds.height,
                };

                let windows = model.windows_in_workspace(ws);
                let window_count = windows.len();
                let has_active_window = windows
                    .iter()
                    .any(|entry| entry.state.activated && !entry.state.minimized);
                let is_active = ws == self.active_workspace;

                let visual_state = if is_active {
                    TaskVisualState::Active
                } else if window_count > 0 {
                    TaskVisualState::Normal
                } else {
                    TaskVisualState::Minimized
                };
                let tokens = TaskButtonVisualTokens::from_theme(manifest, ctx, visual_state);

                WorkspacePagerButton {
                    workspace: ws,
                    is_active,
                    window_count,
                    has_active_window,
                    bounds,
                    tokens,
                }
            })
            .collect()
    }

    /// Hit-tests `(x, y)` against computed pager buttons and switches to the clicked workspace.
    pub fn click_at(
        &mut self,
        x: i32,
        y: i32,
        buttons: &[WorkspacePagerButton],
    ) -> Option<WorkspaceAction> {
        let ws = buttons.iter().find(|btn| btn.contains(x, y))?.workspace;
        self.switch_workspace(ws)
    }
}

fn rect_contains(rect: RenderRect, x: i32, y: i32) -> bool {
    let right = rect.x.saturating_add(rect.width as i32);
    let bottom = rect.y.saturating_add(rect.height as i32);
    x >= rect.x && x < right && y >= rect.y && y < bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spawn_window(
        model: &mut TaskbarModel,
        id: u64,
        title: &str,
        app_id: &str,
        workspace: u32,
        activated: bool,
    ) {
        let tid = ToplevelId(id);
        model.apply_event(ForeignToplevelEvent::Created { id: tid });
        model.apply_event(ForeignToplevelEvent::TitleUpdated {
            id: tid,
            title: title.to_string(),
        });
        model.apply_event(ForeignToplevelEvent::AppIdUpdated {
            id: tid,
            app_id: app_id.to_string(),
        });
        model.apply_event(ForeignToplevelEvent::WorkspaceUpdated { id: tid, workspace });
        model.apply_event(ForeignToplevelEvent::StateChanged {
            id: tid,
            state: ToplevelState {
                activated,
                ..ToplevelState::default()
            },
        });
        model.apply_event(ForeignToplevelEvent::Done { id: tid });
    }

    #[test]
    fn multi_window_focus_minimize_and_workspace_switching() {
        let mut model = TaskbarModel::new();
        let mut pager = WorkspacePager::new(4);
        let manifest = ThemeManifest::plastik_2026();
        let ctx = RenderContext::new(1.0, 1920, 1080);

        // Open 4 windows across workspaces 1 and 2.
        spawn_window(&mut model, 1, "Konqueror", "org.krystal.files", 1, true);
        spawn_window(&mut model, 2, "Amarok", "org.krystal.amarok", 1, false);
        spawn_window(&mut model, 3, "Alacritty", "Alacritty", 1, false);
        spawn_window(&mut model, 4, "Docs", "org.krystal.docs", 2, false);

        assert_eq!(model.len(), 4);
        assert_eq!(pager.visible_windows(&model).len(), 3);
        assert_eq!(model.active_toplevel().map(|w| w.id), Some(ToplevelId(1)));

        // Compute taskbar layout for workspace 1.
        let slot = RenderRect {
            x: 100,
            y: 1044,
            width: 800,
            height: 36,
        };
        let layout = model.compute_layout(
            pager.active_workspace(),
            slot,
            &ctx,
            &manifest,
            &TaskbarLayoutConfig::default(),
        );
        assert_eq!(layout.len(), 3);
        assert_eq!(layout[0].tokens.state, TaskVisualState::Active);
        assert_eq!(layout[0].tokens.background, manifest.colors.titlebar_active);
        assert_eq!(layout[1].tokens.state, TaskVisualState::Normal);
        assert_eq!(layout[1].tokens.background, manifest.colors.surface);
        // Capped at 200px per button when 800px is available for 3 buttons.
        assert_eq!(layout[0].bounds.width, 200);

        // Clicking active window (1) requests Minimize.
        let btn1_center_x = layout[0].bounds.x + (layout[0].bounds.width as i32 / 2);
        let btn1_center_y = layout[0].bounds.y + (layout[0].bounds.height as i32 / 2);
        assert_eq!(
            model.click_at(btn1_center_x, btn1_center_y, &layout),
            Some(TaskbarAction::Minimize(ToplevelId(1)))
        );

        // Clicking inactive window (2) requests Activate.
        let btn2_center_x = layout[1].bounds.x + (layout[1].bounds.width as i32 / 2);
        assert_eq!(
            model.click_at(btn2_center_x, btn1_center_y, &layout),
            Some(TaskbarAction::Activate(ToplevelId(2)))
        );

        // Simulate compositor minimizing window 1 and activating window 2.
        model.apply_event(ForeignToplevelEvent::StateChanged {
            id: ToplevelId(1),
            state: ToplevelState {
                activated: false,
                minimized: true,
                ..ToplevelState::default()
            },
        });
        model.apply_event(ForeignToplevelEvent::StateChanged {
            id: ToplevelId(2),
            state: ToplevelState {
                activated: true,
                ..ToplevelState::default()
            },
        });

        assert_eq!(model.active_toplevel().map(|w| w.id), Some(ToplevelId(2)));
        assert_eq!(
            model.get(ToplevelId(1)).map(|w| w.visual_state()),
            Some(TaskVisualState::Minimized)
        );
        // Clicking minimized window (1) requests UnminimizeAndActivate.
        assert_eq!(
            model.click_toplevel(ToplevelId(1)),
            Some(TaskbarAction::UnminimizeAndActivate(ToplevelId(1)))
        );

        // Workspace pager layout & switching to workspace 2.
        let pager_slot = RenderRect {
            x: 920,
            y: 1044,
            width: 160,
            height: 36,
        };
        let pager_buttons = pager.compute_layout(pager_slot, &ctx, &manifest, &model);
        assert_eq!(pager_buttons.len(), 4);
        assert!(pager_buttons[0].is_active);
        assert_eq!(pager_buttons[0].window_count, 3);
        assert!(pager_buttons[0].has_active_window);
        assert!(!pager_buttons[1].is_active);
        assert_eq!(pager_buttons[1].window_count, 1);

        let ws2_x = pager_buttons[1].bounds.x + (pager_buttons[1].bounds.width as i32 / 2);
        let ws2_y = pager_buttons[1].bounds.y + (pager_buttons[1].bounds.height as i32 / 2);
        assert_eq!(
            pager.click_at(ws2_x, ws2_y, &pager_buttons),
            Some(WorkspaceAction::SwitchTo(2))
        );
        assert_eq!(pager.active_workspace(), 2);
        assert_eq!(pager.visible_windows(&model).len(), 1);
        assert_eq!(pager.visible_windows(&model)[0].id, ToplevelId(4));

        // Closing window 4 leaves workspace 2 empty.
        model.apply_event(ForeignToplevelEvent::Closed { id: ToplevelId(4) });
        assert!(pager.visible_windows(&model).is_empty());
        assert_eq!(model.len(), 3);
    }

    #[test]
    fn hidpi_scaling_and_equal_shrinking_when_crowded() {
        let mut model = TaskbarModel::new();
        let manifest = ThemeManifest::plastik_2026();
        let ctx_2x = RenderContext::new(2.0, 3840, 2160);

        for i in 1..=6 {
            spawn_window(&mut model, i, &format!("Win {i}"), "app", 1, i == 1);
        }

        let slot = RenderRect {
            x: 0,
            y: 2088,
            width: 1200,
            height: 72,
        };
        let layout =
            model.compute_layout(1, slot, &ctx_2x, &manifest, &TaskbarLayoutConfig::default());
        assert_eq!(layout.len(), 6);

        // At 2x scale, 1200px width across 6 buttons is smaller than 200*2=400px cap,
        // so all buttons share equal width and fit inside slot_bounds.
        let first_w = layout[0].bounds.width;
        assert!(first_w < 400);
        for btn in &layout {
            assert_eq!(btn.bounds.width, first_w);
            assert!(btn.bounds.x + btn.bounds.width as i32 <= slot.x + slot.width as i32);
            assert_eq!(btn.tokens.icon_size_px, 32);
            assert!(
                (btn.tokens.corner_radius_px - manifest.metrics.corner_radius * 2.0).abs()
                    < f32::EPSILON
            );
        }
    }

    #[test]
    fn workspace_pager_rejects_out_of_bounds_workspaces() {
        let mut pager = WorkspacePager::new(3);
        assert_eq!(pager.switch_workspace(0), None);
        assert_eq!(pager.switch_workspace(4), None);
        assert_eq!(pager.active_workspace(), 1);
        assert_eq!(
            pager.switch_workspace(3),
            Some(WorkspaceAction::SwitchTo(3))
        );
        assert_eq!(pager.active_workspace(), 3);
    }
}
