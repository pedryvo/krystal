//! Nested `winit` development backend and [`LiveCompositorRuntime`] for `krystal`.

use std::{path::PathBuf, sync::Arc, time::Instant};

use anyhow::{Context, Result, anyhow};
use smithay::{
    backend::{
        input::{
            AbsolutePositionEvent, Axis, ButtonState as SmithayButtonState,
            Event as InputEventTrait, InputEvent, KeyState, KeyboardKeyEvent, PointerAxisEvent,
            PointerButtonEvent,
        },
        renderer::{
            Color32F, ImportAll, ImportMem,
            damage::OutputDamageTracker,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::WaylandSurfaceRenderElement,
            },
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent},
    },
    desktop::{Space, Window, space::render_output},
    input::{
        keyboard::{FilterResult, Keysym},
        pointer::{AxisFrame, ButtonEvent, CursorIcon as CursorShape, MotionEvent},
    },
    output::{Mode as OutputMode, Scale},
    reexports::{wayland_server::Display, winit::platform::pump_events::PumpStatus},
    utils::{Physical, Point, Rectangle, SERIAL_COUNTER, Scale as UtilsScale, Size, Transform},
    wayland::seat::WaylandFocus,
};
use theme_engine::ThemeManifest;
use tracing::{debug, info, warn};

use crate::{
    blur::DualKawasePipeline,
    input_router::{
        ButtonState, GlobalShortcut, InputKey, InputRouter, KeyDispatchOutcome, PointerButton,
        PointerOutcome, SsdWindowTarget, XwaylandLaunchReason,
    },
    ipc::{IpcServer, parse_hex_color},
    keybinds::KeybindAction,
    render_pipeline::{
        CompositorRenderPipeline, CursorBuffer, CursorThemeManager, KawasePassScheduler,
        cursor_shape_from_hit_target, cursor_shape_from_resize_edge,
    },
    session_lock::{
        IdleEvent, IdleNotifier, LockScreenFrame, LockScreenRenderer, SessionLockManager,
    },
    ssd::{FractionalScale, SsdGeometry},
    state::{ClientState, CompositorState},
    switcher::{SwitcherFrame, SwitcherWindowEntry, WindowSwitcher},
    tiling::{ActionOutcome, KeyModifiers, Rect, WindowLayoutRect},
    virtual_desktops::{DesktopSwitchAnimation, TransitionFrameTransform, VirtualDesktopManager},
    wobbly::{LogicalRect, WindowEffectStyle, WobblyManager, WobblyPreset},
};

smithay::backend::renderer::element::render_elements! {
    /// Composite render element combining Wayland client surfaces with compositor-owned
    /// SSD, switcher, lockscreen, and cursor [`MemoryRenderBuffer`] elements.
    pub LiveRenderElements<R> where R: ImportAll + ImportMem;
    /// Client Wayland surface element.
    Wayland = WaylandSurfaceRenderElement<R>,
    /// Compositor-rendered offscreen RGBA8 memory buffer element.
    Memory = MemoryRenderBufferRenderElement<R>,
}

/// Outcome of routing a keyboard event through [`LiveCompositorRuntime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveKeyOutcome {
    /// Session is locked; normal keybindings/client input are suppressed and routed to lock UI.
    SuppressedByLock,
    /// `Alt+Tab` / `Alt+Shift+Tab` / `Escape` handled by [`WindowSwitcher`].
    SwitcherHandled { active: bool },
    /// `Alt` released while switcher was active, committing focus to `selected_window_id`.
    SwitcherCommitted { selected_window_id: Option<u64> },
    /// Global desktop shortcut triggered (`Alt+F2`, `Super+Space`, `Super+Alt+Space`).
    GlobalShortcut(GlobalShortcut),
    /// Tiling/window-management action dispatched via [`InputRouter`] -> [`crate::tiling::TilingEngine`].
    Tiling(ActionOutcome),
    /// Configurable keybinding action dispatched via [`crate::keybinds::KeybindRegistry`].
    KeybindAction(KeybindAction),
    /// Key event was not consumed by the compositor and should be forwarded to the focused client.
    ForwardToClient,
}

/// Per-frame Dual Kawase blur schedule for the Krystal Spotlight vitral glass backdrop.
#[derive(Debug, Clone, PartialEq)]
pub struct VitralBlurFrameSchedule {
    pub region: Rect,
    pub viewport_width: u32,
    pub viewport_height: u32,
    pub pass_count: usize,
    pub offset: f32,
    pub opacity: f32,
}

/// Prepared SSD render metadata for a single visible window.
#[derive(Debug, Clone)]
pub struct SsdWindowRenderInfo {
    pub window_id: u64,
    pub frame_origin: (i32, i32),
    pub titlebar_origin: (i32, i32),
    pub geometry: SsdGeometry,
    pub titlebar_buffer: MemoryRenderBuffer,
    pub frame_buffer: MemoryRenderBuffer,
}

fn render_wallpaper_with_fit(
    sw: u32,
    sh: u32,
    src_data: &[u8],
    phys_w: u32,
    phys_h: u32,
    fit: theme_engine::WallpaperFitMode,
) -> (i32, i32, Vec<u8>) {
    let dw = phys_w.max(1);
    let dh = phys_h.max(1);
    let mut dst = vec![0u8; (dw * dh * 4) as usize];

    let copy_px = |dst: &mut [u8], dx: u32, dy: u32, sx: u32, sy: u32| {
        let si = ((sy * sw + sx) * 4) as usize;
        let di = ((dy * dw + dx) * 4) as usize;
        dst[di..di + 4].copy_from_slice(&src_data[si..si + 4]);
    };

    match fit {
        theme_engine::WallpaperFitMode::Cover | theme_engine::WallpaperFitMode::Zoom => {
            let zoom = if fit == theme_engine::WallpaperFitMode::Zoom {
                1.15
            } else {
                1.0
            };
            let scale = ((dw as f64 / sw as f64).max(dh as f64 / sh as f64)) * zoom;
            let crop_w = (dw as f64 / scale).round().clamp(1.0, sw as f64);
            let crop_h = (dh as f64 / scale).round().clamp(1.0, sh as f64);
            let start_x = ((sw as f64 - crop_w) * 0.5).round().max(0.0) as u32;
            let start_y = ((sh as f64 - crop_h) * 0.5).round().max(0.0) as u32;
            for y in 0..dh {
                let sy = (start_y + ((y as f64 * crop_h) / dh as f64) as u32).min(sh - 1);
                for x in 0..dw {
                    let sx = (start_x + ((x as f64 * crop_w) / dw as f64) as u32).min(sw - 1);
                    copy_px(&mut dst, x, y, sx, sy);
                }
            }
        }
        theme_engine::WallpaperFitMode::Contain => {
            let scale = (dw as f64 / sw as f64).min(dh as f64 / sh as f64);
            let out_w = (sw as f64 * scale).round().clamp(1.0, dw as f64) as u32;
            let out_h = (sh as f64 * scale).round().clamp(1.0, dh as f64) as u32;
            let off_x = (dw.saturating_sub(out_w)) / 2;
            let off_y = (dh.saturating_sub(out_h)) / 2;
            for y in 0..out_h {
                let sy = ((y as f64 * sh as f64) / out_h as f64) as u32;
                let sy = sy.min(sh - 1);
                for x in 0..out_w {
                    let sx = ((x as f64 * sw as f64) / out_w as f64) as u32;
                    let sx = sx.min(sw - 1);
                    copy_px(&mut dst, off_x + x, off_y + y, sx, sy);
                }
            }
        }
        theme_engine::WallpaperFitMode::Stretch => {
            for y in 0..dh {
                let sy = ((y as f64 * sh as f64) / dh as f64) as u32;
                let sy = sy.min(sh - 1);
                for x in 0..dw {
                    let sx = ((x as f64 * sw as f64) / dw as f64) as u32;
                    let sx = sx.min(sw - 1);
                    copy_px(&mut dst, x, y, sx, sy);
                }
            }
        }
        theme_engine::WallpaperFitMode::Center => {
            let vis_w = sw.min(dw);
            let vis_h = sh.min(dh);
            let src_x = (sw.saturating_sub(vis_w)) / 2;
            let src_y = (sh.saturating_sub(vis_h)) / 2;
            let dst_x = (dw.saturating_sub(vis_w)) / 2;
            let dst_y = (dh.saturating_sub(vis_h)) / 2;
            for y in 0..vis_h {
                for x in 0..vis_w {
                    copy_px(&mut dst, dst_x + x, dst_y + y, src_x + x, src_y + y);
                }
            }
        }
        theme_engine::WallpaperFitMode::Tile => {
            for y in 0..dh {
                let sy = y % sh;
                for x in 0..dw {
                    let sx = x % sw;
                    copy_px(&mut dst, x, y, sx, sy);
                }
            }
        }
    }

    (dw as i32, dh as i32, dst)
}

/// Unified live compositor runtime orchestrating rendering, input routing, tiling,
/// `Alt+Tab` window switching, session locking, idle timers, cursor buffers, and lazy `Xwayland`.
pub struct LiveCompositorRuntime {
    pub render_pipeline: CompositorRenderPipeline,
    pub cursor_manager: CursorThemeManager,
    pub input_router: InputRouter,
    pub switcher: WindowSwitcher,
    pub lock_manager: SessionLockManager,
    pub idle_notifier: IdleNotifier,
    pub lock_renderer: LockScreenRenderer,
    pub virtual_desktops: VirtualDesktopManager,
    pub wobbly_manager: WobblyManager,
    output_size: Size<i32, Physical>,
    scale_factor: f64,
    pub(crate) current_cursor_shape: CursorShape,
    pub(crate) pointer_pos_physical: (i32, i32),
    active_modifiers: KeyModifiers,
    pending_global_shortcuts: Vec<GlobalShortcut>,
    minimized_windows: Vec<u64>,
    applied_theme_revision: u64,
    switcher_buffer: Option<MemoryRenderBuffer>,
    lock_buffer: Option<MemoryRenderBuffer>,
    wallpaper_buffer: Option<(u32, u32, String, MemoryRenderBuffer)>,
    last_vitral_blur_schedule: Option<VitralBlurFrameSchedule>,
}

impl LiveCompositorRuntime {
    /// Creates a new [`LiveCompositorRuntime`] initialized from `manifest` and output geometry.
    pub fn new(
        manifest: ThemeManifest,
        output_size: Size<i32, Physical>,
        scale_factor: f64,
        now: Instant,
    ) -> Result<Self> {
        let phys_w = output_size.w.max(1) as u32;
        let phys_h = output_size.h.max(1) as u32;
        let scale = FractionalScale::from_f32(scale_factor as f32);
        let logical_w = ((phys_w as f32) / scale.as_f32()).round().max(1.0) as u32;
        let logical_h = ((phys_h as f32) / scale.as_f32()).round().max(1.0) as u32;
        let output_rect = Rect::new(0, 0, logical_w, logical_h);

        let render_pipeline = CompositorRenderPipeline::new(manifest.clone(), phys_w, phys_h)
            .map_err(|err| anyhow!("initialize CompositorRenderPipeline: {err}"))?;
        let input_router = InputRouter::with_defaults(output_rect, &manifest);
        let switcher = WindowSwitcher::new(manifest.clone());
        let lock_renderer = LockScreenRenderer::new(manifest);

        Ok(Self {
            render_pipeline,
            cursor_manager: CursorThemeManager::default(),
            input_router,
            switcher,
            lock_manager: SessionLockManager::new(),
            idle_notifier: IdleNotifier::new(now),
            lock_renderer,
            virtual_desktops: VirtualDesktopManager::default(),
            wobbly_manager: WobblyManager::new(),
            output_size,
            scale_factor,
            current_cursor_shape: CursorShape::Default,
            pointer_pos_physical: (0, 0),
            active_modifiers: KeyModifiers::default(),
            pending_global_shortcuts: Vec::new(),
            minimized_windows: Vec::new(),
            applied_theme_revision: 1,
            switcher_buffer: None,
            lock_buffer: None,
            wallpaper_buffer: None,
            last_vitral_blur_schedule: None,
        })
    }

