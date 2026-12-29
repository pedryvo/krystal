//! Ultra-fast PNG/SVG image viewer (`ImageViewApp`) with zoom, 90° rotation, and directory navigation.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use resvg::usvg;
use theme_engine::{
    RenderContext, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

use crate::common::{
    LogicalRect, ThemeColors, color_to_rgba, draw_button, draw_centered_text, draw_surface_rect,
    draw_text_at, draw_titlebar, fill_logical_rect, sanitize_scale, stroke_logical_rect,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewTarget {
    Prev,
    Next,
    ZoomOut,
    ZoomReset,
    ZoomIn,
    Rotate,
}

#[derive(Debug, Clone)]
struct ViewLayout {
    toolbar: LogicalRect,
    btn_prev: LogicalRect,
    btn_next: LogicalRect,
    btn_zoom_out: LogicalRect,
    btn_zoom_reset: LogicalRect,
    btn_zoom_in: LogicalRect,
    btn_rotate: LogicalRect,
    canvas: LogicalRect,
    status_bar: LogicalRect,
}

/// Ultra-fast PNG/SVG image viewer implementing [`WindowApp`].
pub struct ImageViewApp {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    base_pixmap: Option<Pixmap>,
    rotated_pixmap: Option<Pixmap>,
    current_name: String,
    directory_files: Vec<PathBuf>,
    current_index: Option<usize>,
    zoom: f32,
    rotation_steps: u8, // 0, 1 (90°), 2 (180°), 3 (270°)
    status_message: String,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered: Option<ViewTarget>,
    pressed: Option<ViewTarget>,
}

impl ImageViewApp {
    /// Creates a new empty [`ImageViewApp`].
    pub fn new(manifest: ThemeManifest) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            renderer,
            text_engine,
            base_pixmap: None,
            rotated_pixmap: None,
            current_name: "No image".to_string(),
            directory_files: Vec::new(),
            current_index: None,
            zoom: 1.0,
            rotation_steps: 0,
            status_message: "Open a PNG or SVG image".to_string(),
            logical_width: 760,
            logical_height: 540,
            scale_factor: 1.0,
            hovered: None,
            pressed: None,
        }
    }

    /// Opens an image file from disk and indexes sibling PNG/SVG files in the same directory.
    pub fn open_path(&mut self, path: impl AsRef<Path>) -> anyhow::Result<()> {
        let path = path.as_ref();
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        if let Some(parent) = canonical.parent() {
            let mut siblings = collect_supported_images(parent);
            siblings.sort();
            self.current_index = siblings.iter().position(|p| p == &canonical);
            self.directory_files = siblings;
        }
        self.load_file_internal(&canonical)
    }

    /// Loads an image directly from memory (`is_svg` selects SVG vs PNG decoding).
    pub fn load_bytes(&mut self, name: &str, bytes: &[u8], is_svg: bool) -> anyhow::Result<()> {
        let pixmap = if is_svg {
            decode_svg_pixmap(bytes)?
        } else {
            Pixmap::decode_png(bytes).context("failed to decode PNG image")?
        };
        self.current_name = name.to_string();
        self.rotation_steps = 0;
        self.zoom = 1.0;
        self.rotated_pixmap = Some(pixmap.clone());
        self.base_pixmap = Some(pixmap);
        self.update_status();
        Ok(())
    }

    /// Zooms in by 25% (clamped to `16.0x`).
    pub fn zoom_in(&mut self) {
        self.zoom = (self.zoom * 1.25).min(16.0);
        self.update_status();
    }

    /// Zooms out by 20% (clamped to `0.1x`).
    pub fn zoom_out(&mut self) {
        self.zoom = (self.zoom / 1.25).max(0.1);
        self.update_status();
    }

    /// Resets zoom to `1:1` (`1.0x`).
    pub fn zoom_reset(&mut self) {
        self.zoom = 1.0;
        self.update_status();
    }

    /// Rotates the loaded image 90 degrees clockwise.
    pub fn rotate_cw(&mut self) {
        self.rotation_steps = (self.rotation_steps + 1) % 4;
        self.rebuild_rotated();
        self.update_status();
    }

    /// Navigates to the previous supported image in the current directory.
    pub fn prev_image(&mut self) -> anyhow::Result<()> {
        if self.directory_files.is_empty() {
            bail!("no directory images indexed");
        }
        let len = self.directory_files.len();
        let next_idx = match self.current_index {
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        self.current_index = Some(next_idx);
        let path = self.directory_files[next_idx].clone();
        self.load_file_internal(&path)
    }

    /// Navigates to the next supported image in the current directory.
    pub fn next_image(&mut self) -> anyhow::Result<()> {
        if self.directory_files.is_empty() {
            bail!("no directory images indexed");
        }
        let len = self.directory_files.len();
        let next_idx = match self.current_index {
            Some(i) => (i + 1) % len,
            None => 0,
        };
        self.current_index = Some(next_idx);
        let path = self.directory_files[next_idx].clone();
        self.load_file_internal(&path)
    }

    /// Returns the current zoom factor (`1.0` = 1:1).
    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    /// Returns the current rotation in degrees (`0`, `90`, `180`, or `270`).
    pub fn rotation_deg(&self) -> u16 {
        u16::from(self.rotation_steps) * 90
    }

    /// Returns the displayed image dimensions after rotation, if loaded.
    pub fn displayed_dimensions(&self) -> Option<(u32, u32)> {
        self.rotated_pixmap
            .as_ref()
            .map(|p| (p.width(), p.height()))
    }

    /// Returns the number of sibling images indexed in the directory.
    pub fn sibling_count(&self) -> usize {
        self.directory_files.len()
    }

    /// Returns the current 0-based index in the directory list.
    pub fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    fn load_file_internal(&mut self, path: &Path) -> anyhow::Result<()> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("failed to read image {}", path.display()))?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();
        let is_svg = ext == "svg" || ext == "svgz";
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("image")
            .to_string();
        self.load_bytes(&name, &bytes, is_svg)
    }

    fn rebuild_rotated(&mut self) {
        self.rotated_pixmap = self
            .base_pixmap
            .as_ref()
            .map(|base| rotate_pixmap_cw(base, self.rotation_steps));
    }

    fn update_status(&mut self) {
        if let Some((w, h)) = self.displayed_dimensions() {
            let idx_info = match self.current_index {
                Some(idx) if !self.directory_files.is_empty() => {
                    format!(" [{}/{}]", idx + 1, self.directory_files.len())
                }
                _ => String::new(),
            };
            self.status_message = format!(
                "{}{} — {}x{} px — {}% — {}°",
                self.current_name,
                idx_info,
                w,
                h,
                (self.zoom * 100.0).round() as u32,
                self.rotation_deg()
            );
        } else {
            self.status_message = "Open a PNG or SVG image".to_string();
        }
    }

    fn compute_layout(&self) -> ViewLayout {
        let w = self.logical_width.max(360) as f32;
        let h = self.logical_height.max(260) as f32;
        let pad = self.manifest.metrics.padding.max(6.0);
        let title_h = self.manifest.metrics.titlebar_height.max(26.0);
        let toolbar_h = self.manifest.metrics.panel_height.max(36.0);
        let status_h = 26.0;

        let toolbar = LogicalRect::new(0.0, title_h, w, toolbar_h);
        let btn_y = title_h + (toolbar_h - 26.0) * 0.5;
        let btn_h = 26.0;
        let mut x = pad;

        let btn_prev = LogicalRect::new(x, btn_y, 64.0, btn_h);
        x += 70.0;
        let btn_next = LogicalRect::new(x, btn_y, 64.0, btn_h);
        x += 78.0;
        let btn_zoom_out = LogicalRect::new(x, btn_y, 58.0, btn_h);
        x += 64.0;
        let btn_zoom_reset = LogicalRect::new(x, btn_y, 78.0, btn_h);
        x += 84.0;
        let btn_zoom_in = LogicalRect::new(x, btn_y, 58.0, btn_h);
        x += 72.0;
        let btn_rotate = LogicalRect::new(x, btn_y, 88.0, btn_h);

        let canvas_y = title_h + toolbar_h + pad;
        let canvas_h = (h - canvas_y - status_h - pad).max(80.0);
        let canvas = LogicalRect::new(pad, canvas_y, (w - pad * 2.0).max(80.0), canvas_h);
        let status_bar = LogicalRect::new(0.0, h - status_h, w, status_h);

        ViewLayout {
            toolbar,
            btn_prev,
            btn_next,
            btn_zoom_out,
            btn_zoom_reset,
            btn_zoom_in,
            btn_rotate,
            canvas,
            status_bar,
        }
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<ViewTarget> {
        let l = self.compute_layout();
        if l.btn_prev.contains(x, y) {
            return Some(ViewTarget::Prev);
        }
        if l.btn_next.contains(x, y) {
            return Some(ViewTarget::Next);
        }
        if l.btn_zoom_out.contains(x, y) {
            return Some(ViewTarget::ZoomOut);
        }
        if l.btn_zoom_reset.contains(x, y) {
            return Some(ViewTarget::ZoomReset);
        }
        if l.btn_zoom_in.contains(x, y) {
            return Some(ViewTarget::ZoomIn);
        }
        if l.btn_rotate.contains(x, y) {
            return Some(ViewTarget::Rotate);
        }
        None
    }

    fn activate_target(&mut self, target: ViewTarget) {
        match target {
            ViewTarget::Prev => {
                if let Err(err) = self.prev_image() {
                    self.status_message = format!("Prev: {err}");
                }
            }
            ViewTarget::Next => {
                if let Err(err) = self.next_image() {
                    self.status_message = format!("Next: {err}");
                }
            }
            ViewTarget::ZoomOut => self.zoom_out(),
            ViewTarget::ZoomReset => self.zoom_reset(),
            ViewTarget::ZoomIn => self.zoom_in(),
            ViewTarget::Rotate => self.rotate_cw(),
        }
    }
}

