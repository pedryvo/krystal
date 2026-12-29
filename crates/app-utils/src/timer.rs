//! Countdown Pomodoro / custom timer and stopwatch with laps (`TimerApp`).

use std::process::{Command, Stdio};

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget, TextEngine,
    TextStyle, ThemeError, ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent,
    WindowKeyState, WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;

use crate::ui_helpers::{
    KEYSYM_SPACE, KEYSYM_TAB, composite_pixmap, draw_centered_text, draw_rounded_box, draw_text,
    parse_rgba_bytes, rect_contains, render_themed_button, render_window_chrome,
};

/// Active operating mode of [`TimerApp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimerMode {
    Pomodoro,
    Custom,
    Stopwatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimerAction {
    ModePomodoro,
    ModeCustom,
    ModeStopwatch,
    StartPause,
    Reset,
    Lap,
    AddMinute,
    SubMinute,
}

#[derive(Debug, Clone)]
struct Hitbox {
    rect: RenderRect,
    action: TimerAction,
}

type NotificationHook = Box<dyn FnMut(&str) + Send>;

const POMODORO_MS: f64 = 25.0 * 60.0 * 1000.0;
const DEFAULT_CUSTOM_MS: f64 = 5.0 * 60.0 * 1000.0;

/// Countdown Pomodoro/custom timer and stopwatch with laps implementing [`WindowApp`].
pub struct TimerApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    mode: TimerMode,
    running: bool,
    countdown_total_ms: f64,
    countdown_remaining_ms: f64,
    stopwatch_elapsed_ms: f64,
    laps_ms: Vec<f64>,
    completed: bool,
    notifications_sent: usize,
    notification_hook: Option<NotificationHook>,
    hovered_idx: Option<usize>,
    pressed_idx: Option<usize>,
    hitboxes: Vec<Hitbox>,
}

impl Default for TimerApp {
    fn default() -> Self {
        Self::new(ThemeManifest::plastik_2026())
    }
}