    /// Returns the active [`FractionalScale`].
    #[must_use]
    pub fn fractional_scale(&self) -> FractionalScale {
        FractionalScale::from_f32(self.scale_factor as f32)
    }

    /// Returns the current physical output size.
    #[must_use]
    pub const fn output_size(&self) -> Size<i32, Physical> {
        self.output_size
    }

    /// Returns the currently selected cursor shape.
    #[must_use]
    pub const fn current_cursor_shape(&self) -> CursorShape {
        self.current_cursor_shape
    }

    /// Returns the last recorded physical pointer position.
    #[must_use]
    pub const fn pointer_pos_physical(&self) -> (i32, i32) {
        self.pointer_pos_physical
    }

    /// Drains global shortcuts triggered since the last poll.
    pub fn take_global_shortcuts(&mut self) -> Vec<GlobalShortcut> {
        std::mem::take(&mut self.pending_global_shortcuts)
    }

    /// Returns the list of window IDs minimized via SSD minimize button.
    #[must_use]
    pub fn minimized_windows(&self) -> &[u64] {
        &self.minimized_windows
    }

    /// Returns the active [`KawasePassScheduler`] from [`CompositorRenderPipeline`].
    #[must_use]
    pub fn blur_scheduler(&self) -> &KawasePassScheduler {
        self.render_pipeline.blur_scheduler()
    }

    /// Switches virtual desktops, syncing [`CompositorState::active_workspace`] and starting
    /// the configured [`DesktopSwitchAnimation`] transition.
    pub fn switch_virtual_desktop(
        &mut self,
        state: &mut CompositorState,
        target_desktop: u32,
    ) -> (u32, u32) {
        let (prev, curr) = self.virtual_desktops.switch_to(target_desktop, None);
        state.switch_workspace(curr);
        (prev, curr)
    }

    /// Sets the active [`DesktopSwitchAnimation`] for virtual desktop switches.
    pub fn set_desktop_animation(&mut self, animation: DesktopSwitchAnimation) {
        self.virtual_desktops.set_switch_animation(animation);
    }

    /// Advances any active virtual desktop transition by `dt_ms` milliseconds.
    /// Returns `true` if a transition frame was advanced.
    pub fn tick_desktop_transition(&mut self, dt_ms: f32) -> bool {
        self.virtual_desktops.tick_transition(dt_ms)
    }

    /// Returns the current [`TransitionFrameTransform`] for the active desktop switch, if any.
    #[must_use]
    pub fn current_desktop_transition_transform(&self) -> Option<TransitionFrameTransform> {
        let logical_w = (self.output_size.w as f32 / self.fractional_scale().as_f32()).max(1.0);
        self.virtual_desktops.current_frame_transform(logical_w)
    }

    /// Synchronizes wobbly/effect configuration from [`CompositorState::wobbly_manager`].
    pub fn sync_wobbly_config(&mut self, state: &CompositorState) {
        self.wobbly_manager
            .set_effect_style(state.wobbly_manager.effect_style());
        self.wobbly_manager
            .set_preset(state.wobbly_manager.preset());
    }

    /// Sets the active [`WindowEffectStyle`] and [`WobblyPreset`] on the live runtime.
    pub fn set_window_effect(&mut self, style: WindowEffectStyle, preset: WobblyPreset) {
        self.wobbly_manager.set_effect_style(style);
        self.wobbly_manager.set_preset(preset);
    }

    /// Advances all active wobbly spring meshes and window effect animations by `dt_secs`.
    pub fn tick_wobbly(&mut self, dt_secs: f32) -> bool {
        self.wobbly_manager.step(dt_secs)
    }

    /// Executes the Dual Kawase blur schedule on `renderer` against `source_texture`.
    pub fn execute_blur(
        &mut self,
        renderer: &mut GlesRenderer,
        source_texture: u32,
    ) -> Result<u32> {
        self.render_pipeline
            .execute_gles_blur(renderer, source_texture)
            .map_err(|err| anyhow!("execute Dual Kawase blur: {err}"))
    }

    /// Computes the centered physical-pixel vitral blur-behind region for Krystal Spotlight.
    ///
    /// Always enabled regardless of the active theme so Spotlight retains its signature
    /// GPU-accelerated frosted stained-glass backdrop.
    pub fn spotlight_vitral_blur_region(&self) -> Rect {
        let scale = self.fractional_scale().as_f32();
        let out_w = self.output_size.w.max(1);
        let out_h = self.output_size.h.max(1);
        let w = ((760.0 * scale).round() as i32).min(out_w.saturating_sub(32).max(1));
        let h = ((460.0 * scale).round() as i32).min(out_h.saturating_sub(32).max(1));
        let x = ((out_w - w) / 2).max(0);
        let y = ((out_h as f32 * 0.16).round() as i32).min((out_h - h).max(0));
        Rect::new(x, y, w.max(1) as u32, h.max(1) as u32)
    }

    /// Returns the most recently scheduled Spotlight vitral blur pass, if any.
    #[must_use]
    pub fn last_vitral_blur_schedule(&self) -> Option<&VitralBlurFrameSchedule> {
        self.last_vitral_blur_schedule.as_ref()
    }

    /// Schedules a [`DualKawasePipeline`] pass for Spotlight's centered vitral blur region.
    ///
    /// Safe to invoke in headless environments without an active GL context: computes the
    /// pass schedule from [`Self::spotlight_vitral_blur_region`] and stores it in frame state.
    pub fn schedule_spotlight_vitral_blur(
        &mut self,
        spotlight_active: bool,
    ) -> Option<VitralBlurFrameSchedule> {
        if !spotlight_active {
            self.last_vitral_blur_schedule = None;
            return None;
        }

        let region = self.spotlight_vitral_blur_region();
        let mut blur_cfg = self.render_pipeline.manifest().blur;
        blur_cfg.enabled = true;
        if blur_cfg.passes == 0 {
            blur_cfg.passes = 3;
        }
        if blur_cfg.offset <= 0.0 {
            blur_cfg.offset = 2.5;
        }
        if blur_cfg.opacity <= 0.0 {
            blur_cfg.opacity = 0.88;
        }

        let pipeline = DualKawasePipeline::new(region.width, region.height, blur_cfg).ok()?;
        let schedule = VitralBlurFrameSchedule {
            region,
            viewport_width: pipeline.viewport().width,
            viewport_height: pipeline.viewport().height,
            pass_count: pipeline.passes().len(),
            offset: pipeline.offset(),
            opacity: pipeline.opacity(),
        };
        self.last_vitral_blur_schedule = Some(schedule.clone());
        Some(schedule)
    }

    /// Updates the output dimensions and scale factor across render pipeline and tiling.
    pub fn resize_output(&mut self, size: Size<i32, Physical>, scale_factor: f64) -> Result<()> {
        self.output_size = size;
        self.scale_factor = scale_factor;
        let phys_w = size.w.max(1) as u32;
        let phys_h = size.h.max(1) as u32;
        self.render_pipeline
            .resize_viewport(phys_w, phys_h)
            .map_err(|err| anyhow!("resize render pipeline viewport: {err}"))?;

        let scale = self.fractional_scale().as_f32();
        let logical_w = ((phys_w as f32) / scale).round().max(1.0) as u32;
        let logical_h = ((phys_h as f32) / scale).round().max(1.0) as u32;
        self.input_router
            .tiling_mut()
            .set_output_geometry(Rect::new(0, 0, logical_w, logical_h));
        Ok(())
    }

    /// Updates the active [`ThemeManifest`] across all runtime subsystems.
    pub fn set_theme(&mut self, manifest: ThemeManifest) -> Result<()> {
        self.render_pipeline
            .set_theme(manifest.clone())
            .map_err(|err| anyhow!("update render pipeline theme: {err}"))?;
        self.switcher.set_theme(manifest.clone());
        self.lock_renderer.set_theme(manifest);
        self.switcher_buffer = None;
        self.lock_buffer = None;
        Ok(())
    }

    /// Reloads [`ThemeManifest`] into this runtime whenever [`CompositorState::theme_revision`]
    /// advances (e.g. from an IPC `theme.reloaded` notification).
    pub fn sync_theme_from_state(&mut self, state: &CompositorState) {
        if self.applied_theme_revision != state.theme_revision {
            match self.set_theme(state.theme.clone()) {
                Ok(()) => {
                    self.applied_theme_revision = state.theme_revision;
                    info!(
                        theme_id = %state.theme.id,
                        revision = state.theme_revision,
                        "synced reloaded ThemeManifest to LiveCompositorRuntime"
                    );
                }
                Err(err) => {
                    warn!(?err, "failed to sync reloaded ThemeManifest to runtime");
                }
            }
        }
    }

    /// Synchronizes [`SessionLockManager`] state from the Wayland `ext-session-lock-v1` handler.
    pub fn sync_lock_from_state(&mut self, state: &CompositorState) {
        use crate::session_lock::LockState;

        match (
            state.session_lock_manager.state(),
            self.lock_manager.state(),
        ) {
            (LockState::Locking, LockState::Unlocked) => {
                let _ = self.lock_manager.begin_lock(None);
            }
            (LockState::Locked, LockState::Unlocked) => {
                let _ = self.lock_manager.begin_lock(None);
                let _ = self.lock_manager.commit_lock_surface();
            }
            (LockState::Locked, LockState::Locking) => {
                let _ = self.lock_manager.commit_lock_surface();
            }
            (LockState::Unlocked, LockState::Locking | LockState::Locked) => {
                self.lock_manager.force_unlock();
            }
            _ => {}
        }
    }

    /// Executes a [`GlobalShortcut`] triggered by the keyboard router.
    pub fn execute_global_shortcut(
        &mut self,
        _state: &mut CompositorState,
        shortcut: GlobalShortcut,
    ) {
        match shortcut {
            GlobalShortcut::KRunner => {
                spawn_detached("krystal-krunner");
            }
            GlobalShortcut::PowerUserMenu => {
                spawn_detached("krystal-powermenu");
            }
            GlobalShortcut::DictationToggle => {
                spawn_detached("krystal-dictation --toggle");
            }
        }
    }