impl WindowApp for ImageViewApp {
    fn title(&self) -> &str {
        "KView — Image Viewer"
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
            .ok_or_else(|| ThemeError::Render("failed to allocate ImageViewApp pixmap".to_string()))?;

        let colors = ThemeColors::from_manifest(&self.manifest)?;
        pixmap.fill(colors.surface);

        let title = format!("KView — {}", self.current_name);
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
        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Panel,
            layout.toolbar,
        )?;

        let zoom_label = format!("1:1 ({}%)", (self.zoom * 100.0).round() as u32);
        let buttons = [
            (ViewTarget::Prev, layout.btn_prev, "Prev"),
            (ViewTarget::Next, layout.btn_next, "Next"),
            (ViewTarget::ZoomOut, layout.btn_zoom_out, "Zoom -"),
            (ViewTarget::ZoomReset, layout.btn_zoom_reset, zoom_label.as_str()),
            (ViewTarget::ZoomIn, layout.btn_zoom_in, "Zoom +"),
            (ViewTarget::Rotate, layout.btn_rotate, "Rotate 90°"),
        ];
        for (target, rect, label) in buttons {
            draw_button(
                &mut pixmap,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                label,
                false,
                self.hovered == Some(target),
                self.pressed == Some(target),
            )?;
        }

