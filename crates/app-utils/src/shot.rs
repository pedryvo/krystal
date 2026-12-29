//! Classic KSnapshot GUI (`ShotGuiApp`) for Wayland (`grim` / `slurp` / `wl-copy`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use theme_engine::{
    RenderContext, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::common::{
    LogicalRect, ThemeColors, color_to_rgba, draw_button, draw_surface_rect, draw_text_at,
    draw_titlebar, fill_logical_rect, sanitize_scale, stroke_logical_rect,
};

/// Screen capture region mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureMode {
    Area,
    Window,
    Fullscreen,
}

impl CaptureMode {
    pub const ALL: [Self; 3] = [Self::Area, Self::Window, Self::Fullscreen];

    pub fn label(self) -> &'static str {
        match self {
            Self::Area => "Area",
            Self::Window => "Window",
            Self::Fullscreen => "Fullscreen",
        }
    }
}

/// Abstract screen capture & clipboard backend (`grim` / `slurp` / `wl-copy` in production).
pub trait CaptureBackend: Send + Sync {
    /// Captures a screenshot in PNG format after `delay_secs`.
    fn capture(&self, mode: CaptureMode, delay_secs: u32) -> anyhow::Result<Vec<u8>>;

    /// Copies PNG image bytes to the Wayland clipboard.
    fn copy_to_clipboard(&self, png_bytes: &[u8]) -> anyhow::Result<()>;

    /// Saves PNG image bytes to `path`.
    fn save_to_file(&self, png_bytes: &[u8], path: &Path) -> anyhow::Result<()>;
}

/// Production Wayland capture backend backed by `grim`, `slurp`, and `wl-copy`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WaylandCaptureBackend;

impl CaptureBackend for WaylandCaptureBackend {
    fn capture(&self, mode: CaptureMode, delay_secs: u32) -> anyhow::Result<Vec<u8>> {
        if delay_secs > 0 {
            std::thread::sleep(Duration::from_secs(u64::from(delay_secs)));
        }

        let geometry = match mode {
            CaptureMode::Area | CaptureMode::Window => {
                let output = Command::new("slurp")
                    .output()
                    .context("failed to execute `slurp`")?;
                if !output.status.success() {
                    bail!("`slurp` exited with {}", output.status);
                }
                let region = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if region.is_empty() {
                    bail!("`slurp` returned an empty region");
                }
                Some(region)
            }
            CaptureMode::Fullscreen => None,
        };

        let mut cmd = Command::new("grim");
        if let Some(ref geom) = geometry {
            cmd.arg("-g").arg(geom);
        }
        cmd.arg("-");

        let output = cmd.output().context("failed to execute `grim`")?;
        if !output.status.success() {
            bail!(
                "`grim` exited with {}: {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            );
        }
        Ok(output.stdout)
    }

    fn copy_to_clipboard(&self, png_bytes: &[u8]) -> anyhow::Result<()> {
        let mut child = Command::new("wl-copy")
            .args(["-t", "image/png"])
            .stdin(Stdio::piped())
            .spawn()
            .context("failed to spawn `wl-copy`")?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(png_bytes)
                .context("failed to write PNG bytes to `wl-copy`")?;
        }

        let status = child.wait().context("failed to wait on `wl-copy`")?;
        if !status.success() {
            bail!("`wl-copy` exited with {status}");
        }
        Ok(())
    }