    /// Executes a [`KeybindAction`] dispatched by the keyboard router.
    pub fn execute_keybind_action(&mut self, state: &mut CompositorState, action: &KeybindAction) {
        match action {
            KeybindAction::Exec(cmd) => {
                spawn_detached(cmd);
            }
            KeybindAction::CloseWindow => {
                if let Some(id) = state.focused_window_id {
                    state.close_window(id);
                    let _ = self.input_router.tiling_mut().remove_window(id);
                    self.minimized_windows.retain(|w| *w != id);
                }
            }
            KeybindAction::MaximizeWindow => {
                if let Some(id) = state.focused_window_id {
                    let area = self.input_router.tiling().usable_workarea();
                    self.apply_logical_frame_to_state(state, id, area);
                }
            }
            KeybindAction::ToggleWorkspaceTiling => {
                let outcome = self.input_router.tiling_mut().toggle_workspace_tiling();
                self.apply_tiling_outcome(state, &outcome);
            }
            KeybindAction::ToggleWindowFloating => {
                let outcome = self.input_router.tiling_mut().toggle_focused_floating();
                self.apply_tiling_outcome(state, &outcome);
            }
            KeybindAction::FocusDir(dir) => {
                let outcome = self.input_router.tiling_mut().focus_in_direction(*dir);
                self.apply_tiling_outcome(state, &outcome);
            }
            KeybindAction::MoveOrSnapDir(dir) => {
                let outcome = self.input_router.tiling_mut().move_or_snap_focused(*dir);
                self.apply_tiling_outcome(state, &outcome);
            }
            KeybindAction::SwitcherNext => {
                let _ = self.handle_alt_tab(state, false, Instant::now());
            }
            KeybindAction::SwitcherPrev => {
                let _ = self.handle_alt_tab(state, true, Instant::now());
            }
            KeybindAction::SwitchDesktop(ws) => {
                self.switch_virtual_desktop(state, *ws);
            }
            KeybindAction::MoveToDesktop(ws) => {
                if let Some(id) = state.focused_window_id {
                    state.move_window_to_workspace(id, *ws);
                }
            }
            KeybindAction::ToggleScratchpad => {
                let _ = state.scratchpad.toggle_scratchpad();
            }
            KeybindAction::MoveToScratchpad => {
                if let Some(id) = state.focused_window_id {
                    state.scratchpad.move_window_to_scratchpad(id);
                }
            }
            KeybindAction::KRunner => {
                self.execute_global_shortcut(state, GlobalShortcut::KRunner);
            }
            KeybindAction::PowerUserMenu => {
                self.execute_global_shortcut(state, GlobalShortcut::PowerUserMenu);
            }
            KeybindAction::DictationToggle => {
                spawn_detached("krystal-dictation --toggle");
            }
            KeybindAction::LockSession => {
                let _ = self.lock_manager.begin_lock(None);
                let _ = self.lock_manager.commit_lock_surface();
                let _ = state.session_lock_manager.begin_lock(None);
                let _ = state.session_lock_manager.commit_lock_surface();
            }
            KeybindAction::AudioVolumeUp => {
                spawn_detached("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+")
            }
            KeybindAction::AudioVolumeDown => {
                spawn_detached("wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-")
            }
            KeybindAction::AudioMute => {
                spawn_detached("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle")
            }
            KeybindAction::MediaPlayPause => spawn_detached("playerctl play-pause"),
            KeybindAction::MediaNext => spawn_detached("playerctl next"),
            KeybindAction::MediaPrev => spawn_detached("playerctl previous"),
            KeybindAction::BrightnessUp => spawn_detached("brightnessctl set +5%"),
            KeybindAction::BrightnessDown => spawn_detached("brightnessctl set 5%-"),
        }
    }

    /// Records input activity and ticks idle timers, returning any emitted [`IdleEvent`]s.
    pub fn tick_idle(&mut self, now: Instant) -> Vec<IdleEvent> {
        self.idle_notifier.tick(now, None)
    }

    /// Ticks idle timers while respecting active [`CompositorState::idle_inhibit_tracker`] inhibitors.
    pub fn tick_idle_with_state(
        &mut self,
        now: Instant,
        state: &CompositorState,
    ) -> Vec<IdleEvent> {
        self.idle_notifier
            .tick(now, Some(&state.idle_inhibit_tracker))
    }

    /// Lazily starts `Xwayland` when an X11 client or explicit request requires it.
    pub fn ensure_xwayland(&mut self, reason: XwaylandLaunchReason) -> Result<&str> {
        self.input_router.handle_xwayland_request(reason)
    }

    /// Returns the cached [`CursorBuffer`] for the active cursor shape and scale.
    pub fn current_cursor_buffer(&mut self) -> &CursorBuffer {
        let scale = self.fractional_scale();
        self.cursor_manager
            .get_or_load(self.current_cursor_shape, scale)
    }

    /// Synchronizes `CompositorState` windows into `TilingEngine` if not already tracked.
    pub fn sync_windows_to_tiling(&mut self, state: &CompositorState) {
        let tiling = self.input_router.tiling_mut();
        for win in &state.windows {
            if tiling.window(win.id).is_none() {
                let rect = Rect::new(
                    win.geometry.loc.x,
                    win.geometry.loc.y,
                    win.geometry.size.w.max(1) as u32,
                    win.geometry.size.h.max(1) as u32,
                );
                tiling.add_window(win.id, win.workspace, rect, win.floating);
            }
        }
    }

    /// Collects top-to-bottom [`SsdWindowTarget`] hitboxes for visible windows on the active workspace.
    #[must_use]
    pub fn collect_ssd_targets(&self, state: &CompositorState) -> Vec<SsdWindowTarget> {
        let scale = self.fractional_scale();
        let scale_f = scale.as_f32();
        let manifest = self.render_pipeline.manifest();

        state
            .windows
            .iter()
            .rev()
            .filter(|w| {
                w.workspace == state.active_workspace && !self.minimized_windows.contains(&w.id)
            })
            .map(|w| {
                let client_w = w.geometry.size.w.max(1) as u32;
                let client_h = w.geometry.size.h.max(1) as u32;
                let geometry = SsdGeometry::from_manifest(manifest, scale, client_w, client_h);
                let phys_x = (w.geometry.loc.x as f32 * scale_f).round() as i32;
                let phys_y = (w.geometry.loc.y as f32 * scale_f).round() as i32;
                SsdWindowTarget {
                    window_id: w.id,
                    frame_origin: (
                        phys_x - geometry.client_rect.x,
                        phys_y - geometry.client_rect.y,
                    ),
                    geometry,
                }
            })
            .collect()
    }

    /// Generates and caches SSD titlebar + frame [`MemoryRenderBuffer`]s for all visible windows.
    pub fn prepare_ssd_for_windows(
        &mut self,
        state: &CompositorState,
    ) -> Result<Vec<SsdWindowRenderInfo>> {
        if self.lock_manager.should_suppress_normal_rendering() {
            return Ok(Vec::new());
        }

        let scale = self.fractional_scale();
        let scale_f = scale.as_f32();
        let visible: Vec<_> = state
            .windows
            .iter()
            .filter(|w| {
                w.workspace == state.active_workspace && !self.minimized_windows.contains(&w.id)
            })
            .map(|w| {
                (
                    w.id,
                    w.title.clone(),
                    state.focused_window_id == Some(w.id),
                    w.geometry.loc.x,
                    w.geometry.loc.y,
                    w.geometry.size.w.max(1) as u32,
                    w.geometry.size.h.max(1) as u32,
                )
            })
            .collect();

        let mut out = Vec::with_capacity(visible.len());
        for (id, title, active, lx, ly, lw, lh) in visible {
            let cached = self
                .render_pipeline
                .get_or_render_ssd(&title, active, scale, lw, lh)
                .map_err(|err| anyhow!("render SSD for window {id}: {err}"))?;
            let phys_x = (lx as f32 * scale_f).round() as i32;
            let phys_y = (ly as f32 * scale_f).round() as i32;
            let frame_origin = (
                phys_x - cached.geometry.client_rect.x,
                phys_y - cached.geometry.client_rect.y,
            );
            let titlebar_origin = (
                frame_origin.0 + cached.geometry.titlebar_rect.x,
                frame_origin.1 + cached.geometry.titlebar_rect.y,
            );
            out.push(SsdWindowRenderInfo {
                window_id: id,
                frame_origin,
                titlebar_origin,
                geometry: cached.geometry,
                titlebar_buffer: cached.titlebar_buffer.clone(),
                frame_buffer: cached.frame_buffer.clone(),
            });
        }
        Ok(out)
    }

    /// Renders the `Alt+Tab` switcher overlay when [`WindowSwitcher::is_active`] is `true`.
    pub fn render_switcher_overlay(&mut self) -> Result<Option<SwitcherFrame>> {
        if self.lock_manager.should_suppress_normal_rendering() || !self.switcher.is_active() {
            self.switcher_buffer = None;
            return Ok(None);
        }

        let phys_w = self.output_size.w.max(1) as u32;
        let phys_h = self.output_size.h.max(1) as u32;
        let scale = self.fractional_scale();
        let frame = self
            .switcher
            .render_offscreen(phys_w, phys_h, scale)
            .map_err(|err| anyhow!("render WindowSwitcher overlay: {err}"))?;
        let buffer = MemoryRenderBuffer::from_slice(
            &frame.pixels,
            smithay::backend::allocator::Fourcc::Abgr8888,
            (frame.width as i32, frame.height as i32),
            1,
            Transform::Normal,
            None,
        );
        self.switcher_buffer = Some(buffer);
        Ok(Some(frame))
    }

    /// Renders the session lock overlay when [`SessionLockManager::should_suppress_normal_rendering`] is `true`.
    pub fn render_lock_overlay(&mut self, username: &str) -> Result<Option<LockScreenFrame>> {
        if !self.lock_manager.should_suppress_normal_rendering() {
            self.lock_buffer = None;
            return Ok(None);
        }

        let phys_w = self.output_size.w.max(1) as u32;
        let phys_h = self.output_size.h.max(1) as u32;
        let scale = self.fractional_scale();
        let frame = self
            .lock_renderer
            .render_lock_screen(
                phys_w,
                phys_h,
                scale,
                username,
                self.lock_manager.password_len(),
                self.lock_manager.last_error(),
            )
            .map_err(|err| anyhow!("render LockScreenRenderer overlay: {err}"))?;
        let buffer = MemoryRenderBuffer::from_slice(
            &frame.rgba,
            smithay::backend::allocator::Fourcc::Abgr8888,
            (frame.width as i32, frame.height as i32),
            1,
            Transform::Normal,
            None,
        );
        self.lock_buffer = Some(buffer);
        Ok(Some(frame))
    }

    /// Handles `Alt+Tab` / `Alt+Shift+Tab` switcher activation or cycling.
    pub fn handle_alt_tab(
        &mut self,
        state: &CompositorState,
        reverse: bool,
        now: Instant,
    ) -> LiveKeyOutcome {
        self.idle_notifier.record_activity(now);
        if self.lock_manager.should_suppress_normal_input() {
            return LiveKeyOutcome::SuppressedByLock;
        }

        if !self.switcher.is_active() {
            let entries: Vec<SwitcherWindowEntry> = state
                .windows
                .iter()
                .filter(|w| w.workspace == state.active_workspace)
                .map(|w| SwitcherWindowEntry::new(w.id, w.app_id.clone(), w.title.clone()))
                .collect();
            self.switcher.open_with_windows(entries, reverse);
        } else if reverse {
            self.switcher.step_prev();
        } else {
            self.switcher.step_next();
        }

        LiveKeyOutcome::SwitcherHandled {
            active: self.switcher.is_active(),
        }
    }

    /// Commits the `Alt+Tab` switcher selection when `Alt` is released.
    pub fn handle_alt_release(
        &mut self,
        state: &mut CompositorState,
        now: Instant,
    ) -> LiveKeyOutcome {
        self.idle_notifier.record_activity(now);
        if self.lock_manager.should_suppress_normal_input() {
            return LiveKeyOutcome::SuppressedByLock;
        }
        if !self.switcher.is_active() {
            return LiveKeyOutcome::ForwardToClient;
        }

        let selected = self.switcher.commit();
        self.switcher_buffer = None;
        if let Some(window_id) = selected {
            state.focus_window(window_id);
            let _ = self.input_router.tiling_mut().set_focused_window(window_id);
        }
        LiveKeyOutcome::SwitcherCommitted {
            selected_window_id: selected,
        }
    }