        draw_surface_rect(
            &mut pixmap,
            &self.renderer,
            ctx,
            SemanticSurface::Card,
            layout.canvas,
        )?;

        let canvas_phys = layout.canvas.to_physical(ctx);
        if let Some(ref img) = self.rotated_pixmap {
            let draw_scale = self.zoom * ctx.scale_factor;
            let draw_w = img.width() as f32 * draw_scale;
            let draw_h = img.height() as f32 * draw_scale;
            let dx = canvas_phys.x as f32 + (canvas_phys.width as f32 - draw_w) * 0.5;
            let dy = canvas_phys.y as f32 + (canvas_phys.height as f32 - draw_h) * 0.5;
            let transform = Transform::from_translate(dx, dy).pre_scale(draw_scale, draw_scale);
            pixmap.draw_pixmap(
                0,
                0,
                img.as_ref(),
                &PixmapPaint::default(),
                transform,
                None,
            );
        } else {
            let style = TextStyle::from_manifest(&self.manifest);
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                "No image loaded (supports PNG & SVG)",
                &style,
                ctx.scale_factor,
                color_to_rgba(colors.text_muted),
                canvas_phys,
            );
        }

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
                let rel = self.hit_test(x, y);
                let was_pressed = self.pressed.take();
                if let (Some(target), Some(r)) = (was_pressed, rel)
                    && target == r
                {
                    self.activate_target(target);
                    return true;
                }
                was_pressed.is_some()
            }
            WindowPointerKind::Scroll { delta_y, .. } => {
                if delta_y < 0.0 {
                    self.zoom_in();
                    true
                } else if delta_y > 0.0 {
                    self.zoom_out();
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        // XKB keysyms: Left=0xff51, Right=0xff53
        match event.keysym {
            0xff51 => {
                let _ = self.prev_image();
                return true;
            }
            0xff53 => {
                let _ = self.next_image();
                return true;
            }
            _ => {}
        }
        if let Some(ref text) = event.utf8 {
            match text.as_str() {
                "+" | "=" => {
                    self.zoom_in();
                    return true;
                }
                "-" => {
                    self.zoom_out();
                    return true;
                }
                "1" => {
                    self.zoom_reset();
                    return true;
                }
                "r" | "R" => {
                    self.rotate_cw();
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

fn decode_svg_pixmap(svg_data: &[u8]) -> anyhow::Result<Pixmap> {
    let options = usvg::Options::default();
    let tree = usvg::Tree::from_data(svg_data, &options).context("failed to parse SVG")?;
    let size = tree.size();
    let w = size.width().ceil().max(1.0) as u32;
    let h = size.height().ceil().max(1.0) as u32;
    let mut pixmap = Pixmap::new(w, h).context("failed to allocate SVG pixmap")?;
    resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());
    Ok(pixmap)
}

fn rotate_pixmap_cw(src: &Pixmap, steps_90: u8) -> Pixmap {
    let steps = steps_90 % 4;
    if steps == 0 {
        return src.clone();
    }
    let sw = src.width();
    let sh = src.height();
    let (dw, dh) = if steps % 2 == 1 { (sh, sw) } else { (sw, sh) };
    let mut dst = Pixmap::new(dw, dh).unwrap_or_else(|| src.clone());
    let src_data = src.data();
    let dst_data = dst.data_mut();

    for y in 0..sh {
        for x in 0..sw {
            let (nx, ny) = match steps {
                1 => (sh - 1 - y, x),
                2 => (sw - 1 - x, sh - 1 - y),
                3 => (y, sw - 1 - x),
                _ => (x, y),
            };
            let s_idx = ((y * sw + x) * 4) as usize;
            let d_idx = ((ny * dw + nx) * 4) as usize;
            dst_data[d_idx..d_idx + 4].copy_from_slice(&src_data[s_idx..s_idx + 4]);
        }
    }
    dst
}

fn collect_supported_images(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && matches!(
                    p.extension()
                        .and_then(|ext| ext.to_str())
                        .map(|s| s.to_ascii_lowercase())
                        .as_deref(),
                    Some("png" | "svg" | "svgz")
                )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    fn sample_png(w: u32, h: u32) -> Vec<u8> {
        let mut pix = Pixmap::new(w, h).unwrap();
        pix.fill(tiny_skia::Color::from_rgba8(80, 140, 220, 255));
        pix.encode_png().unwrap()
    }

    #[test]
    fn view_png_zoom_and_rotate() {
        let mut app = ImageViewApp::new(ThemeManifest::plastik_2026());
        app.load_bytes("sample.png", &sample_png(20, 10), false)
            .expect("load PNG");
        assert_eq!(app.displayed_dimensions(), Some((20, 10)));

        app.rotate_cw();
        assert_eq!(app.rotation_deg(), 90);
        assert_eq!(app.displayed_dimensions(), Some((10, 20)));

        app.zoom_in();
        assert!((app.zoom() - 1.25).abs() < 1e-4);
        app.zoom_reset();
        assert!((app.zoom() - 1.0).abs() < 1e-4);
        app.zoom_out();
        assert!((app.zoom() - 0.8).abs() < 1e-4);
    }

    #[test]
    fn view_svg_and_directory_navigation() {
        let dir = std::env::temp_dir().join(format!("kde35_view_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let p1 = dir.join("a_first.png");
        let p2 = dir.join("b_second.svg");
        std::fs::write(&p1, sample_png(12, 8)).unwrap();
        std::fs::write(
            &p2,
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><circle cx="12" cy="12" r="10" fill="red"/></svg>"#,
        )
        .unwrap();

        let mut app = ImageViewApp::new(ThemeManifest::plastik_2026());
        app.open_path(&p1).expect("open first");
        assert_eq!(app.sibling_count(), 2);
        assert_eq!(app.current_index(), Some(0));
        assert_eq!(app.displayed_dimensions(), Some((12, 8)));

        app.next_image().expect("next image");
        assert_eq!(app.current_index(), Some(1));
        assert_eq!(app.displayed_dimensions(), Some((24, 24)));

        app.prev_image().expect("prev image");
        assert_eq!(app.current_index(), Some(0));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn view_headless_render_1x_and_1_5x() {
        let mut app = ImageViewApp::new(ThemeManifest::plastik_2026());
        app.load_bytes("test.png", &sample_png(64, 48), false)
            .unwrap();

        let pix_1x = WindowHost::render_once_headless(&mut app, 760, 540, 1.0).unwrap();
        assert_eq!((pix_1x.width(), pix_1x.height()), (760, 540));

        let pix_15x = WindowHost::render_once_headless(&mut app, 760, 540, 1.5).unwrap();
        assert_eq!((pix_15x.width(), pix_15x.height()), (1140, 810));
    }
}