impl TimerApp {
    /// Creates a new `TimerApp` in Pomodoro mode (`25:00`) styled by `manifest`.
    pub fn new(manifest: ThemeManifest) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            renderer,
            text_engine,
            logical_width: 420,
            logical_height: 400,
            scale_factor: 1.0,
            mode: TimerMode::Pomodoro,
            running: false,
            countdown_total_ms: POMODORO_MS,
            countdown_remaining_ms: POMODORO_MS,
            stopwatch_elapsed_ms: 0.0,
            laps_ms: Vec::new(),
            completed: false,
            notifications_sent: 0,
            notification_hook: None,
            hovered_idx: None,
            pressed_idx: None,
            hitboxes: Vec::new(),
        }
    }

    /// Registers a desktop notification hook invoked when a countdown reaches zero.
    pub fn set_notification_hook<F>(&mut self, hook: F)
    where
        F: FnMut(&str) + Send + 'static,
    {
        self.notification_hook = Some(Box::new(hook));
    }

    /// Returns the active [`TimerMode`].
    pub fn mode(&self) -> TimerMode {
        self.mode
    }

    /// Returns `true` if the timer or stopwatch is currently running.
    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Returns `true` if the countdown has reached zero.
    pub fn is_completed(&self) -> bool {
        self.completed
    }

    /// Returns the number of zero-countdown notifications triggered.
    pub fn notifications_sent(&self) -> usize {
        self.notifications_sent
    }

    /// Returns remaining countdown milliseconds.
    pub fn remaining_ms(&self) -> f64 {
        self.countdown_remaining_ms
    }

    /// Returns elapsed stopwatch milliseconds.
    pub fn stopwatch_ms(&self) -> f64 {
        self.stopwatch_elapsed_ms
    }

    /// Returns recorded stopwatch laps in milliseconds.
    pub fn laps_ms(&self) -> &[f64] {
        &self.laps_ms
    }

    /// Switches mode and resets state for that mode.
    pub fn set_mode(&mut self, mode: TimerMode) {
        self.mode = mode;
        self.running = false;
        self.completed = false;
        match mode {
            TimerMode::Pomodoro => {
                self.countdown_total_ms = POMODORO_MS;
                self.countdown_remaining_ms = POMODORO_MS;
            }
            TimerMode::Custom => {
                self.countdown_total_ms = DEFAULT_CUSTOM_MS;
                self.countdown_remaining_ms = DEFAULT_CUSTOM_MS;
            }
            TimerMode::Stopwatch => {
                self.stopwatch_elapsed_ms = 0.0;
                self.laps_ms.clear();
            }
        }
    }

    /// Sets a custom countdown duration in seconds and switches to [`TimerMode::Custom`].
    pub fn set_custom_seconds(&mut self, seconds: u64) {
        let ms = (seconds.max(1) as f64) * 1000.0;
        self.mode = TimerMode::Custom;
        self.running = false;
        self.completed = false;
        self.countdown_total_ms = ms;
        self.countdown_remaining_ms = ms;
    }

    /// Starts or pauses the active timer/stopwatch.
    pub fn toggle_start_pause(&mut self) {
        if self.mode != TimerMode::Stopwatch && self.countdown_remaining_ms <= 0.0 {
            self.countdown_remaining_ms = self.countdown_total_ms;
            self.completed = false;
        }
        self.running = !self.running;
    }

    /// Resets the active timer/stopwatch.
    pub fn reset(&mut self) {
        self.running = false;
        self.completed = false;
        match self.mode {
            TimerMode::Pomodoro | TimerMode::Custom => {
                self.countdown_remaining_ms = self.countdown_total_ms;
            }
            TimerMode::Stopwatch => {
                self.stopwatch_elapsed_ms = 0.0;
                self.laps_ms.clear();
            }
        }
    }

    /// Records a lap in [`TimerMode::Stopwatch`] mode.
    pub fn record_lap(&mut self) {
        if self.mode == TimerMode::Stopwatch {
            self.laps_ms.push(self.stopwatch_elapsed_ms);
        }
    }

    /// Formats the primary display string (`MM:SS` for countdown, `MM:SS.d` for stopwatch).
    pub fn formatted_time(&self) -> String {
        match self.mode {
            TimerMode::Pomodoro | TimerMode::Custom => {
                format_countdown(self.countdown_remaining_ms)
            }
            TimerMode::Stopwatch => format_stopwatch(self.stopwatch_elapsed_ms),
        }
    }

    fn trigger_zero_notification(&mut self) {
        self.notifications_sent += 1;
        let msg = match self.mode {
            TimerMode::Pomodoro => "Pomodoro session complete!",
            TimerMode::Custom => "Timer finished!",
            TimerMode::Stopwatch => "Timer finished!",
        };
        if let Some(hook) = self.notification_hook.as_mut() {
            hook(msg);
        } else {
            // Best-effort desktop notification via notify-send when no custom hook is set.
            let _ = Command::new("notify-send")
                .args(["KTimer", msg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
    }

    fn apply_action(&mut self, action: TimerAction) {
        match action {
            TimerAction::ModePomodoro => self.set_mode(TimerMode::Pomodoro),
            TimerAction::ModeCustom => self.set_mode(TimerMode::Custom),
            TimerAction::ModeStopwatch => self.set_mode(TimerMode::Stopwatch),
            TimerAction::StartPause => self.toggle_start_pause(),
            TimerAction::Reset => self.reset(),
            TimerAction::Lap => self.record_lap(),
            TimerAction::AddMinute => {
                if self.mode != TimerMode::Stopwatch {
                    self.countdown_total_ms += 60_000.0;
                    self.countdown_remaining_ms += 60_000.0;
                    self.completed = false;
                }
            }
            TimerAction::SubMinute => {
                if self.mode != TimerMode::Stopwatch {
                    self.countdown_total_ms = (self.countdown_total_ms - 60_000.0).max(60_000.0);
                    self.countdown_remaining_ms = (self.countdown_remaining_ms - 60_000.0)
                        .clamp(0.0, self.countdown_total_ms);
                }
            }
        }
    }
}

impl WindowApp for TimerApp {
    fn title(&self) -> &str {
        "KTimer"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn tick(&mut self, dt_ms: f32) -> bool {
        if !self.running || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let dt = f64::from(dt_ms);
        match self.mode {
            TimerMode::Pomodoro | TimerMode::Custom => {
                if self.countdown_remaining_ms <= 0.0 {
                    self.running = false;
                    return false;
                }
                self.countdown_remaining_ms = (self.countdown_remaining_ms - dt).max(0.0);
                if self.countdown_remaining_ms <= 0.0 {
                    self.running = false;
                    self.completed = true;
                    self.trigger_zero_notification();
                }
                true
            }
            TimerMode::Stopwatch => {
                self.stopwatch_elapsed_ms += dt;
                true
            }
        }
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let w = ctx.physical_width.max(1);
        let h = ctx.physical_height.max(1);
        let mut pixmap = Pixmap::new(w, h)
            .ok_or_else(|| ThemeError::Render("failed to allocate TimerApp pixmap".to_string()))?;

        let content = render_window_chrome(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            "KTimer",
        )?;

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let gap = (metrics.padding * 0.75).round().max(2.0) as i32;
        let radius = metrics.corner_radius;
        let border_w = metrics.border_width.max(1.0);

        let surface_col = parse_hex_color(&self.manifest.colors.surface)?;
        let border_col = parse_hex_color(&self.manifest.colors.border)?;
        let text_rgba = parse_rgba_bytes(&self.manifest.colors.text)?;
        let muted_rgba = parse_rgba_bytes(&self.manifest.colors.text_muted)?;
        let success_rgba = parse_rgba_bytes(&self.manifest.colors.status_success)?;

        self.hitboxes.clear();

        // Mode tabs row.
        let tab_h = ctx.scale_px_rounded(28.0).max(20);
        let tab_w = ((content.width as i32 - gap * 2) / 3).max(40) as u32;
        for (i, (label, mode, action)) in [
            ("Pomodoro", TimerMode::Pomodoro, TimerAction::ModePomodoro),
            ("Custom", TimerMode::Custom, TimerAction::ModeCustom),
            (
                "Stopwatch",
                TimerMode::Stopwatch,
                TimerAction::ModeStopwatch,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let rect = RenderRect {
                x: content.x + i as i32 * (tab_w as i32 + gap),
                y: content.y,
                width: tab_w,
                height: tab_h,
            };
            let idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox { rect, action });
            render_themed_button(
                &mut pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                label,
                self.pressed_idx == Some(idx),
                self.hovered_idx == Some(idx),
                self.mode == mode,
            )?;
        }

        // Main timer readout card.
        let card_y = content.y + tab_h as i32 + gap;
        let card_h = ctx.scale_px_rounded(120.0).max(70);
        let card_rect = RenderRect {
            x: content.x,
            y: card_y,
            width: content.width,
            height: card_h,
        };
        let card_surf =
            self.renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Card, card_rect)?;
        composite_pixmap(&mut pixmap, &card_surf, card_rect.x, card_rect.y);

        let inset = (metrics.padding * 0.6).round() as i32;
        let inner_rect = RenderRect {
            x: card_rect.x + inset,
            y: card_rect.y + inset,
            width: (card_rect.width as i32 - inset * 2).max(1) as u32,
            height: (card_rect.height as i32 - inset * 2).max(1) as u32,
        };
        draw_rounded_box(
            &mut pixmap,
            inner_rect,
            radius * 0.75,
            surface_col,
            Some((border_col, border_w)),
        );

        let display_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(
                (self.manifest.text.type_scale.display_pt * 1.4)
                    / self.manifest.text.base_size_pt.max(1.0),
            );
        let time_rgba = if self.completed {
            success_rgba
        } else {
            text_rgba
        };
        let time_str = self.formatted_time();
        draw_centered_text(
            &mut pixmap,
            &mut self.text_engine,
            &time_str,
            &display_style,
            ctx.scale_factor,
            time_rgba,
            inner_rect,
        );

        // Progress bar (countdown modes) or Lap controls (stopwatch mode).
        let prog_y = card_rect.y + card_rect.height as i32 + gap;
        let prog_h = ctx.scale_px_rounded(16.0).max(10);
        if self.mode != TimerMode::Stopwatch {
            let progress = if self.countdown_total_ms > 0.0 {
                (1.0 - (self.countdown_remaining_ms / self.countdown_total_ms)).clamp(0.0, 1.0)
                    as f32
            } else {
                1.0
            };
            let prog_rect = RenderRect {
                x: content.x,
                y: prog_y,
                width: content.width,
                height: prog_h,
            };
            let prog_px = self.renderer.render_widget_to_pixmap(
                ctx,
                SemanticWidget::ProgressBar { progress },
                prog_rect,
            )?;
            composite_pixmap(&mut pixmap, &prog_px, prog_rect.x, prog_rect.y);
        }

        // Controls row.
        let ctrl_y = prog_y + prog_h as i32 + gap;
        let ctrl_h = ctx.scale_px_rounded(32.0).max(22);
        let start_label = if self.running { "Pause" } else { "Start" };

        let buttons: Vec<(&str, TimerAction, bool)> = if self.mode == TimerMode::Stopwatch {
            vec![
                (start_label, TimerAction::StartPause, true),
                ("Lap", TimerAction::Lap, false),
                ("Reset", TimerAction::Reset, false),
            ]
        } else {
            vec![
                (start_label, TimerAction::StartPause, true),
                ("Reset", TimerAction::Reset, false),
                ("+1m", TimerAction::AddMinute, false),
                ("-1m", TimerAction::SubMinute, false),
            ]
        };
        let n_btns = buttons.len() as i32;
        let btn_w = ((content.width as i32 - gap * (n_btns - 1)) / n_btns).max(32) as u32;
        for (i, (label, action, is_accent)) in buttons.into_iter().enumerate() {
            let rect = RenderRect {
                x: content.x + i as i32 * (btn_w as i32 + gap),
                y: ctrl_y,
                width: btn_w,
                height: ctrl_h,
            };
            let idx = self.hitboxes.len();
            self.hitboxes.push(Hitbox { rect, action });
            render_themed_button(
                &mut pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                label,
                self.pressed_idx == Some(idx),
                self.hovered_idx == Some(idx),
                is_accent,
            )?;
        }

        // Bottom status / laps panel.
        let list_y = ctrl_y + ctrl_h as i32 + gap;
        let list_h = (content.y + content.height as i32 - list_y).max(20) as u32;
        let list_rect = RenderRect {
            x: content.x,
            y: list_y,
            width: content.width,
            height: list_h,
        };
        let list_surf =
            self.renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Panel, list_rect)?;
        composite_pixmap(&mut pixmap, &list_surf, list_rect.x, list_rect.y);

        let mono_style = TextStyle::from_manifest(&self.manifest).with_monospace(true);
        let pad = (metrics.padding * 0.6).round() as i32;
        if self.mode == TimerMode::Stopwatch {
            if self.laps_ms.is_empty() {
                draw_text(
                    &mut pixmap,
                    &mut self.text_engine,
                    "No laps recorded",
                    &mono_style,
                    ctx.scale_factor,
                    muted_rgba,
                    list_rect.x + pad,
                    list_rect.y + pad,
                );
            } else {
                let step = ctx.scale_px_rounded(18.0).max(12) as i32;
                let mut ly = list_rect.y + pad;
                let start = self.laps_ms.len().saturating_sub(5);
                for (offset, &lap) in self.laps_ms[start..].iter().enumerate() {
                    let line = format!("Lap {}: {}", start + offset + 1, format_stopwatch(lap));
                    draw_text(
                        &mut pixmap,
                        &mut self.text_engine,
                        &line,
                        &mono_style,
                        ctx.scale_factor,
                        text_rgba,
                        list_rect.x + pad,
                        ly,
                    );
                    ly += step;
                }
            }
        } else {
            let status = if self.completed {
                "Session complete! Notification triggered."
            } else if self.running {
                "Running..."
            } else {
                "Ready (Space: Start/Pause, R: Reset)"
            };
            draw_text(
                &mut pixmap,
                &mut self.text_engine,
                status,
                &mono_style,
                ctx.scale_factor,
                if self.completed {
                    success_rgba
                } else {
                    muted_rgba
                },
                list_rect.x + pad,
                list_rect.y + pad,
            );
        }

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let px = (event.x * f64::from(self.scale_factor)).round() as i32;
        let py = (event.y * f64::from(self.scale_factor)).round() as i32;
        let hit = self
            .hitboxes
            .iter()
            .position(|b| rect_contains(b.rect, px, py));

        match event.kind {
            WindowPointerKind::Motion => {
                if self.hovered_idx != hit {
                    self.hovered_idx = hit;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered_idx.is_some() || self.pressed_idx.is_some();
                self.hovered_idx = None;
                self.pressed_idx = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                self.pressed_idx = hit;
                hit.is_some()
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let was_pressed = self.pressed_idx.take();
                if let (Some(p_idx), Some(h_idx)) = (was_pressed, hit)
                    && p_idx == h_idx
                {
                    let action = self.hitboxes[h_idx].action;
                    self.apply_action(action);
                }
                was_pressed.is_some()
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        if event.keysym == KEYSYM_SPACE {
            self.toggle_start_pause();
            return true;
        }
        if event.keysym == KEYSYM_TAB {
            let next = match self.mode {
                TimerMode::Pomodoro => TimerMode::Custom,
                TimerMode::Custom => TimerMode::Stopwatch,
                TimerMode::Stopwatch => TimerMode::Pomodoro,
            };
            self.set_mode(next);
            return true;
        }
        if let Some(txt) = &event.utf8 {
            if txt.eq_ignore_ascii_case("r") {
                self.reset();
                return true;
            }
            if txt.eq_ignore_ascii_case("l") && self.mode == TimerMode::Stopwatch {
                self.record_lap();
                return true;
            }
        }
        false
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
    }
}

fn format_countdown(ms: f64) -> String {
    let total_secs = (ms.max(0.0) / 1000.0).ceil() as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn format_stopwatch(ms: f64) -> String {
    let total_tenths = (ms.max(0.0) / 100.0).floor() as u64;
    let tenths = total_tenths % 10;
    let total_secs = total_tenths / 10;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}.{tenths}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use theme_engine::WindowHost;

    #[test]
    fn countdown_tick_triggers_notification_on_zero() {
        let mut timer = TimerApp::default();
        timer.set_custom_seconds(2);
        let hook_count = Arc::new(AtomicUsize::new(0));
        let hook_clone = Arc::clone(&hook_count);
        timer.set_notification_hook(move |_msg| {
            hook_clone.fetch_add(1, Ordering::SeqCst);
        });

        timer.toggle_start_pause();
        assert!(timer.tick(1000.0));
        assert!(!timer.is_completed());
        assert_eq!(timer.notifications_sent(), 0);

        assert!(timer.tick(1000.0));
        assert!(timer.is_completed());
        assert!(!timer.is_running());
        assert_eq!(timer.notifications_sent(), 1);
        assert_eq!(hook_count.load(Ordering::SeqCst), 1);
        assert_eq!(timer.formatted_time(), "00:00");
    }

    #[test]
    fn stopwatch_tick_and_laps() {
        let mut timer = TimerApp::default();
        timer.set_mode(TimerMode::Stopwatch);
        timer.toggle_start_pause();
        assert!(timer.tick(1250.0));
        timer.record_lap();
        assert!(timer.tick(750.0));
        timer.record_lap();

        assert_eq!(timer.laps_ms().len(), 2);
        assert!((timer.laps_ms()[0] - 1250.0).abs() < 1e-3);
        assert!((timer.stopwatch_ms() - 2000.0).abs() < 1e-3);
        assert_eq!(timer.formatted_time(), "00:02.0");
    }

    #[test]
    fn window_host_render_once_headless_1x_and_15x() {
        let mut app = TimerApp::default();
        app.set_mode(TimerMode::Stopwatch);
        app.toggle_start_pause();
        app.tick(3400.0);
        app.record_lap();

        let px_1x = WindowHost::render_once_headless(&mut app, 420, 400, 1.0).expect("render 1.0x");
        assert_eq!((px_1x.width(), px_1x.height()), (420, 400));

        let px_15x =
            WindowHost::render_once_headless(&mut app, 420, 400, 1.5).expect("render 1.5x");
        assert_eq!((px_15x.width(), px_15x.height()), (630, 600));
    }
}