    /// Routes a key event through [`SessionLockManager`], [`WindowSwitcher`], and [`InputRouter`].
    pub fn handle_key_event(
        &mut self,
        state: &mut CompositorState,
        mods: KeyModifiers,
        key: InputKey,
        pressed: bool,
        typed_char: Option<char>,
        now: Instant,
    ) -> LiveKeyOutcome {
        self.idle_notifier.record_activity(now);
        self.active_modifiers = mods;

        if self.lock_manager.should_suppress_normal_input() {
            if pressed && let Some(ch) = typed_char {
                if ch == '\x08' || ch == '\x7f' {
                    self.lock_manager.pop_password_char();
                } else if !ch.is_control() {
                    self.lock_manager.push_password_char(ch);
                }
            }
            return LiveKeyOutcome::SuppressedByLock;
        }

        if !pressed {
            return LiveKeyOutcome::ForwardToClient;
        }

        self.sync_windows_to_tiling(state);

        match self.input_router.handle_key_press(mods, key) {
            KeyDispatchOutcome::GlobalShortcut(shortcut) => {
                self.pending_global_shortcuts.push(shortcut);
                LiveKeyOutcome::GlobalShortcut(shortcut)
            }
            KeyDispatchOutcome::Tiling(outcome) => {
                self.apply_tiling_outcome(state, &outcome);
                LiveKeyOutcome::Tiling(outcome)
            }
            KeyDispatchOutcome::Action(KeybindAction::SwitcherNext) => {
                self.handle_alt_tab(state, false, now)
            }
            KeyDispatchOutcome::Action(KeybindAction::SwitcherPrev) => {
                self.handle_alt_tab(state, true, now)
            }
            KeyDispatchOutcome::Action(action) => LiveKeyOutcome::KeybindAction(action),
            KeyDispatchOutcome::Unhandled => LiveKeyOutcome::ForwardToClient,
        }
    }

    /// Routes pointer motion in physical pixels through [`SessionLockManager`], [`InputRouter`],
    /// and [`CursorThemeManager`].
    pub fn handle_pointer_motion(
        &mut self,
        state: &mut CompositorState,
        px: i32,
        py: i32,
        now: Instant,
    ) -> PointerOutcome {
        self.idle_notifier.record_activity(now);
        self.pointer_pos_physical = (px, py);

        if self.lock_manager.should_suppress_normal_input() {
            self.current_cursor_shape = CursorShape::Default;
            return PointerOutcome::PassThrough;
        }

        let targets = self.collect_ssd_targets(state);
        let top_target = targets.iter().find(|t| t.hit_test(px, py).is_some());
        let outcome = self.input_router.handle_pointer_motion(px, py, top_target);

        match &outcome {
            PointerOutcome::MoveStarted { .. } => {
                self.current_cursor_shape = CursorShape::Move;
            }
            PointerOutcome::MoveUpdated { window_id, frame } => {
                self.current_cursor_shape = CursorShape::Move;
                self.apply_physical_frame_to_state(state, *window_id, *frame);
                let scale = self.fractional_scale().as_f32().max(0.5);
                self.wobbly_manager
                    .move_grab(*window_id, px as f32 / scale, py as f32 / scale);
            }
            PointerOutcome::ResizeStarted { edge, .. } => {
                self.current_cursor_shape = cursor_shape_from_resize_edge(*edge);
            }
            PointerOutcome::ResizeUpdated {
                window_id,
                edge,
                frame,
            } => {
                self.current_cursor_shape = cursor_shape_from_resize_edge(*edge);
                self.apply_physical_frame_to_state(state, *window_id, *frame);
            }
            PointerOutcome::Hover {
                target: Some((_, hit)),
            } => {
                self.current_cursor_shape = cursor_shape_from_hit_target(*hit);
            }
            PointerOutcome::Hover { target: None } | PointerOutcome::PassThrough => {
                self.current_cursor_shape = CursorShape::Default;
            }
            _ => {}
        }

        outcome
    }

    /// Routes pointer button press/release in physical pixels through [`SessionLockManager`]
    /// and [`InputRouter`].
    pub fn handle_pointer_button(
        &mut self,
        state: &mut CompositorState,
        px: i32,
        py: i32,
        button: PointerButton,
        button_state: ButtonState,
        now: Instant,
    ) -> PointerOutcome {
        self.idle_notifier.record_activity(now);
        self.pointer_pos_physical = (px, py);

        if self.lock_manager.should_suppress_normal_input() {
            return PointerOutcome::PassThrough;
        }

        self.sync_windows_to_tiling(state);
        let targets = self.collect_ssd_targets(state);
        let top_target = targets.iter().find(|t| t.hit_test(px, py).is_some());
        let outcome =
            self.input_router
                .handle_pointer_button(px, py, button, button_state, top_target);

        match &outcome {
            PointerOutcome::CloseRequested { window_id } => {
                info!(window_id = *window_id, "SSD close button clicked");
                if let Some(w) = state.windows.iter().find(|w| w.id == *window_id) {
                    let rect = LogicalRect::new(
                        w.geometry.loc.x as f32,
                        w.geometry.loc.y as f32,
                        w.geometry.size.w as f32,
                        w.geometry.size.h as f32,
                    );
                    self.wobbly_manager.trigger_close(*window_id, rect);
                }
                state.close_window(*window_id);
                let _ = self.input_router.tiling_mut().remove_window(*window_id);
                self.minimized_windows.retain(|id| id != window_id);
            }
            PointerOutcome::MaximizeToggled {
                window_id,
                target_frame,
                ..
            } => {
                state.focus_window(*window_id);
                self.apply_logical_frame_to_state(state, *window_id, *target_frame);
            }
            PointerOutcome::MinimizeRequested { window_id } => {
                if !self.minimized_windows.contains(window_id) {
                    self.minimized_windows.push(*window_id);
                }
                if let Some(w) = state.windows.iter().find(|w| w.id == *window_id) {
                    let rect = LogicalRect::new(
                        w.geometry.loc.x as f32,
                        w.geometry.loc.y as f32,
                        w.geometry.size.w as f32,
                        w.geometry.size.h as f32,
                    );
                    let scale = self.fractional_scale().as_f32().max(0.5);
                    let dock_y = self.output_size.h as f32 / scale;
                    let dock_x = (self.output_size.w as f32 / scale) * 0.5;
                    self.wobbly_manager
                        .trigger_minimize(*window_id, rect, (dock_x, dock_y));
                }
            }
            PointerOutcome::MoveStarted { window_id } => {
                self.current_cursor_shape = CursorShape::Move;
                state.focus_window(*window_id);
                let _ = self
                    .input_router
                    .tiling_mut()
                    .set_focused_window(*window_id);
                if let Some(w) = state.windows.iter().find(|w| w.id == *window_id) {
                    let rect = LogicalRect::new(
                        w.geometry.loc.x as f32,
                        w.geometry.loc.y as f32,
                        w.geometry.size.w as f32,
                        w.geometry.size.h as f32,
                    );
                    let scale = self.fractional_scale().as_f32().max(0.5);
                    self.wobbly_manager.begin_drag(
                        *window_id,
                        rect,
                        px as f32 / scale,
                        py as f32 / scale,
                    );
                }
            }
            PointerOutcome::ResizeStarted { window_id, edge } => {
                self.current_cursor_shape = cursor_shape_from_resize_edge(*edge);
                state.focus_window(*window_id);
                let _ = self
                    .input_router
                    .tiling_mut()
                    .set_focused_window(*window_id);
            }
            PointerOutcome::FocusClient { window_id, .. } => {
                state.focus_window(*window_id);
                let _ = self
                    .input_router
                    .tiling_mut()
                    .set_focused_window(*window_id);
            }
            PointerOutcome::GrabEnded { window_id } => {
                self.current_cursor_shape = CursorShape::Default;
                self.wobbly_manager.end_drag(*window_id);
            }
            _ => {}
        }

        outcome
    }