    fn save_to_file(&self, png_bytes: &[u8], path: &Path) -> anyhow::Result<()> {
        std::fs::write(path, png_bytes)
            .with_context(|| format!("failed to save screenshot to {}", path.display()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShotTarget {
    Mode(CaptureMode),
    DelayMinus,
    DelayPlus,
    NewSnapshot,
    Save,
    Copy,
}

#[derive(Debug, Clone)]
struct ShotLayout {
    preview: LogicalRect,
    controls_panel: LogicalRect,
    mode_buttons: [(CaptureMode, LogicalRect); 3],
    delay_minus: LogicalRect,
    delay_plus: LogicalRect,
    delay_label: LogicalRect,
    btn_capture: LogicalRect,
    btn_save: LogicalRect,
    btn_copy: LogicalRect,
    status_bar: LogicalRect,
}

/// Classic KSnapshot GUI application implementing [`WindowApp`].
pub struct ShotGuiApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    backend: Box<dyn CaptureBackend>,
    mode: CaptureMode,
    delay_secs: u32,
    preview_pixmap: Option<Pixmap>,
    last_png: Option<Vec<u8>>,
    save_path: PathBuf,
    status_message: String,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered: Option<ShotTarget>,
    pressed: Option<ShotTarget>,
}

impl ShotGuiApp {
    /// Creates a new [`ShotGuiApp`] using the Wayland `grim`/`slurp`/`wl-copy` backend.
    pub fn new(manifest: ThemeManifest) -> Self {
        Self::with_backend(manifest, Box::new(WaylandCaptureBackend))
    }

    /// Creates a new [`ShotGuiApp`] with a custom [`CaptureBackend`] (useful for tests).
    pub fn with_backend(manifest: ThemeManifest, backend: Box<dyn CaptureBackend>) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            renderer,
            text_engine,
            backend,
            mode: CaptureMode::Fullscreen,
            delay_secs: 0,
            preview_pixmap: None,
            last_png: None,
            save_path: PathBuf::from("ksnapshot.png"),
            status_message: "Ready — choose mode and click New Snapshot".to_string(),
            logical_width: 620,
            logical_height: 400,
            scale_factor: 1.0,
            hovered: None,
            pressed: None,
        }
    }

    /// Returns the active capture mode.
    pub fn mode(&self) -> CaptureMode {
        self.mode
    }

    /// Sets the capture mode.
    pub fn set_mode(&mut self, mode: CaptureMode) {
        self.mode = mode;
        self.status_message = format!("Mode: {}", mode.label());
    }

    /// Returns the capture delay in seconds.
    pub fn delay_secs(&self) -> u32 {
        self.delay_secs
    }

    /// Adjusts the capture delay in seconds, clamped to `0..=30`.
    pub fn adjust_delay(&mut self, delta: i32) {
        let next = (self.delay_secs as i32 + delta).clamp(0, 30) as u32;
        self.delay_secs = next;
        self.status_message = format!("Delay: {next}s");
    }

    /// Sets the destination path used by `save_current`.
    pub fn set_save_path(&mut self, path: impl Into<PathBuf>) {
        self.save_path = path.into();
    }

    /// Captures a new screenshot via the configured backend and updates the thumbnail preview.
    pub fn capture_now(&mut self) -> anyhow::Result<()> {
        let png = self.backend.capture(self.mode, self.delay_secs)?;
        let pixmap = Pixmap::decode_png(&png).context("captured bytes are not a valid PNG")?;
        let dims = (pixmap.width(), pixmap.height());
        self.preview_pixmap = Some(pixmap);
        self.last_png = Some(png);
        self.status_message = format!("Captured {}x{} ({})", dims.0, dims.1, self.mode.label());
        Ok(())
    }

    /// Saves the last captured PNG to `self.save_path`.
    pub fn save_current(&mut self) -> anyhow::Result<()> {
        let Some(ref png) = self.last_png else {
            bail!("no screenshot captured yet");
        };
        self.backend.save_to_file(png, &self.save_path)?;
        self.status_message = format!("Saved to {}", self.save_path.display());
        Ok(())
    }

    /// Copies the last captured PNG to the clipboard.
    pub fn copy_current(&mut self) -> anyhow::Result<()> {
        let Some(ref png) = self.last_png else {
            bail!("no screenshot captured yet");
        };
        self.backend.copy_to_clipboard(png)?;
        self.status_message = "Copied screenshot to clipboard".to_string();
        Ok(())
    }

    /// Returns `true` if a preview pixmap is currently loaded.
    pub fn has_preview(&self) -> bool {
        self.preview_pixmap.is_some()
    }

    fn compute_layout(&self) -> ShotLayout {
        let w = self.logical_width.max(320) as f32;
        let h = self.logical_height.max(240) as f32;
        let pad = self.manifest.metrics.padding.max(6.0);
        let title_h = self.manifest.metrics.titlebar_height.max(26.0);
        let status_h = 26.0;
        let content_y = title_h + pad;
        let content_h = (h - content_y - status_h - pad * 2.0).max(120.0);

        let controls_w = 210.0_f32.min(w * 0.42);
        let preview_w = (w - controls_w - pad * 3.0).max(120.0);

        let preview = LogicalRect::new(pad, content_y, preview_w, content_h);
        let controls_x = pad * 2.0 + preview_w;
        let controls_panel = LogicalRect::new(controls_x, content_y, controls_w, content_h);

        let inner_x = controls_x + pad;
        let inner_w = (controls_w - pad * 2.0).max(80.0);
        let btn_h = 28.0;
        let mut y = content_y + pad + 20.0;

        let mode_buttons = [
            (
                CaptureMode::Area,
                LogicalRect::new(inner_x, y, inner_w, btn_h),
            ),
            (
                CaptureMode::Window,
                LogicalRect::new(inner_x, y + btn_h + 6.0, inner_w, btn_h),
            ),
            (
                CaptureMode::Fullscreen,
                LogicalRect::new(inner_x, y + (btn_h + 6.0) * 2.0, inner_w, btn_h),
            ),
        ];
        y += (btn_h + 6.0) * 3.0 + 12.0;

        let step_w = 30.0;
        let delay_minus = LogicalRect::new(inner_x, y, step_w, btn_h);
        let delay_plus = LogicalRect::new(inner_x + inner_w - step_w, y, step_w, btn_h);
        let delay_label = LogicalRect::new(
            inner_x + step_w + 4.0,
            y,
            (inner_w - step_w * 2.0 - 8.0).max(20.0),
            btn_h,
        );
        y += btn_h + 16.0;

        let btn_capture = LogicalRect::new(inner_x, y, inner_w, 32.0);
        y += 38.0;
        let half_w = ((inner_w - 6.0) * 0.5).max(30.0);
        let btn_save = LogicalRect::new(inner_x, y, half_w, btn_h);
        let btn_copy = LogicalRect::new(inner_x + half_w + 6.0, y, half_w, btn_h);

        let status_bar = LogicalRect::new(0.0, h - status_h, w, status_h);

        ShotLayout {
            preview,
            controls_panel,
            mode_buttons,
            delay_minus,
            delay_plus,
            delay_label,
            btn_capture,
            btn_save,
            btn_copy,
            status_bar,
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<ShotTarget> {
        let layout = self.compute_layout();
        for (mode, rect) in layout.mode_buttons {
            if rect.contains(x, y) {
                return Some(ShotTarget::Mode(mode));
            }
        }
        if layout.delay_minus.contains(x, y) {
            return Some(ShotTarget::DelayMinus);
        }
        if layout.delay_plus.contains(x, y) {
            return Some(ShotTarget::DelayPlus);
        }
        if layout.btn_capture.contains(x, y) {
            return Some(ShotTarget::NewSnapshot);
        }
        if layout.btn_save.contains(x, y) {
            return Some(ShotTarget::Save);
        }
        if layout.btn_copy.contains(x, y) {
            return Some(ShotTarget::Copy);
        }
        None
    }

    fn activate_target(&mut self, target: ShotTarget) {
        match target {
            ShotTarget::Mode(mode) => self.set_mode(mode),
            ShotTarget::DelayMinus => self.adjust_delay(-1),
            ShotTarget::DelayPlus => self.adjust_delay(1),
            ShotTarget::NewSnapshot => {
                if let Err(err) = self.capture_now() {
                    self.status_message = format!("Capture error: {err}");
                }
            }
            ShotTarget::Save => {
                if let Err(err) = self.save_current() {
                    self.status_message = format!("Save error: {err}");
                }
            }
            ShotTarget::Copy => {
                if let Err(err) = self.copy_current() {
                    self.status_message = format!("Copy error: {err}");
                }
            }
        }
    }
}

impl WindowApp for ShotGuiApp {
    fn title(&self) -> &str {
        "KSnapshot — Screen Capture"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let scale = sanitize_scale(ctx.scale_factor);
        self.scale_factor = scale;
        self.logical_width = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        self.logical_height = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;

        let mut pixmap = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| {
                ThemeError::Render("failed to allocate ShotGuiApp pixmap".to_string())
            })?;

        let colors = ThemeColors::from_manifest(&self.manifest)?;
        pixmap.fill(colors.surface);

        let title = self.title().to_string();
        draw_titlebar(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            &title,
            self.logical_width,
        )?;

        let layout = self.compute_layout();

        // Preview card
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.preview,
        )?;

        let preview_phys = layout.preview.to_physical(ctx);
        if let Some(ref thumb) = self.preview_pixmap {
            let pad_px = ctx.scale_px(8.0);
            let avail_w = (preview_phys.width as f32 - pad_px * 2.0).max(1.0);
            let avail_h = (preview_phys.height as f32 - pad_px * 2.0).max(1.0);
            let s =
                (avail_w / thumb.width().max(1) as f32).min(avail_h / thumb.height().max(1) as f32);
            let draw_w = thumb.width() as f32 * s;
            let draw_h = thumb.height() as f32 * s;
            let dx = preview_phys.x as f32 + (preview_phys.width as f32 - draw_w) * 0.5;
            let dy = preview_phys.y as f32 + (preview_phys.height as f32 - draw_h) * 0.5;
            let transform = Transform::from_translate(dx, dy).pre_scale(s, s);
            pixmap.draw_pixmap(
                0,
                0,
                thumb.as_ref(),
                &PixmapPaint::default(),
                transform,
                None,
            );
        } else {
            let style = TextStyle::from_manifest(&self.manifest);
            crate::common::draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                "No capture yet — click New Snapshot",
                &style,
                ctx.scale_factor,
                color_to_rgba(colors.text_muted),
                preview_phys,
            );
        }

        // Controls panel
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Panel,
            layout.controls_panel,
        )?;