    /// Builds the cached procedural wallpaper element to draw **behind** all windows & panels.
    pub fn build_wallpaper_element(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &CompositorState,
    ) -> Option<LiveRenderElements<GlesRenderer>> {
        if self.lock_manager.should_suppress_normal_rendering() {
            return None;
        }
        let scale_f = self.fractional_scale().as_f32() as f64;
        let phys_w = self.output_size.w.max(1) as u32;
        let phys_h = self.output_size.h.max(1) as u32;
        let theme_id = state.theme.id.clone();
        let needs_wallpaper = !matches!(
            &self.wallpaper_buffer,
            Some((w, h, id, _)) if *w == phys_w && *h == phys_h && id == &theme_id
        );
        if needs_wallpaper {
            let file_name = if theme_id.contains("dark") {
                "krystal-dark-aero.png"
            } else {
                "krystal-bliss-aero.png"
            };
            let candidates = [
                std::path::PathBuf::from(format!("assets/wallpapers/{file_name}")),
                std::path::PathBuf::from(format!("/usr/share/krystal/wallpapers/{file_name}")),
            ];
            let loaded_png = candidates.iter().find_map(|p| {
                let bytes = std::fs::read(p).ok()?;
                theme_engine::WallpaperGenerator::decode_png_bytes(&bytes).ok()
            });
            let pixmap_opt = loaded_png
                .map(|src| {
                    let fit = std::env::var("KRYSTAL_WALLPAPER_FIT")
                        .map(|v| theme_engine::WallpaperFitMode::from_id(&v))
                        .unwrap_or(theme_engine::WallpaperFitMode::Cover);
                    render_wallpaper_with_fit(
                        src.width(),
                        src.height(),
                        src.data(),
                        phys_w,
                        phys_h,
                        fit,
                    )
                })
                .or_else(|| {
                    theme_engine::WallpaperGenerator::rasterize_wallpaper(
                        &state.theme,
                        phys_w,
                        phys_h,
                    )
                    .ok()
                    .map(|p| (p.width() as i32, p.height() as i32, p.data().to_vec()))
                });
            if let Some((pw, ph, rgba)) = pixmap_opt {
                let buf = MemoryRenderBuffer::from_slice(
                    &rgba,
                    smithay::backend::allocator::Fourcc::Abgr8888,
                    (pw, ph),
                    1,
                    Transform::Normal,
                    None,
                );
                self.wallpaper_buffer = Some((phys_w, phys_h, theme_id, buf));
            }
        }
        self.wallpaper_buffer
            .as_ref()
            .and_then(|(_, _, _, wp_buf)| {
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((0.0, 0.0)),
                    wp_buf,
                    None,
                    None,
                    Some(Size::from((
                        ((phys_w as f64) / scale_f).round().max(1.0) as i32,
                        ((phys_h as f64) / scale_f).round().max(1.0) as i32,
                    ))),
                    Kind::Unspecified,
                )
                .ok()
                .map(LiveRenderElements::Memory)
            })
    }

    /// Builds only the topmost Cursor and Switcher/Lock overlays (never SSDs),
    /// so `Layer::Overlay` / `Layer::Top` and client windows stay in strict front-to-back order.
    pub fn build_top_overlay_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        username: &str,
    ) -> Result<Vec<LiveRenderElements<GlesRenderer>>> {
        let mut elements = Vec::new();
        let scale_f = self.fractional_scale().as_f32() as f64;

        // 1. Cursor is ALWAYS topmost.
        let (px, py) = self.pointer_pos_physical;
        let cursor = self.current_cursor_buffer().clone();
        let cursor_x = (px - cursor.hotspot_x) as f64;
        let cursor_y = (py - cursor.hotspot_y) as f64;
        if let Ok(cursor_elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::from((cursor_x, cursor_y)),
            &cursor.buffer,
            None,
            None,
            Some(Size::from((
                ((cursor.width as f64) / scale_f).round().max(1.0) as i32,
                ((cursor.height as f64) / scale_f).round().max(1.0) as i32,
            ))),
            Kind::Cursor,
        ) {
            elements.push(LiveRenderElements::Memory(cursor_elem));
        }

        // 2. Session lock or Alt+Tab switcher overlays sit above layer surfaces.
        let full_logical_size = Some(Size::from((
            ((self.output_size.w.max(1) as f64) / scale_f)
                .round()
                .max(1.0) as i32,
            ((self.output_size.h.max(1) as f64) / scale_f)
                .round()
                .max(1.0) as i32,
        )));
        if self.lock_manager.should_suppress_normal_rendering() {
            let _ = self.render_lock_overlay(username)?;
            if let Some(lock_buf) = &self.lock_buffer
                && let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((0.0, 0.0)),
                    lock_buf,
                    None,
                    None,
                    full_logical_size,
                    Kind::Unspecified,
                )
            {
                elements.push(LiveRenderElements::Memory(elem));
            }
        } else if self.switcher.is_active() {
            let _ = self.render_switcher_overlay()?;
            if let Some(sw_buf) = &self.switcher_buffer
                && let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((0.0, 0.0)),
                    sw_buf,
                    None,
                    None,
                    full_logical_size,
                    Kind::Unspecified,
                )
            {
                elements.push(LiveRenderElements::Memory(elem));
            }
        }

        Ok(elements)
    }

    /// Builds Smithay [`LiveRenderElements`] for the current frame (SSD buffers, switcher/lock
    /// overlays, and cursor buffer).
    pub fn build_custom_elements(
        &mut self,
        renderer: &mut GlesRenderer,
        state: &CompositorState,
        username: &str,
    ) -> Result<Vec<LiveRenderElements<GlesRenderer>>> {
        let mut elements = Vec::new();
        let scale_f = self.fractional_scale().as_f32() as f64;

        if self.lock_manager.should_suppress_normal_rendering() {
            let _ = self.render_lock_overlay(username)?;
            if let Some(lock_buf) = &self.lock_buffer
                && let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((0.0, 0.0)),
                    lock_buf,
                    None,
                    None,
                    None,
                    Kind::Unspecified,
                )
            {
                elements.push(LiveRenderElements::Memory(elem));
            }
        } else {
            let ssd_infos = self.prepare_ssd_for_windows(state)?;
            for info in ssd_infos {
                let frame_logical_size = Some(Size::from((
                    ((info.geometry.frame_rect.width as f64) / scale_f)
                        .round()
                        .max(1.0) as i32,
                    ((info.geometry.frame_rect.height as f64) / scale_f)
                        .round()
                        .max(1.0) as i32,
                )));
                let tb_logical_size = Some(Size::from((
                    ((info.geometry.titlebar_rect.width as f64) / scale_f)
                        .round()
                        .max(1.0) as i32,
                    ((info.geometry.titlebar_rect.height as f64) / scale_f)
                        .round()
                        .max(1.0) as i32,
                )));
                if let Ok(frame_elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((info.frame_origin.0 as f64, info.frame_origin.1 as f64)),
                    &info.frame_buffer,
                    None,
                    None,
                    frame_logical_size,
                    Kind::Unspecified,
                ) {
                    elements.push(LiveRenderElements::Memory(frame_elem));
                }
                if let Ok(tb_elem) = MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    Point::from((info.titlebar_origin.0 as f64, info.titlebar_origin.1 as f64)),
                    &info.titlebar_buffer,
                    None,
                    None,
                    tb_logical_size,
                    Kind::Unspecified,
                ) {
                    elements.push(LiveRenderElements::Memory(tb_elem));
                }
            }

            if self.switcher.is_active() {
                let _ = self.render_switcher_overlay()?;
                if let Some(sw_buf) = &self.switcher_buffer
                    && let Ok(elem) = MemoryRenderBufferRenderElement::from_buffer(
                        renderer,
                        Point::from((0.0, 0.0)),
                        sw_buf,
                        None,
                        None,
                        None,
                        Kind::Unspecified,
                    )
                {
                    elements.push(LiveRenderElements::Memory(elem));
                }
            }
        }

        // Render cursor buffer on top using CursorThemeManager.
        let (px, py) = self.pointer_pos_physical;
        let cursor = self.current_cursor_buffer().clone();
        let cursor_x = (px - cursor.hotspot_x) as f64;
        let cursor_y = (py - cursor.hotspot_y) as f64;
        if let Ok(cursor_elem) = MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            Point::from((cursor_x, cursor_y)),
            &cursor.buffer,
            None,
            None,
            Some(Size::from((
                ((cursor.width as f64) / scale_f).round().max(1.0) as i32,
                ((cursor.height as f64) / scale_f).round().max(1.0) as i32,
            ))),
            Kind::Cursor,
        ) {
            elements.push(LiveRenderElements::Memory(cursor_elem));
        }

        Ok(elements)
    }

    fn apply_tiling_outcome(&self, state: &mut CompositorState, outcome: &ActionOutcome) {
        match outcome {
            ActionOutcome::FocusChanged { current, .. } => {
                state.focus_window(*current);
            }
            ActionOutcome::WorkspaceModeChanged { updated, .. }
            | ActionOutcome::WindowFloatingChanged { updated, .. }
            | ActionOutcome::LayoutUpdated(updated) => {
                self.apply_tiling_rects(state, updated);
            }
            ActionOutcome::NoOp => {}
        }
    }

    fn apply_tiling_rects(&self, state: &mut CompositorState, updated: &[WindowLayoutRect]) {
        for item in updated {
            self.apply_logical_frame_to_state(state, item.window_id, item.client);
        }
    }

    fn apply_logical_frame_to_state(
        &self,
        state: &mut CompositorState,
        window_id: u64,
        rect: Rect,
    ) {
        if let Some(win) = state.windows.iter_mut().find(|w| w.id == window_id) {
            win.geometry = Rectangle::new(
                Point::from((rect.x, rect.y)),
                Size::from((rect.width as i32, rect.height as i32)),
            );
            if let Some(wl_win) = win.window.clone() {
                state.space.map_element(wl_win, (rect.x, rect.y), false);
            }
        }
    }

    fn apply_physical_frame_to_state(
        &self,
        state: &mut CompositorState,
        window_id: u64,
        phys_frame: Rect,
    ) {
        let scale = self.fractional_scale();
        let scale_f = scale.as_f32();
        let manifest = self.render_pipeline.manifest();
        let logical_x = (phys_frame.x as f32 / scale_f).round() as i32;
        let logical_y = (phys_frame.y as f32 / scale_f).round() as i32;
        let approx_w = (phys_frame.width as f32 / scale_f).round().max(1.0) as u32;
        let approx_h = (phys_frame.height as f32 / scale_f).round().max(1.0) as u32;
        let ssd = SsdGeometry::from_manifest(manifest, scale, approx_w, approx_h);
        let client_w = phys_frame.width.saturating_sub(ssd.border_width * 2).max(1);
        let client_h = phys_frame
            .height
            .saturating_sub(ssd.titlebar_rect.height + ssd.border_width * 2)
            .max(1);
        let logical_client_w = (client_w as f32 / scale_f).round().max(1.0) as i32;
        let logical_client_h = (client_h as f32 / scale_f).round().max(1.0) as i32;
        let logical_client_x = logical_x + ((ssd.client_rect.x as f32) / scale_f).round() as i32;
        let logical_client_y = logical_y + ((ssd.client_rect.y as f32) / scale_f).round() as i32;

        if let Some(win) = state.windows.iter_mut().find(|w| w.id == window_id) {
            win.geometry = Rectangle::new(
                Point::from((logical_client_x, logical_client_y)),
                Size::from((logical_client_w, logical_client_h)),
            );
            if let Some(wl_win) = win.window.clone() {
                state
                    .space
                    .map_element(wl_win, (logical_client_x, logical_client_y), false);
            }
        }
    }
}

/// Runs the compositor using the nested `winit` + `GlesRenderer` backend.
pub fn run_winit(ipc_socket_path: Option<PathBuf>) -> Result<()> {
    let mut display: Display<CompositorState> = Display::new().context("create Wayland display")?;
    let dh = display.handle();

    let mut state = CompositorState::new(&dh);
    state.set_theme(ThemeManifest::load_active_or_aero());

    let (mut backend, mut winit_evt_loop) = winit::init::<GlesRenderer>()
        .map_err(|err| anyhow!("initialize winit GLES backend: {err:?}"))?;

    let initial_size = backend.window_size();
    let initial_scale = backend.scale_factor();
    let output_mode = OutputMode {
        size: initial_size,
        refresh: 60_000,
    };
    let output = state.add_output("WINIT-1", output_mode, initial_scale, (0, 0).into());
    // Smithay's `winit` GLES backend presents from a bottom-left origin framebuffer.
    // Setting `Transform::Flipped180` puts Wayland surfaces right-side up and bottom panels at the bottom.
    output.change_current_state(
        Some(output_mode),
        Some(Transform::Flipped180),
        Some(Scale::Fractional(initial_scale)),
        Some((0, 0).into()),
    );
    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    let start_time = Instant::now();
    let mut runtime =
        LiveCompositorRuntime::new(state.theme.clone(), initial_size, initial_scale, start_time)?;

    let (listener, socket_name) = crate::state::bind_wayland_socket()?;
    info!(wayland_display = %socket_name, "Wayland compositor socket bound");

    let ipc_path = ipc_socket_path.unwrap_or_else(IpcServer::default_socket_path);
    let mut ipc_server = IpcServer::bind(ipc_path)?;

    // Use the active theme's accent/titlebar tone so the desktop has a crisp backdrop
    // instead of flat light-gray `#EFEFEF`.
    let [r, g, b, _a] = parse_hex_color(&state.theme.colors.titlebar_active);
    let clear_color = Color32F::new(r * 0.72, g * 0.72, b * 0.72, 1.0);
    let username = std::env::var("USER").unwrap_or_else(|_| "user".to_string());
    let mut last_frame_time = Instant::now();

    while state.running {
        let mut current_size = backend.window_size();
        let mut current_scale = backend.scale_factor();
        let now = Instant::now();
        let dt_secs = now
            .saturating_duration_since(last_frame_time)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        last_frame_time = now;

        let status = winit_evt_loop.dispatch_new_events(|event| match event {
            WinitEvent::Resized { size, scale_factor } => {
                current_size = size;
                current_scale = scale_factor;
                let mode = OutputMode {
                    size,
                    refresh: 60_000,
                };
                output.change_current_state(
                    Some(mode),
                    Some(Transform::Flipped180),
                    Some(Scale::Fractional(scale_factor)),
                    None,
                );
                output.set_preferred(mode);
                if let Err(err) = runtime.resize_output(size, scale_factor) {
                    warn!(?err, "failed to resize LiveCompositorRuntime output");
                }
            }
            WinitEvent::Input(input_event) => {
                handle_input_event(
                    &mut state,
                    &mut runtime,
                    input_event,
                    current_size,
                    current_scale,
                    now,
                );
            }
            _ => {}
        });

        match status {
            PumpStatus::Continue => {}
            PumpStatus::Exit(_) => {
                state.running = false;
                break;
            }
        }

        let idle_events = runtime.tick_idle(now);
        if !idle_events.is_empty() {
            debug!(count = idle_events.len(), "processed idle timer events");
        }

        while let Some(stream) = listener.accept()? {
            if let Err(err) = display
                .handle()
                .insert_client(stream, Arc::new(ClientState::default()))
            {
                warn!(?err, "failed to insert Wayland client");
            }
        }

        ipc_server.poll(&mut state);
        runtime.sync_theme_from_state(&state);
        runtime.sync_lock_from_state(&state);
        display.dispatch_clients(&mut state)?;
        {
            let mut layer_map = smithay::desktop::layer_map_for_output(&output);
            layer_map.cleanup();
        }

        let _ = runtime.tick_wobbly(dt_secs);
        if state.window_animator.active_count() > 0 {
            let _ = state.window_animator.advance(dt_secs * 1000.0);
        }
        let _ = runtime.tick_desktop_transition(dt_secs * 1000.0);
        let spotlight_active = runtime
            .pending_global_shortcuts
            .contains(&GlobalShortcut::KRunner);
        let _ = runtime.schedule_spotlight_vitral_blur(spotlight_active);

        backend
            .bind()
            .map_err(|err| anyhow!("bind winit EGL context: {err:?}"))?;

        let render_scale = runtime.fractional_scale().as_f32();
        let render_result = if runtime.lock_manager.should_suppress_normal_rendering() {
            let top_overlays = runtime
                .build_top_overlay_elements(backend.renderer(), &username)
                .unwrap_or_default();
            render_output::<GlesRenderer, LiveRenderElements<GlesRenderer>, _, _>(
                &output,
                backend.renderer(),
                render_scale,
                0,
                std::iter::empty::<&Space<Window>>(),
                &top_overlays,
                &mut damage_tracker,
                clear_color,
            )
        } else {
            let ordered = build_output_render_elements(
                backend.renderer(),
                &state,
                &mut runtime,
                &output,
                &username,
            );
            damage_tracker.render_output(backend.renderer(), 0, &ordered, clear_color)
        };

        let damage = match render_result {
            Ok(res) => res.damage.cloned(),
            Err(err) => {
                warn!(?err, "winit render_output failed");
                Some(vec![Rectangle::from_size(current_size)])
            }
        };

        let elapsed_ms = start_time.elapsed().as_millis() as u32;
        state.fulfill_screencopy_requests(elapsed_ms);
        state.send_frames(elapsed_ms);
        state.space.refresh();

        display.flush_clients()?;

        if let Err(err) = backend.submit(damage.as_deref()) {
            warn!(?err, "winit backend submit failed");
        }
    }

    Ok(())
}

/// Builds the strict front-to-back render elements list for a single [`smithay::output::Output`],
/// shared identically between the nested `winit` backend and the bare-metal `DRM/KMS` backend.
///
/// Order (front -> back):
/// 1. Cursor + Lock/Alt+Tab Switcher overlays
/// 2. `Layer::Overlay` & `Layer::Top` (`shell-kicker` menus, Quick Settings, toasts, bottom panel)
/// 3. Per window (front-to-back): `xdg_popup`s -> Client surface -> SSD titlebar & frame
/// 4. `Layer::Bottom` & `Layer::Background`
/// 5. Wallpaper
pub(crate) fn build_output_render_elements(
    renderer: &mut GlesRenderer,
    state: &CompositorState,
    runtime: &mut LiveCompositorRuntime,
    output: &smithay::output::Output,
    username: &str,
) -> Vec<LiveRenderElements<GlesRenderer>> {
    let top_overlays = match runtime.build_top_overlay_elements(renderer, username) {
        Ok(elems) => elems,
        Err(err) => {
            warn!(?err, "failed to build top compositor overlays");
            Vec::new()
        }
    };
    if runtime.lock_manager.should_suppress_normal_rendering() {
        return top_overlays;
    }

    let ssd_infos = runtime.prepare_ssd_for_windows(state).unwrap_or_default();
    let wallpaper_element = runtime.build_wallpaper_element(renderer, state);

    let output_scale_f64 = output.current_scale().fractional_scale().max(0.5);
    let scale = smithay::utils::Scale::from(output_scale_f64);
    let output_loc = output.current_location();
    let output_origin_phys: Point<i32, Physical> = output_loc.to_physical_precise_round(scale);

    let mut ordered: Vec<LiveRenderElements<GlesRenderer>> = top_overlays;

    // 2. Layer::Overlay & Layer::Top
    let layer_map = smithay::desktop::layer_map_for_output(output);
    for layer in [
        smithay::wayland::shell::wlr_layer::Layer::Overlay,
        smithay::wayland::shell::wlr_layer::Layer::Top,
    ] {
        for surface in layer_map.layers_on(layer) {
            if let Some(geo) = layer_map.layer_geometry(surface) {
                let loc = geo.loc.to_physical_precise_round(scale);
                ordered.extend(
                    smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                        renderer,
                        surface.wl_surface(),
                        loc,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    ),
                );
            }
        }
    }

    // 3. Per window (front-to-back): Popups -> Client surface -> SSD titlebar & frame
    for win in state.space.elements().rev() {
        let managed_id = state
            .windows
            .iter()
            .find(|m| m.window.as_ref() == Some(win))
            .map(|m| m.id);

        // Compute spring-mass wobbly trailing displacement & active effect opacity.
        let (wobble_dx, wobble_dy, eff_alpha) = if let Some(id) = managed_id {
            let (mut dx, mut dy) = (0.0_f64, 0.0_f64);
            if let Some(mesh) = runtime.wobbly_manager.mesh_for(id)
                && let Some(loc) = state.space.element_location(win)
            {
                // Average the spring-mesh offset relative to the target logical top-left.
                let mut sum_dx = 0.0_f32;
                let mut sum_dy = 0.0_f32;
                let nodes = mesh.control_points();
                let count = nodes.len() as f32;
                let rect_w = mesh.rect().w.max(1.0);
                let rect_h = mesh.rect().h.max(1.0);
                for (idx, node) in nodes.iter().enumerate() {
                    let gx = (idx % crate::wobbly::WOBBLY_GRID_COLS) as f32
                        / (crate::wobbly::WOBBLY_GRID_COLS - 1) as f32;
                    let gy = (idx / crate::wobbly::WOBBLY_GRID_COLS) as f32
                        / (crate::wobbly::WOBBLY_GRID_ROWS - 1) as f32;
                    let rest_x = loc.x as f32 + gx * rect_w;
                    let rest_y = loc.y as f32 + gy * rect_h;
                    sum_dx += node.pos_x - rest_x;
                    sum_dy += node.pos_y - rest_y;
                }
                dx = ((sum_dx / count) as f64 * output_scale_f64).clamp(-96.0, 96.0);
                dy = ((sum_dy / count) as f64 * output_scale_f64).clamp(-96.0, 96.0);
            }
            let alpha = runtime
                .wobbly_manager
                .active_effect(id)
                .map(|eff| {
                    if let Some(zf) = eff.zoom_fade() {
                        zf.opacity
                    } else if let Some(bd) = eff.burn_dissolve() {
                        bd.opacity
                    } else if let Some(ml) = eff.magic_lamp() {
                        ml.opacity
                    } else {
                        1.0
                    }
                })
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            (dx, dy, alpha)
        } else {
            (0.0, 0.0, 1.0)
        };

        if let Some(loc) = state.space.element_location(win) {
            let rel_loc = loc - output_loc;
            let mut phys_loc = rel_loc.to_physical_precise_round(scale);
            phys_loc.x += wobble_dx.round() as i32;
            phys_loc.y += wobble_dy.round() as i32;

            // Render active xdg_popups (menus, dropdowns, Electron/Antigravity context menus)
            // strictly IN FRONT OF their parent window.
            if let Some(wl_surf) = win.wl_surface() {
                for (popup, popup_offset) in
                    smithay::desktop::PopupManager::popups_for_surface(&wl_surf)
                {
                    let mut popup_phys = (rel_loc + popup_offset - popup.geometry().loc)
                        .to_physical_precise_round(scale);
                    popup_phys.x += wobble_dx.round() as i32;
                    popup_phys.y += wobble_dy.round() as i32;
                    ordered.extend(
                        smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                            renderer,
                            popup.wl_surface(),
                            popup_phys,
                            scale,
                            eff_alpha,
                            Kind::Unspecified,
                        ),
                    );
                }
            }

            // Client surface IN FRONT OF its own SSD frame.
            ordered.extend(
                smithay::backend::renderer::element::AsRenderElements::render_elements(
                    win, renderer, phys_loc, scale, eff_alpha,
                ),
            );
        }

        // SSD titlebar & frame strictly BEHIND client pixels, with explicit logical size to
        // prevent HiDPI double-scaling on 1.5x/2x outputs.
        if let Some(managed_id) = managed_id
            && let Some(info) = ssd_infos.iter().find(|s| s.window_id == managed_id)
        {
            let tb_logical_size = Some(Size::from((
                ((info.geometry.titlebar_rect.width as f64) / output_scale_f64)
                    .round()
                    .max(1.0) as i32,
                ((info.geometry.titlebar_rect.height as f64) / output_scale_f64)
                    .round()
                    .max(1.0) as i32,
            )));
            let frame_logical_size = Some(Size::from((
                ((info.geometry.frame_rect.width as f64) / output_scale_f64)
                    .round()
                    .max(1.0) as i32,
                ((info.geometry.frame_rect.height as f64) / output_scale_f64)
                    .round()
                    .max(1.0) as i32,
            )));
            let tb_x = (info.titlebar_origin.0 - output_origin_phys.x) as f64 + wobble_dx;
            let tb_y = (info.titlebar_origin.1 - output_origin_phys.y) as f64 + wobble_dy;
            let fr_x = (info.frame_origin.0 - output_origin_phys.x) as f64 + wobble_dx;
            let fr_y = (info.frame_origin.1 - output_origin_phys.y) as f64 + wobble_dy;
            if let Ok(tb_elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                Point::from((tb_x, tb_y)),
                &info.titlebar_buffer,
                None,
                None,
                tb_logical_size,
                Kind::Unspecified,
            ) {
                ordered.push(LiveRenderElements::Memory(tb_elem));
            }
            if let Ok(frame_elem) = MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                Point::from((fr_x, fr_y)),
                &info.frame_buffer,
                None,
                None,
                frame_logical_size,
                Kind::Unspecified,
            ) {
                ordered.push(LiveRenderElements::Memory(frame_elem));
            }
        }
    }

    // 4. Layer::Bottom & Layer::Background
    for layer in [
        smithay::wayland::shell::wlr_layer::Layer::Bottom,
        smithay::wayland::shell::wlr_layer::Layer::Background,
    ] {
        for surface in layer_map.layers_on(layer) {
            if let Some(geo) = layer_map.layer_geometry(surface) {
                let loc = geo.loc.to_physical_precise_round(scale);
                ordered.extend(
                    smithay::backend::renderer::element::surface::render_elements_from_surface_tree(
                        renderer,
                        surface.wl_surface(),
                        loc,
                        scale,
                        1.0,
                        Kind::Unspecified,
                    ),
                );
            }
        }
    }
    drop(layer_map);

    // 5. Wallpaper at the very back.
    if let Some(wp) = wallpaper_element {
        ordered.push(wp);
    }

    ordered
}