        let heading_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.9);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            "Capture Mode",
            &heading_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_on_panel),
            ctx.scale_px(layout.controls_panel.x + self.manifest.metrics.padding)
                .round() as i32,
            ctx.scale_px(layout.controls_panel.y + self.manifest.metrics.padding)
                .round() as i32,
        );

        for (mode, rect) in layout.mode_buttons {
            let target = ShotTarget::Mode(mode);
            draw_button(
                &mut pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                mode.label(),
                self.mode == mode,
                self.hovered == Some(target),
                self.pressed == Some(target),
            )?;
        }

        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.delay_minus,
            "-",
            false,
            self.hovered == Some(ShotTarget::DelayMinus),
            self.pressed == Some(ShotTarget::DelayMinus),
        )?;
        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.delay_plus,
            "+",
            false,
            self.hovered == Some(ShotTarget::DelayPlus),
            self.pressed == Some(ShotTarget::DelayPlus),
        )?;

        let delay_text = format!("Delay: {}s", self.delay_secs);
        crate::common::draw_centered_text(
            &mut pixmap,
            &mut self.text_engine,
            &delay_text,
            &heading_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_on_panel),
            layout.delay_label.to_physical(ctx),
        );

        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_capture,
            "New Snapshot",
            true,
            self.hovered == Some(ShotTarget::NewSnapshot),
            self.pressed == Some(ShotTarget::NewSnapshot),
        )?;

        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_save,
            "Save",
            false,
            self.hovered == Some(ShotTarget::Save),
            self.pressed == Some(ShotTarget::Save),
        )?;

        draw_button(
            &mut pixmap,
            &self.renderer,
            &mut self.text_engine,
            &self.manifest,
            ctx,
            layout.btn_copy,
            "Copy",
            false,
            self.hovered == Some(ShotTarget::Copy),
            self.pressed == Some(ShotTarget::Copy),
        )?;

        // Status bar
        fill_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.panel);
        stroke_logical_rect(&mut pixmap, ctx, layout.status_bar, colors.border, 1.0);
        let status_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.85);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &self.status_message,
            &status_style,
            ctx.scale_factor,
            color_to_rgba(colors.text_on_panel),
            ctx.scale_px(self.manifest.metrics.padding).round() as i32,
            ctx.scale_px(layout.status_bar.y + 6.0).round() as i32,
        );

        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let x = event.x as f32;
        let y = event.y as f32;
        match event.kind {
            WindowPointerKind::Motion | WindowPointerKind::Enter => {
                let next = self.hit_test(x, y);
                if next != self.hovered {
                    self.hovered = next;
                    return true;
                }
                false
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered.is_some() || self.pressed.is_some();
                self.hovered = None;
                self.pressed = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                self.pressed = self.hit_test(x, y);
                self.pressed.is_some()
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let released_on = self.hit_test(x, y);
                let was_pressed = self.pressed.take();
                if let (Some(target), Some(rel)) = (was_pressed, released_on)
                    && target == rel
                {
                    self.activate_target(target);
                    return true;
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
        if let Some(ref text) = event.utf8 {
            match text.as_str() {
                "1" => {
                    self.set_mode(CaptureMode::Area);
                    return true;
                }
                "2" => {
                    self.set_mode(CaptureMode::Window);
                    return true;
                }
                "3" => {
                    self.set_mode(CaptureMode::Fullscreen);
                    return true;
                }
                "+" | "=" => {
                    self.adjust_delay(1);
                    return true;
                }
                "-" => {
                    self.adjust_delay(-1);
                    return true;
                }
                " " | "\r" | "\n" => {
                    self.activate_target(ShotTarget::NewSnapshot);
                    return true;
                }
                "s" | "S" if event.modifiers.ctrl => {
                    self.activate_target(ShotTarget::Save);
                    return true;
                }
                "c" | "C" if event.modifiers.ctrl => {
                    self.activate_target(ShotTarget::Copy);
                    return true;
                }
                _ => {}
            }
        }
        false
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = sanitize_scale(scale_factor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use theme_engine::WindowHost;

    #[derive(Default)]
    struct MockCaptureState {
        captures: Vec<(CaptureMode, u32)>,
        saved_paths: Vec<PathBuf>,
        copied_count: usize,
    }

    struct MockCaptureBackend {
        state: Arc<Mutex<MockCaptureState>>,
    }

    impl CaptureBackend for MockCaptureBackend {
        fn capture(&self, mode: CaptureMode, delay_secs: u32) -> anyhow::Result<Vec<u8>> {
            self.state.lock().unwrap().captures.push((mode, delay_secs));
            let mut pix = Pixmap::new(16, 12).unwrap();
            pix.fill(tiny_skia::Color::from_rgba8(60, 120, 200, 255));
            Ok(pix.encode_png()?)
        }

        fn copy_to_clipboard(&self, _png_bytes: &[u8]) -> anyhow::Result<()> {
            self.state.lock().unwrap().copied_count += 1;
            Ok(())
        }

        fn save_to_file(&self, _png_bytes: &[u8], path: &Path) -> anyhow::Result<()> {
            self.state
                .lock()
                .unwrap()
                .saved_paths
                .push(path.to_path_buf());
            Ok(())
        }
    }

    #[test]
    fn shot_capture_save_copy_flow() {
        let state = Arc::new(Mutex::new(MockCaptureState::default()));
        let backend = MockCaptureBackend {
            state: Arc::clone(&state),
        };
        let mut app = ShotGuiApp::with_backend(ThemeManifest::plastik_2026(), Box::new(backend));
        app.set_mode(CaptureMode::Area);
        app.adjust_delay(3);
        assert_eq!(app.delay_secs(), 3);

        app.capture_now().expect("capture succeeds");
        assert!(app.has_preview());
        app.set_save_path("/tmp/test-shot.png");
        app.save_current().expect("save succeeds");
        app.copy_current().expect("copy succeeds");

        let guard = state.lock().unwrap();
        assert_eq!(guard.captures, vec![(CaptureMode::Area, 3)]);
        assert_eq!(guard.saved_paths, vec![PathBuf::from("/tmp/test-shot.png")]);
        assert_eq!(guard.copied_count, 1);
    }

    #[test]
    fn shot_headless_render_1x_and_1_5x() {
        let state = Arc::new(Mutex::new(MockCaptureState::default()));
        let backend = MockCaptureBackend {
            state: Arc::clone(&state),
        };
        let mut app = ShotGuiApp::with_backend(ThemeManifest::plastik_2026(), Box::new(backend));

        let pix_1x = WindowHost::render_once_headless(&mut app, 620, 400, 1.0).unwrap();
        assert_eq!((pix_1x.width(), pix_1x.height()), (620, 400));

        app.capture_now().unwrap();
        let pix_15x = WindowHost::render_once_headless(&mut app, 620, 400, 1.5).unwrap();
        assert_eq!((pix_15x.width(), pix_15x.height()), (930, 600));
    }
}