fn handle_input_event(
    state: &mut CompositorState,
    runtime: &mut LiveCompositorRuntime,
    event: InputEvent<smithay::backend::winit::WinitInput>,
    output_size: Size<i32, Physical>,
    scale_factor: f64,
    now: Instant,
) {
    match event {
        InputEvent::Keyboard { event } => {
            if let Some(keyboard) = state.keyboard.clone() {
                let serial = SERIAL_COUNTER.next_serial();
                let time = InputEventTrait::time_msec(&event);
                let key_state = event.state();
                let pressed = key_state == KeyState::Pressed;

                keyboard.input::<(), _>(
                    state,
                    event.key_code(),
                    key_state,
                    serial,
                    time,
                    |comp_state, modifiers, handle| {
                        let sym = handle.modified_sym();
                        let mods = KeyModifiers {
                            super_key: modifiers.logo,
                            shift: modifiers.shift,
                            ctrl: modifiers.ctrl,
                            alt: modifiers.alt,
                        };

                        if !pressed
                            && (sym == Keysym::Alt_L || sym == Keysym::Alt_R)
                            && let LiveKeyOutcome::SwitcherCommitted { .. } =
                                runtime.handle_alt_release(comp_state, now)
                        {
                            return FilterResult::Intercept(());
                        }

                        if pressed
                            && mods.alt
                            && (sym == Keysym::Tab || sym == Keysym::ISO_Left_Tab)
                        {
                            let reverse = mods.shift || sym == Keysym::ISO_Left_Tab;
                            let _ = runtime.handle_alt_tab(comp_state, reverse, now);
                            return FilterResult::Intercept(());
                        }

                        let input_key = keysym_to_input_key(sym);
                        let typed_char = sym.key_char();
                        match runtime
                            .handle_key_event(comp_state, mods, input_key, pressed, typed_char, now)
                        {
                            LiveKeyOutcome::GlobalShortcut(shortcut) => {
                                runtime.execute_global_shortcut(comp_state, shortcut);
                                FilterResult::Intercept(())
                            }
                            LiveKeyOutcome::KeybindAction(action) => {
                                runtime.execute_keybind_action(comp_state, &action);
                                FilterResult::Intercept(())
                            }
                            LiveKeyOutcome::ForwardToClient => FilterResult::Forward,
                            _ => FilterResult::Intercept(()),
                        }
                    },
                );
            }
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let logical_size = output_size
                .to_f64()
                .to_logical(UtilsScale::from(scale_factor));
            let raw_pos = event.position_transformed(logical_size.to_i32_round());
            let pos = clamp_pointer_for_state(state, raw_pos);
            let phys_x = (pos.x * scale_factor).round() as i32;
            let phys_y = (pos.y * scale_factor).round() as i32;

            // Hit-test wlr-layer-shell surfaces (`shell-kicker` panel & popup menus on Overlay/Top)
            // BEFORE regular windows in `state.space` so clicking the K orb or menus always works.
            let layer_surface_under = state.space.outputs().next().and_then(|out| {
                let layer_map = smithay::desktop::layer_map_for_output(out);
                for layer in [
                    smithay::wayland::shell::wlr_layer::Layer::Overlay,
                    smithay::wayland::shell::wlr_layer::Layer::Top,
                    smithay::wayland::shell::wlr_layer::Layer::Bottom,
                ] {
                    if let Some(surface) = layer_map.layer_under(layer, pos)
                        && let Some(geo) = layer_map.layer_geometry(surface)
                        && let Some((s, s_loc)) = surface.surface_under(
                            pos - geo.loc.to_f64(),
                            smithay::desktop::WindowSurfaceType::ALL,
                        )
                    {
                        return Some((s, (s_loc + geo.loc).to_f64()));
                    }
                }
                None
            });

            if layer_surface_under.is_some() {
                runtime.idle_notifier.record_activity(now);
                runtime.pointer_pos_physical = (phys_x, phys_y);
                runtime.current_cursor_shape = CursorShape::Default;
            } else {
                let _ = runtime.handle_pointer_motion(state, phys_x, phys_y, now);
            }
            if runtime.lock_manager.should_suppress_normal_input() {
                return;
            }

            let surface_under = layer_surface_under.or_else(|| {
                state.space.element_under(pos).and_then(|(window, loc)| {
                    window
                        .surface_under(pos - loc.to_f64(), smithay::desktop::WindowSurfaceType::ALL)
                        .map(|(s, s_loc)| (s, (s_loc + loc).to_f64()))
                })
            });

            if let Some(pointer) = state.pointer.clone() {
                let serial = SERIAL_COUNTER.next_serial();
                let time = InputEventTrait::time_msec(&event);
                pointer.motion(
                    state,
                    surface_under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time,
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::PointerButton { event } => {
            let serial = SERIAL_COUNTER.next_serial();
            let time = InputEventTrait::time_msec(&event);
            let button_code = event.button_code();
            let smithay_state = event.state();

            let (logical_pos, px, py) = if let Some(pointer) = state.pointer.as_ref() {
                let loc = pointer.current_location();
                (
                    loc,
                    (loc.x * scale_factor).round() as i32,
                    (loc.y * scale_factor).round() as i32,
                )
            } else {
                let (rx, ry) = runtime.pointer_pos_physical();
                (
                    Point::from((rx as f64 / scale_factor, ry as f64 / scale_factor)),
                    rx,
                    ry,
                )
            };

            let over_top_layer = state.space.outputs().next().is_some_and(|out| {
                let layer_map = smithay::desktop::layer_map_for_output(out);
                [
                    smithay::wayland::shell::wlr_layer::Layer::Overlay,
                    smithay::wayland::shell::wlr_layer::Layer::Top,
                ]
                .into_iter()
                .any(|layer| layer_map.layer_under(layer, logical_pos).is_some())
            });

            if !over_top_layer {
                let button = match button_code {
                    0x110 => PointerButton::Left,
                    0x111 => PointerButton::Right,
                    0x112 => PointerButton::Middle,
                    other => PointerButton::Other(other),
                };
                let btn_state = match smithay_state {
                    SmithayButtonState::Pressed => ButtonState::Pressed,
                    SmithayButtonState::Released => ButtonState::Released,
                };
                let outcome = runtime.handle_pointer_button(state, px, py, button, btn_state, now);
                if matches!(
                    outcome,
                    PointerOutcome::CloseRequested { .. }
                        | PointerOutcome::MaximizeToggled { .. }
                        | PointerOutcome::MinimizeRequested { .. }
                        | PointerOutcome::MoveStarted { .. }
                        | PointerOutcome::ResizeStarted { .. }
                ) {
                    return;
                }
            } else {
                runtime.idle_notifier.record_activity(now);
            }
            if runtime.lock_manager.should_suppress_normal_input() {
                return;
            }

            if let Some(pointer) = state.pointer.clone() {
                pointer.button(
                    state,
                    &ButtonEvent {
                        serial,
                        time,
                        button: button_code,
                        state: smithay_state,
                    },
                );
                pointer.frame(state);
            }
        }
        InputEvent::PointerAxis { event } => {
            runtime.idle_notifier.record_activity(now);
            if runtime.lock_manager.should_suppress_normal_input() {
                return;
            }
            if let Some(pointer) = state.pointer.clone() {
                let time = InputEventTrait::time_msec(&event);
                let mut frame = AxisFrame::new(time).source(event.source());
                if let Some(horizontal) = event.amount(Axis::Horizontal) {
                    frame = frame.value(Axis::Horizontal, horizontal);
                }
                if let Some(vertical) = event.amount(Axis::Vertical) {
                    frame = frame.value(Axis::Vertical, vertical);
                }
                pointer.axis(state, frame);
                pointer.frame(state);
            }
        }
        _ => {}
    }
}

pub(crate) fn clamp_pointer_for_state(
    state: &CompositorState,
    proposed: Point<f64, smithay::utils::Logical>,
) -> Point<f64, smithay::utils::Logical> {
    if state.pointer_constraint_state.is_empty() {
        return proposed;
    }
    let Some(pointer) = state.pointer.as_ref() else {
        return proposed;
    };
    let current = pointer.current_location();
    let active_surface = pointer.current_focus().or_else(|| {
        state
            .space
            .element_under(current)
            .and_then(|(window, loc)| {
                window
                    .surface_under(
                        current - loc.to_f64(),
                        smithay::desktop::WindowSurfaceType::ALL,
                    )
                    .map(|(s, _)| s)
            })
    });
    if let Some(surface) = active_surface {
        use smithay::reexports::wayland_server::Resource;
        let surface_id = format!("{:?}", surface.id());
        return state
            .pointer_constraint_state
            .clamp_pointer(&surface_id, current, proposed);
    }
    proposed
}

fn spawn_detached(command: &str) {
    debug!(%command, "spawning detached keybind command");
    if let Err(err) = std::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .spawn()
    {
        warn!(%command, ?err, "failed to spawn keybind command");
    }
}

pub(crate) fn keysym_to_input_key(sym: Keysym) -> InputKey {
    match sym {
        Keysym::Left => InputKey::Left,
        Keysym::Right => InputKey::Right,
        Keysym::Up => InputKey::Up,
        Keysym::Down => InputKey::Down,
        Keysym::Return | Keysym::KP_Enter => InputKey::Return,
        Keysym::Escape => InputKey::Escape,
        Keysym::Tab | Keysym::ISO_Left_Tab => InputKey::Tab,
        Keysym::space => InputKey::Space,
        Keysym::Print | Keysym::Sys_Req => InputKey::Print,
        Keysym::BackSpace => InputKey::BackSpace,
        Keysym::Delete => InputKey::Delete,
        Keysym::F1 => InputKey::F1,
        Keysym::F2 => InputKey::F2,
        Keysym::F3 => InputKey::F3,
        Keysym::F4 => InputKey::F4,
        Keysym::F5 => InputKey::F5,
        Keysym::F6 => InputKey::F6,
        Keysym::F7 => InputKey::F7,
        Keysym::F8 => InputKey::F8,
        Keysym::F9 => InputKey::F9,
        Keysym::F10 => InputKey::F10,
        Keysym::F11 => InputKey::F11,
        Keysym::F12 => InputKey::F12,
        Keysym::t | Keysym::T => InputKey::KeyT,
        Keysym::f | Keysym::F => InputKey::KeyF,
        Keysym::d | Keysym::D => InputKey::KeyD,
        Keysym::q | Keysym::Q => InputKey::KeyQ,
        Keysym::e | Keysym::E => InputKey::KeyE,
        Keysym::c | Keysym::C => InputKey::KeyC,
        Keysym::m | Keysym::M => InputKey::KeyM,
        Keysym::l | Keysym::L => InputKey::KeyL,
        Keysym::s | Keysym::S => InputKey::KeyS,
        Keysym::r | Keysym::R => InputKey::KeyR,
        Keysym::_0 => InputKey::Digit(0),
        Keysym::_1 => InputKey::Digit(1),
        Keysym::_2 => InputKey::Digit(2),
        Keysym::_3 => InputKey::Digit(3),
        Keysym::_4 => InputKey::Digit(4),
        Keysym::_5 => InputKey::Digit(5),
        Keysym::_6 => InputKey::Digit(6),
        Keysym::_7 => InputKey::Digit(7),
        Keysym::_8 => InputKey::Digit(8),
        Keysym::_9 => InputKey::Digit(9),
        Keysym::XF86_AudioRaiseVolume => InputKey::XF86AudioRaiseVolume,
        Keysym::XF86_AudioLowerVolume => InputKey::XF86AudioLowerVolume,
        Keysym::XF86_AudioMute => InputKey::XF86AudioMute,
        Keysym::XF86_AudioPlay => InputKey::XF86AudioPlay,
        Keysym::XF86_AudioNext => InputKey::XF86AudioNext,
        Keysym::XF86_AudioPrev => InputKey::XF86AudioPrev,
        Keysym::XF86_MonBrightnessUp => InputKey::XF86MonBrightnessUp,
        Keysym::XF86_MonBrightnessDown => InputKey::XF86MonBrightnessDown,
        other => {
            if let Some(ch) = other.key_char()
                && ch.is_ascii_alphabetic()
            {
                InputKey::Char(ch.to_ascii_lowercase())
            } else {
                InputKey::Other(other.raw())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use smithay::reexports::wayland_server::Display;
    use theme_engine::ThemeManifest;

    use super::*;
    use crate::{
        session_lock::{LockState, MockPasswordVerifier},
        tiling::WorkspaceLayoutMode,
    };

    fn test_state() -> (Display<CompositorState>, CompositorState) {
        let display: Display<CompositorState> = Display::new().expect("wayland display");
        let dh = display.handle();
        let mut state = CompositorState::new(&dh);
        state.register_headless_window(
            "org.kde.konsole",
            "Konsole",
            Rectangle::new(Point::from((80, 80)), Size::from((640, 480))),
        );
        state.register_headless_window(
            "org.kde.kate",
            "Kate",
            Rectangle::new(Point::from((760, 80)), Size::from((640, 480))),
        );
        (display, state)
    }

    #[test]
    fn runtime_generates_ssd_elements_cursor_and_blur_schedule() {
        let (_display, state) = test_state();
        let now = Instant::now();
        let mut runtime = LiveCompositorRuntime::new(
            ThemeManifest::plastik_2026(),
            Size::from((1920, 1080)),
            1.5,
            now,
        )
        .expect("runtime init");

        let ssd_infos = runtime
            .prepare_ssd_for_windows(&state)
            .expect("SSD generation succeeds");
        assert_eq!(ssd_infos.len(), 2);
        assert!(ssd_infos[0].geometry.titlebar_rect.height > 0);
        assert!(ssd_infos[0].geometry.frame_rect.width > 640);
        assert!(runtime.render_pipeline.ssd_cache_len() >= 2);

        assert!(!runtime.blur_scheduler().passes().is_empty());

        let cursor = runtime.current_cursor_buffer();
        assert!(cursor.width >= 16);
        assert_eq!(
            cursor.rgba.len(),
            (cursor.width * cursor.height * 4) as usize
        );
    }

    #[test]
    fn runtime_routes_ssd_pointer_clicks_tiling_and_global_shortcuts() {
        let (_display, mut state) = test_state();
        let now = Instant::now();
        let mut runtime = LiveCompositorRuntime::new(
            ThemeManifest::plastik_2026(),
            Size::from((1920, 1080)),
            1.0,
            now,
        )
        .expect("runtime init");

        // Global shortcuts: Alt+F2, Super+Space, Super+Alt+Space
        assert_eq!(
            runtime.handle_key_event(
                &mut state,
                KeyModifiers {
                    alt: true,
                    ..Default::default()
                },
                InputKey::F2,
                true,
                None,
                now,
            ),
            LiveKeyOutcome::GlobalShortcut(GlobalShortcut::KRunner)
        );
        assert_eq!(
            runtime.handle_key_event(
                &mut state,
                KeyModifiers {
                    super_key: true,
                    alt: true,
                    ..Default::default()
                },
                InputKey::Space,
                true,
                None,
                now,
            ),
            LiveKeyOutcome::GlobalShortcut(GlobalShortcut::PowerUserMenu)
        );
        assert_eq!(
            runtime.take_global_shortcuts(),
            vec![GlobalShortcut::KRunner, GlobalShortcut::PowerUserMenu]
        );

        // Tiling: Super+T toggles workspace layout mode
        let outcome = runtime.handle_key_event(
            &mut state,
            KeyModifiers {
                super_key: true,
                ..Default::default()
            },
            InputKey::KeyT,
            true,
            None,
            now,
        );
        assert!(matches!(
            outcome,
            LiveKeyOutcome::Tiling(ActionOutcome::WorkspaceModeChanged {
                mode: WorkspaceLayoutMode::Tiled,
                ..
            })
        ));

        // Pointer click on first window's titlebar starts drag-move, motion moves it, release ends grab
        let targets = runtime.collect_ssd_targets(&state);
        let target = &targets[0];
        let tb_cx = target.frame_origin.0 + target.geometry.titlebar_rect.x + 20;
        let tb_cy = target.frame_origin.1 + target.geometry.titlebar_rect.y + 8;

        let press = runtime.handle_pointer_button(
            &mut state,
            tb_cx,
            tb_cy,
            PointerButton::Left,
            ButtonState::Pressed,
            now,
        );
        assert!(matches!(press, PointerOutcome::MoveStarted { .. }));
        assert_eq!(runtime.current_cursor_shape(), CursorShape::Move);

        let moved = runtime.handle_pointer_motion(&mut state, tb_cx + 40, tb_cy + 30, now);
        assert!(matches!(moved, PointerOutcome::MoveUpdated { .. }));

        let released = runtime.handle_pointer_button(
            &mut state,
            tb_cx + 40,
            tb_cy + 30,
            PointerButton::Left,
            ButtonState::Released,
            now,
        );
        assert!(matches!(released, PointerOutcome::GrabEnded { .. }));
        assert_eq!(runtime.current_cursor_shape(), CursorShape::Default);

        // Clicking close button removes window from CompositorState
        let targets_after = runtime.collect_ssd_targets(&state);
        let close_target = &targets_after[0];
        let close_id = close_target.window_id;
        let close_x = close_target.frame_origin.0
            + close_target.geometry.close_button.x
            + (close_target.geometry.close_button.width as i32 / 2);
        let close_y = close_target.frame_origin.1
            + close_target.geometry.close_button.y
            + (close_target.geometry.close_button.height as i32 / 2);

        let close_out = runtime.handle_pointer_button(
            &mut state,
            close_x,
            close_y,
            PointerButton::Left,
            ButtonState::Pressed,
            now,
        );
        assert_eq!(
            close_out,
            PointerOutcome::CloseRequested {
                window_id: close_id
            }
        );
        assert_eq!(state.windows.len(), 1);
    }

    #[test]
    fn runtime_switcher_and_session_lock_orchestration() {
        let (_display, mut state) = test_state();
        let t0 = Instant::now();
        let mut runtime = LiveCompositorRuntime::new(
            ThemeManifest::plastik_2026(),
            Size::from((1280, 720)),
            1.0,
            t0,
        )
        .expect("runtime init");

        let idle_id = runtime
            .idle_notifier
            .register_notification(Duration::from_secs(30));

        // Alt+Tab opens switcher and renders overlay frame
        assert_eq!(
            runtime.handle_alt_tab(&state, false, t0),
            LiveKeyOutcome::SwitcherHandled { active: true }
        );
        let sw_frame = runtime
            .render_switcher_overlay()
            .expect("render switcher")
            .expect("switcher active");
        assert_eq!(sw_frame.width, 1280);
        assert_eq!(sw_frame.height, 720);

        let committed = runtime.handle_alt_release(&mut state, t0);
        assert!(matches!(
            committed,
            LiveKeyOutcome::SwitcherCommitted {
                selected_window_id: Some(_)
            }
        ));
        assert!(!runtime.switcher.is_active());

        // Idle timer fires after 30s, then resets on activity
        let idled = runtime.tick_idle(t0 + Duration::from_secs(31));
        assert_eq!(idled, vec![IdleEvent::Idled { id: idle_id }]);

        // Lock session: suppresses normal input & SSD rendering, renders lock screen
        runtime
            .lock_manager
            .begin_lock(Some(1))
            .expect("begin lock");
        runtime
            .lock_manager
            .commit_lock_surface()
            .expect("commit lock");
        assert_eq!(runtime.lock_manager.state(), LockState::Locked);

        let suppressed_key = runtime.handle_key_event(
            &mut state,
            KeyModifiers::default(),
            InputKey::Other(b'a' as u32),
            true,
            Some('a'),
            t0 + Duration::from_secs(32),
        );
        assert_eq!(suppressed_key, LiveKeyOutcome::SuppressedByLock);
        assert_eq!(runtime.lock_manager.password_len(), 1);
        assert_eq!(runtime.idle_notifier.is_idled(idle_id), Some(false));

        assert!(runtime.prepare_ssd_for_windows(&state).unwrap().is_empty());
        let lock_frame = runtime
            .render_lock_overlay("pedryvo")
            .expect("render lock")
            .expect("lock active");
        assert_eq!(lock_frame.width, 1280);
        assert_eq!(lock_frame.height, 720);

        let verifier = MockPasswordVerifier::new("secret");
        runtime.lock_manager.push_password_char('b');
        let _ = verifier;
    }

    #[test]
    fn runtime_xwayland_lazy_hook_triggers_on_demand() {
        use crate::compat::{XwaylandConfig, XwaylandManager, XwaylandState};
        use crate::tiling::TilingEngine;

        let (_display, _state) = test_state();
        let now = Instant::now();
        let manifest = ThemeManifest::plastik_2026();
        let mut runtime =
            LiveCompositorRuntime::new(manifest.clone(), Size::from((1280, 720)), 1.0, now)
                .expect("runtime init");
        assert_eq!(
            runtime.input_router.xwayland().state(),
            &XwaylandState::Stopped
        );

        let xw = XwaylandManager::new(XwaylandConfig {
            binary: PathBuf::from("/nonexistent/krystal-xwayland-test"),
            ..Default::default()
        });
        runtime.input_router = InputRouter::new(
            TilingEngine::new(Rect::new(0, 0, 1280, 720), &manifest.metrics),
            xw,
        );
        assert!(
            runtime
                .ensure_xwayland(XwaylandLaunchReason::ExplicitLaunchRequest)
                .is_err()
        );
    }

    #[test]
    fn runtime_virtual_desktop_switch_and_animation_ticks() {
        let (_display, mut state) = test_state();
        let now = Instant::now();
        let manifest = ThemeManifest::plastik_2026();
        let mut runtime = LiveCompositorRuntime::new(manifest, Size::from((1920, 1080)), 1.0, now)
            .expect("runtime init");

        runtime.set_desktop_animation(DesktopSwitchAnimation::CubeRotate);
        assert_eq!(
            runtime.virtual_desktops.switch_animation(),
            DesktopSwitchAnimation::CubeRotate
        );

        let (prev, curr) = runtime.switch_virtual_desktop(&mut state, 3);
        assert_eq!((prev, curr), (1, 3));
        assert_eq!(state.active_workspace, 3);
        assert!(runtime.virtual_desktops.active_transition().is_some());

        assert!(runtime.tick_desktop_transition(140.0));
        let tf = runtime
            .current_desktop_transition_transform()
            .expect("mid-transition transform");
        assert!((tf.progress - 0.5).abs() < 1e-3);
        assert!(tf.outgoing_tilt_deg < 0.0);

        assert!(runtime.tick_desktop_transition(140.0));
        assert!(runtime.virtual_desktops.active_transition().is_none());
        assert!(runtime.current_desktop_transition_transform().is_none());
    }

    #[test]
    fn runtime_spotlight_vitral_blur_scheduling_is_headless_safe() {
        let now = Instant::now();
        let manifest = ThemeManifest::plastik_2026();
        let mut runtime = LiveCompositorRuntime::new(manifest, Size::from((1920, 1080)), 1.0, now)
            .expect("runtime init");

        assert!(runtime.last_vitral_blur_schedule().is_none());
        assert!(runtime.schedule_spotlight_vitral_blur(false).is_none());

        let expected_region = runtime.spotlight_vitral_blur_region();
        let schedule = runtime
            .schedule_spotlight_vitral_blur(true)
            .expect("vitral blur schedule");
        assert_eq!(schedule.region, expected_region);
        assert_eq!(schedule.viewport_width, expected_region.width);
        assert_eq!(schedule.viewport_height, expected_region.height);
        assert!(schedule.pass_count >= 2);
        assert!(schedule.opacity > 0.0 && schedule.opacity <= 1.0);
        assert_eq!(runtime.last_vitral_blur_schedule(), Some(&schedule));

        assert!(runtime.schedule_spotlight_vitral_blur(false).is_none());
        assert!(runtime.last_vitral_blur_schedule().is_none());
    }
}
