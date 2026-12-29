use std::path::Path;

use anyhow::{Context, Result};
use krystal_protocol::{TrayStatus, WindowInfo};
use plugin_host::{PluginManifest, PluginSlot};
use serde::{Deserialize, Serialize};
use smithay_client_toolkit::shell::wlr_layer::{Anchor, KeyboardInteractivity, Layer};
use theme_engine::vector::parse_hex_color;
use theme_engine::{
    RasterizedText, RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget,
    TextEngine, ThemeManifest, ThemeRenderer, VectorThemeRenderer,
};
use tiny_skia::{Pixmap, PixmapPaint, PremultipliedColorU8, Transform};

/// Default logical width used for offscreen smoke-testing before Wayland configure arrives.
pub const DEFAULT_LOGICAL_WIDTH: u32 = 1920;

/// Semantic layout slot regions inside the Kicker panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlotKind {
    KButton,
    Taskbar,
    AppletDock,
    SystemTray,
    Clock,
}

/// `wlr-layer-shell` configuration for the bottom-anchored Kicker panel.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelLayerConfig {
    pub anchor: Anchor,
    pub layer: Layer,
    pub keyboard_interactivity: KeyboardInteractivity,
    pub exclusive_zone: i32,
    pub logical_height: u32,
    pub physical_height: u32,
    pub scale_factor: f32,
}

/// Taskbar button entry derived from compositor `WindowInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskbarItem {
    pub window_id: u64,
    pub app_id: String,
    pub title: String,
    pub focused: bool,
}

impl From<&WindowInfo> for TaskbarItem {
    fn from(win: &WindowInfo) -> Self {
        Self {
            window_id: win.id,
            app_id: win.app_id.clone(),
            title: win.title.clone(),
            focused: win.focused,
        }
    }
}

/// Applet entry docked in the Kicker Applet Dock (`plugin-host`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppletSlotItem {
    pub plugin_id: String,
    pub name: String,
    pub icon: String,
    pub slot: PluginSlot,
}

impl From<&PluginManifest> for AppletSlotItem {
    fn from(manifest: &PluginManifest) -> Self {
        Self {
            plugin_id: manifest.plugin.id.clone(),
            name: manifest.plugin.name.clone(),
            icon: manifest.plugin.icon.clone(),
            slot: manifest.extension.slot,
        }
    }
}

/// System tray item hosted in the Kicker System Tray slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrayItem {
    pub id: String,
    pub title: String,
    pub status: TrayStatus,
}

/// Physical-pixel bounding boxes for all 5 Kicker panel layout slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelLayout {
    pub total_bounds: RenderRect,
    pub k_button: RenderRect,
    pub taskbar: RenderRect,
    pub applet_dock: RenderRect,
    pub system_tray: RenderRect,
    pub clock: RenderRect,
}

impl PanelLayout {
    /// Returns the slot containing the given physical pixel coordinate, if any.
    pub fn slot_at(&self, px: i32, py: i32) -> Option<SlotKind> {
        let slots = [
            (SlotKind::KButton, self.k_button),
            (SlotKind::Taskbar, self.taskbar),
            (SlotKind::AppletDock, self.applet_dock),
            (SlotKind::SystemTray, self.system_tray),
            (SlotKind::Clock, self.clock),
        ];

        slots
            .into_iter()
            .find(|(_, rect)| rect_contains(*rect, px, py))
            .map(|(kind, _)| kind)
    }
}

fn rect_contains(rect: RenderRect, px: i32, py: i32) -> bool {
    rect.width > 0
        && rect.height > 0
        && px >= rect.x
        && py >= rect.y
        && px < rect.x + rect.width as i32
        && py < rect.y + rect.height as i32
}

/// Computes the `wlr-layer-shell` exclusive zone from `MetricTokens::panel_height`
/// scaled by a fractional `scale_factor`.
pub fn calculate_exclusive_zone(panel_height: f32, scale_factor: f32) -> i32 {
    let ctx = RenderContext::new(scale_factor, 1, 1);
    ctx.scale_px_rounded(panel_height).max(1) as i32
}

/// Loads a `ThemeManifest` from a TOML file on disk.
pub fn load_theme_manifest(path: &Path) -> Result<ThemeManifest> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read theme file {}", path.display()))?;
    ThemeManifest::from_toml_str(&raw)
        .with_context(|| format!("failed to parse theme manifest {}", path.display()))
}

/// Core state and vector renderer for the Krystal Kicker bottom panel.
pub struct KickerPanelState {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    scale_factor: f32,
    logical_width: u32,
    tasks: Vec<TaskbarItem>,
    applets: Vec<AppletSlotItem>,
    tray_items: Vec<TrayItem>,
    clock_text: String,
    k_menu_open: bool,
    hovered_slot: Option<SlotKind>,
    hover_intensity: f32,
    pointer_x: Option<f32>,
}

impl KickerPanelState {
    /// Creates a new `KickerPanelState` backed by the provided `ThemeManifest`.
    pub fn new(manifest: ThemeManifest, scale_factor: f32, logical_width: u32) -> Self {
        let sanitized_scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);

        Self {
            manifest,
            renderer,
            text_engine,
            scale_factor: sanitized_scale,
            logical_width: logical_width.max(1),
            tasks: Vec::new(),
            applets: Vec::new(),
            tray_items: Vec::new(),
            clock_text: "12:00".to_string(),
            k_menu_open: false,
            hovered_slot: None,
            hover_intensity: 0.0,
            pointer_x: None,
        }
    }

    /// Loads a `ThemeManifest` from `path` and constructs `KickerPanelState`.
    pub fn from_theme_path(
        path: impl AsRef<Path>,
        scale_factor: f32,
        logical_width: u32,
    ) -> Result<Self> {
        let manifest = load_theme_manifest(path.as_ref())?;
        Ok(Self::new(manifest, scale_factor, logical_width))
    }

    /// Returns the active `ThemeManifest`.
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns the current fractional scale factor.
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Returns the current logical panel width.
    pub fn logical_width(&self) -> u32 {
        self.logical_width
    }

    /// Updates the fractional scale factor.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
    }

    /// Updates the logical panel width (typically from `LayerSurfaceConfigure`).
    pub fn set_logical_width(&mut self, logical_width: u32) {
        self.logical_width = logical_width.max(1);
    }

    /// Replaces the active `ThemeManifest` and refreshes the vector & text engines.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.renderer = VectorThemeRenderer::new(manifest.clone());
        self.text_engine = TextEngine::from_manifest(&manifest);
        self.manifest = manifest;
    }

    /// Replaces the active taskbar window items.
    pub fn tasks(&self) -> &[TaskbarItem] {
        &self.tasks
    }

    pub fn set_tasks(&mut self, tasks: Vec<TaskbarItem>) {
        self.tasks = tasks;
    }

    /// Replaces the docked `plugin-host` applet items (filtering to `KickerApplet`).
    pub fn set_applets(&mut self, applets: Vec<AppletSlotItem>) {
        self.applets = applets
            .into_iter()
            .filter(|applet| applet.slot == PluginSlot::KickerApplet)
            .collect();
    }

    /// Replaces the system tray items.
    pub fn set_tray_items(&mut self, tray_items: Vec<TrayItem>) {
        self.tray_items = tray_items;
    }

    pub fn tray_items(&self) -> &[TrayItem] {
        &self.tray_items
    }

    /// Updates the clock display string.
    pub fn set_clock_text(&mut self, clock_text: impl Into<String>) {
        self.clock_text = clock_text.into();
    }

    /// Returns whether the K-Menu popup is currently toggled open.
    pub fn is_k_menu_open(&self) -> bool {
        self.k_menu_open
    }

    /// Sets whether the K-Menu popup is open.
    pub fn set_k_menu_open(&mut self, open: bool) {
        self.k_menu_open = open;
    }

    /// Returns the docked `plugin-host` applet items.
    pub fn applets(&self) -> &[AppletSlotItem] {
        &self.applets
    }

    /// Computes the `wlr-layer-shell` bottom-anchored configuration from `ThemeManifest`.
    pub fn layer_config(&self) -> PanelLayerConfig {
        let logical_height = self.manifest.metrics.panel_height.round().max(1.0) as u32;
        let exclusive_zone =
            calculate_exclusive_zone(self.manifest.metrics.panel_height, self.scale_factor);
        let keyboard_interactivity = if self.k_menu_open {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::None
        };

        PanelLayerConfig {
            anchor: Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            layer: Layer::Top,
            keyboard_interactivity,
            exclusive_zone,
            logical_height,
            physical_height: exclusive_zone as u32,
            scale_factor: self.scale_factor,
        }
    }

    /// Builds the physical-pixel `RenderContext` for the panel.
    pub fn render_context(&self) -> RenderContext {
        let physical_width = ((self.logical_width as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let physical_height =
            calculate_exclusive_zone(self.manifest.metrics.panel_height, self.scale_factor) as u32;
        RenderContext::new(self.scale_factor, physical_width, physical_height)
    }

    /// Computes physical-pixel bounding boxes for K-Button, Taskbar, Applet Dock,
    /// System Tray, and Clock using `theme_engine::ScaledMetrics`.
    pub fn compute_layout(&self, ctx: &RenderContext) -> PanelLayout {
        let metrics = self.renderer.scaled_metrics(ctx);
        let total_w = ctx.physical_width;
        let total_h = ctx.physical_height;

        let pad = metrics.padding.round().max(1.0) as u32;
        let inner_h = total_h.saturating_sub(pad).max(1);
        let slot_y = ((total_h - inner_h) / 2) as i32;

        // K-Button: square/pill button on the left sized from icon_medium + padding
        let k_button_w = (metrics.icon_medium + metrics.padding * 2.5)
            .round()
            .max(inner_h as f32) as u32;
        let k_button_w = k_button_w.min(total_w.saturating_sub(pad * 2)).max(1);
        let k_button = RenderRect {
            x: pad as i32,
            y: slot_y,
            width: k_button_w,
            height: inner_h,
        };

        // Right-aligned slots: Clock, System Tray, Applet Dock
        let clock_w = (metrics.base_font_px * 4.5 + metrics.padding * 2.0)
            .round()
            .max(inner_h as f32) as u32;

        let tray_slot_unit = (metrics.icon_small + metrics.padding).round().max(1.0) as u32;
        let tray_count = self.tray_items.len().max(1) as u32;
        let tray_w = (tray_slot_unit * tray_count + pad).min(total_w / 4);

        let applet_slot_unit = (metrics.icon_medium + metrics.padding).round().max(1.0) as u32;
        let applet_count = self.applet_dock_count() as u32;
        let applet_w = (applet_slot_unit * applet_count + pad).min(total_w / 4);

        let mut cursor_right = total_w.saturating_sub(pad) as i32;

        let clock_x = (cursor_right - clock_w as i32).max(k_button.x + k_button.width as i32);
        let clock = RenderRect {
            x: clock_x,
            y: slot_y,
            width: (cursor_right - clock_x).max(0) as u32,
            height: inner_h,
        };
        cursor_right = clock.x - pad as i32;

        let tray_x = (cursor_right - tray_w as i32).max(k_button.x + k_button.width as i32);
        let system_tray = RenderRect {
            x: tray_x,
            y: slot_y,
            width: (cursor_right - tray_x).max(0) as u32,
            height: inner_h,
        };
        cursor_right = system_tray.x - pad as i32;

        let applet_x = (cursor_right - applet_w as i32).max(k_button.x + k_button.width as i32);
        let applet_dock = RenderRect {
            x: applet_x,
            y: slot_y,
            width: (cursor_right - applet_x).max(0) as u32,
            height: inner_h,
        };
        cursor_right = applet_dock.x - pad as i32;

        let taskbar_x = k_button.x + k_button.width as i32 + pad as i32;
        let taskbar_w = (cursor_right - taskbar_x).max(0) as u32;
        let taskbar = RenderRect {
            x: taskbar_x,
            y: slot_y,
            width: taskbar_w,
            height: inner_h,
        };

        PanelLayout {
            total_bounds: RenderRect {
                x: 0,
                y: 0,
                width: total_w,
                height: total_h,
            },
            k_button,
            taskbar,
            applet_dock,
            system_tray,
            clock,
        }
    }

    fn applet_dock_count(&self) -> usize {
        self.applets.len().max(1)
    }

    /// Computes physical-pixel bounding boxes for each slot in the Applet Dock.
    pub fn applet_slot_rects(&self, ctx: &RenderContext, layout: &PanelLayout) -> Vec<RenderRect> {
        if layout.applet_dock.width == 0 || layout.applet_dock.height == 0 {
            return Vec::new();
        }
        let metrics = self.renderer.scaled_metrics(ctx);
        let pad = metrics.padding.round().max(1.0) as u32;
        let inner_x = layout.applet_dock.x + pad as i32;
        let inner_w = layout.applet_dock.width.saturating_sub(pad);
        if inner_w == 0 {
            return Vec::new();
        }

        let count = self.applet_dock_count() as u32;
        let slot_w = (inner_w / count).max(1);

        (0..count)
            .map(|idx| RenderRect {
                x: inner_x + (idx * slot_w) as i32,
                y: layout.applet_dock.y,
                width: slot_w.saturating_sub(2).max(1),
                height: layout.applet_dock.height,
            })
            .collect()
    }

    /// Returns the currently hovered `SlotKind`, if any.
    pub fn hovered_slot(&self) -> Option<SlotKind> {
        self.hovered_slot
    }

    /// Returns the current Aero hover-glow intensity in `[0.0, 1.0]`.
    pub fn hover_intensity(&self) -> f32 {
        self.hover_intensity
    }

    /// Returns the last tracked physical pointer X coordinate, if inside the panel.
    pub fn pointer_x(&self) -> Option<f32> {
        self.pointer_x
    }

    /// Clears pointer hover state (e.g. on pointer leave). Returns `true` if state changed.
    pub fn clear_hover(&mut self) -> bool {
        let changed = self.hovered_slot.is_some() || self.pointer_x.is_some();
        self.hovered_slot = None;
        self.pointer_x = None;
        changed
    }

    /// Advances smooth Aero hover-glow interpolation by `dt_ms` milliseconds.
    ///
    /// Returns `true` while `hover_intensity` is actively transitioning (requiring a redraw)
    /// and `false` once settled at its target value.
    pub fn tick_hover(&mut self, dt_ms: f32) -> bool {
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let target = if matches!(
            self.hovered_slot,
            Some(SlotKind::KButton | SlotKind::Taskbar)
        ) {
            1.0
        } else {
            0.0
        };
        let diff = target - self.hover_intensity;
        if diff.abs() < 0.001 {
            let changed = (self.hover_intensity - target).abs() > f32::EPSILON;
            self.hover_intensity = target;
            return changed;
        }
        // Smooth exponential ease-out (~160ms transition).
        const HOVER_TAU_MS: f32 = 55.0;
        let alpha = 1.0 - (-dt_ms / HOVER_TAU_MS).exp();
        self.hover_intensity = (self.hover_intensity + diff * alpha).clamp(0.0, 1.0);
        if (target - self.hover_intensity).abs() < 0.001 {
            self.hover_intensity = target;
        }
        true
    }

    /// Updates hover state from logical surface pointer coordinates. Returns `true` if redraw is needed.
    pub fn handle_pointer_motion(&mut self, logical_x: f64, logical_y: f64) -> bool {
        let ctx = self.render_context();
        let layout = self.compute_layout(&ctx);
        let phys_x = (logical_x * self.scale_factor as f64) as f32;
        let px = phys_x.round() as i32;
        let py = (logical_y * self.scale_factor as f64).round() as i32;
        let next = layout.slot_at(px, py);
        let slot_changed = next != self.hovered_slot;
        let pointer_moved = self
            .pointer_x
            .is_none_or(|prev| (prev - phys_x).abs() > 0.5)
            && matches!(next, Some(SlotKind::KButton | SlotKind::Taskbar));
        self.hovered_slot = next;
        self.pointer_x = if next.is_some() { Some(phys_x) } else { None };
        slot_changed || pointer_moved
    }

    /// Handles a pointer click at logical surface coordinates, returning the clicked `SlotKind`.
    pub fn handle_pointer_click(&mut self, logical_x: f64, logical_y: f64) -> Option<SlotKind> {
        let ctx = self.render_context();
        let layout = self.compute_layout(&ctx);
        let px = (logical_x * self.scale_factor as f64).round() as i32;
        let py = (logical_y * self.scale_factor as f64).round() as i32;
        let clicked = layout.slot_at(px, py);
        if clicked == Some(SlotKind::KButton) {
            self.k_menu_open = !self.k_menu_open;
        }
        clicked
    }

    /// Renders the complete Kicker panel (background, border, glass translucency, and all 5 slots)
    /// into an offscreen physical-pixel `tiny_skia::Pixmap`.
    pub fn render_offscreen(&mut self) -> Result<Pixmap> {
        let ctx = self.render_context();
        let layout = self.compute_layout(&ctx);
        let metrics = self.renderer.scaled_metrics(&ctx);
        let text_rgba = parse_text_rgba(&self.manifest)?;

        let mut panel_pixmap = self
            .renderer
            .render_surface_to_pixmap(&ctx, SemanticSurface::Panel, layout.total_bounds)
            .context("failed to render panel background surface")?;

        // Refined smoky sapphire Aero glass overlay + crisp top specular rim.
        let pw = panel_pixmap.width() as f32;
        let ph = panel_pixmap.height() as f32;
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            &mut panel_pixmap,
            0.0,
            0.0,
            pw,
            ph,
            0.0,
            tiny_skia::Color::from_rgba8(24, 54, 86, 178),
            tiny_skia::Color::from_rgba8(10, 26, 46, 206),
            None,
        );
        // Upper glossy glass band.
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            &mut panel_pixmap,
            0.0,
            0.0,
            pw,
            (ph * 0.44).max(1.0),
            0.0,
            tiny_skia::Color::from_rgba8(255, 255, 255, 58),
            tiny_skia::Color::from_rgba8(255, 255, 255, 8),
            None,
        );
        // 1px specular white top highlight edge.
        theme_engine::aero_kit::fill_vertical_gradient_rect(
            &mut panel_pixmap,
            0.0,
            0.0,
            pw,
            ctx.scale_px(1.2).max(1.0),
            0.0,
            tiny_skia::Color::from_rgba8(255, 255, 255, 196),
            tiny_skia::Color::from_rgba8(224, 244, 255, 140),
            None,
        );

        let crisp_light = [242, 250, 255, 255];
        self.render_k_button(&mut panel_pixmap, &ctx, &layout, crisp_light)?;
        self.render_taskbar(&mut panel_pixmap, &ctx, &layout, &metrics, crisp_light)?;
        self.render_applet_dock(&mut panel_pixmap, &ctx, &layout, &metrics, crisp_light)?;
        self.render_system_tray(&mut panel_pixmap, &ctx, &layout, &metrics, crisp_light)?;
        self.render_clock(&mut panel_pixmap, &ctx, &layout, crisp_light)?;
        let _ = text_rgba;

        Ok(panel_pixmap)
    }

    fn render_k_button(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &PanelLayout,
        _text_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.k_button.width == 0 || layout.k_button.height == 0 {
            return Ok(());
        }

        // Draw signature sapphire-blue spherical "K" orb (matching Krystal North Star).
        let bx = layout.k_button.x as f32;
        let by = layout.k_button.y as f32;
        let bw = layout.k_button.width as f32;
        let bh = layout.k_button.height as f32;
        let cx = bx + bw * 0.5;
        let cy = by + bh * 0.5;
        let radius = (bw.min(bh) * 0.48).max(8.0);
        let hovered = self.hovered_slot == Some(SlotKind::KButton);
        let pressed = self.k_menu_open;

        if let Some(circle) = tiny_skia::PathBuilder::from_circle(cx, cy, radius) {
            let mut fill = tiny_skia::Paint {
                anti_alias: true,
                ..tiny_skia::Paint::default()
            };
            let (top_c, mid_c, bot_c) = if pressed {
                (
                    tiny_skia::Color::from_rgba8(14, 116, 196, 255),
                    tiny_skia::Color::from_rgba8(8, 72, 138, 255),
                    tiny_skia::Color::from_rgba8(4, 42, 88, 255),
                )
            } else if hovered {
                (
                    tiny_skia::Color::from_rgba8(165, 235, 255, 255),
                    tiny_skia::Color::from_rgba8(56, 189, 248, 255),
                    tiny_skia::Color::from_rgba8(12, 92, 172, 255),
                )
            } else {
                (
                    tiny_skia::Color::from_rgba8(125, 218, 255, 255),
                    tiny_skia::Color::from_rgba8(24, 138, 224, 255),
                    tiny_skia::Color::from_rgba8(8, 62, 128, 255),
                )
            };
            if let Some(grad) = tiny_skia::LinearGradient::new(
                tiny_skia::Point::from_xy(cx, cy - radius),
                tiny_skia::Point::from_xy(cx, cy + radius),
                vec![
                    tiny_skia::GradientStop::new(0.0, top_c),
                    tiny_skia::GradientStop::new(0.5, mid_c),
                    tiny_skia::GradientStop::new(1.0, bot_c),
                ],
                tiny_skia::SpreadMode::Pad,
                tiny_skia::Transform::identity(),
            ) {
                fill.shader = grad;
            }
            dst.fill_path(
                &circle,
                &fill,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                None,
            );

            let mut rim = tiny_skia::Paint {
                anti_alias: true,
                ..tiny_skia::Paint::default()
            };
            rim.set_color(tiny_skia::Color::from_rgba8(230, 248, 255, 235));
            let stroke = tiny_skia::Stroke {
                width: ctx.scale_px(1.25).max(1.0),
                ..tiny_skia::Stroke::default()
            };
            dst.stroke_path(
                &circle,
                &rim,
                &stroke,
                tiny_skia::Transform::identity(),
                None,
            );
        }

        // Specular upper glass dome highlight.
        if let Some(dome) =
            tiny_skia::PathBuilder::from_circle(cx, cy - radius * 0.34, radius * 0.46)
        {
            let mut gloss = tiny_skia::Paint {
                anti_alias: true,
                ..tiny_skia::Paint::default()
            };
            gloss.set_color(tiny_skia::Color::from_rgba8(255, 255, 255, 132));
            dst.fill_path(
                &dome,
                &gloss,
                tiny_skia::FillRule::Winding,
                tiny_skia::Transform::identity(),
                None,
            );
        }

        if self.hover_intensity > 0.0 && (hovered || self.hovered_slot.is_none()) {
            draw_aero_hover_glow(
                dst,
                layout.k_button,
                self.pointer_x,
                self.hover_intensity,
                &self.manifest,
            )?;
        }

        let raster = self.text_engine.rasterize_text(
            "K",
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            [255, 255, 255, 255],
        );
        composite_centered_text(dst, &raster, layout.k_button);
        Ok(())
    }

    fn render_taskbar(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &PanelLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.taskbar.width == 0 || layout.taskbar.height == 0 {
            return Ok(());
        }

        if self.tasks.is_empty() {
            // Draw pinned Quick Launch 3D Crystal SVG icons matching the North Star mockup.
            let quick_icons = [
                theme_engine::aero_kit::IconGlyph::Krate,
                theme_engine::aero_kit::IconGlyph::Kadenza,
                theme_engine::aero_kit::IconGlyph::Terminal,
                theme_engine::aero_kit::IconGlyph::ControlCenter,
            ];
            let icon_sz = ctx
                .scale_px_rounded(24.0)
                .min(layout.taskbar.height.saturating_sub(4))
                .max(12);
            let gap = ctx.scale_px_rounded(12.0).max(4);
            let mut qx = layout.taskbar.x + ctx.scale_px_rounded(8.0) as i32;
            let qy =
                layout.taskbar.y as f32 + (layout.taskbar.height as f32 - icon_sz as f32) * 0.5;
            for glyph in quick_icons {
                if qx + icon_sz as i32 > layout.taskbar.x + layout.taskbar.width as i32 {
                    break;
                }
                theme_engine::aero_kit::draw_icon_glyph(dst, glyph, qx as f32, qy, icon_sz);
                qx += (icon_sz + gap) as i32;
            }
            return Ok(());
        }

        let gap = metrics.padding.round().max(2.0) as u32;
        let max_btn_w = ctx.scale_px_rounded(180.0).max(40);
        let count = self.tasks.len() as u32;
        let avail_w = layout
            .taskbar
            .width
            .saturating_sub(gap.saturating_mul(count.saturating_sub(1)));
        let btn_w = (avail_w / count).min(max_btn_w).max(1);

        let mut x = layout.taskbar.x;
        for task in &self.tasks {
            if x + btn_w as i32 > layout.taskbar.x + layout.taskbar.width as i32 {
                break;
            }
            let bounds = RenderRect {
                x,
                y: layout.taskbar.y,
                width: btn_w,
                height: layout.taskbar.height,
            };
            let widget = SemanticWidget::Button {
                label: task.title.clone(),
                pressed: task.focused,
                hovered: self.hovered_slot == Some(SlotKind::Taskbar),
                focused: task.focused,
            };
            let btn_pixmap = self
                .renderer
                .render_widget_to_pixmap(ctx, widget, bounds)
                .context("failed to render taskbar item")?;
            composite_pixmap(dst, &btn_pixmap, bounds.x, bounds.y);

            let pointer_in_btn = self.pointer_x.is_some_and(|px| {
                px >= bounds.x as f32 && px < (bounds.x + bounds.width as i32) as f32
            });
            if self.hover_intensity > 0.0
                && self.hovered_slot == Some(SlotKind::Taskbar)
                && pointer_in_btn
            {
                draw_aero_hover_glow(
                    dst,
                    bounds,
                    self.pointer_x,
                    self.hover_intensity,
                    &self.manifest,
                )?;
            }

            let label = ellipsize_title(&task.title, bounds.width, ctx.scale_factor);
            let raster = self.text_engine.rasterize_text(
                &label,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_centered_text(dst, &raster, bounds);
            x += btn_w as i32 + gap as i32;
        }
        Ok(())
    }

    fn render_applet_dock(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &PanelLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.applet_dock.width == 0 || layout.applet_dock.height == 0 {
            return Ok(());
        }

        self.draw_slot_separator(dst, ctx, layout.applet_dock, metrics)?;

        let slot_rects = self.applet_slot_rects(ctx, layout);
        for (idx, bounds) in slot_rects.into_iter().enumerate() {
            let label = self
                .applets
                .get(idx)
                .map(|a| a.name.as_str())
                .unwrap_or("21°C");
            let short: String = label.chars().take(4).collect();
            let raster = self.text_engine.rasterize_text(
                &short,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_centered_text(dst, &raster, bounds);
        }
        Ok(())
    }

    fn render_system_tray(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &PanelLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.system_tray.width == 0 || layout.system_tray.height == 0 {
            return Ok(());
        }

        self.draw_slot_separator(dst, ctx, layout.system_tray, metrics)?;

        let pad = metrics.padding.round().max(1.0) as u32;
        let inner_x = layout.system_tray.x + pad as i32;
        let inner_w = layout.system_tray.width.saturating_sub(pad);
        if inner_w == 0 {
            return Ok(());
        }

        if self.tray_items.is_empty() {
            let tray_icons = [
                theme_engine::aero_kit::IconGlyph::Wifi,
                theme_engine::aero_kit::IconGlyph::Volume,
            ];
            let icon_sz = ctx
                .scale_px_rounded(16.0)
                .min(layout.system_tray.height.saturating_sub(4))
                .max(10);
            let step = (inner_w / (tray_icons.len() as u32)).max(icon_sz + 2);
            let iy = layout.system_tray.y as f32
                + (layout.system_tray.height as f32 - icon_sz as f32) * 0.5;
            for (idx, glyph) in tray_icons.iter().enumerate() {
                let ix = inner_x as f32
                    + (idx as f32) * (step as f32)
                    + (step as f32 - icon_sz as f32) * 0.5;
                theme_engine::aero_kit::draw_icon_glyph(dst, *glyph, ix, iy, icon_sz);
            }
            return Ok(());
        }

        let count = self.tray_items.len() as u32;
        let item_w = (inner_w / count).max(1);

        for idx in 0..count {
            let bounds = RenderRect {
                x: inner_x + (idx * item_w) as i32,
                y: layout.system_tray.y,
                width: item_w.saturating_sub(2).max(1),
                height: layout.system_tray.height,
            };
            let label = self
                .tray_items
                .get(idx as usize)
                .map(|t| t.title.as_str())
                .unwrap_or("●");
            let short: String = label.chars().take(2).collect();
            let raster = self.text_engine.rasterize_text(
                &short,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_centered_text(dst, &raster, bounds);
        }
        Ok(())
    }

    fn render_clock(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &PanelLayout,
        text_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.clock.width == 0 || layout.clock.height == 0 {
            return Ok(());
        }

        let raster = self.text_engine.rasterize_text(
            &self.clock_text,
            ctx.scale_factor,
            self.manifest.text.hinting_mode,
            text_rgba,
        );
        composite_centered_text(dst, &raster, layout.clock);
        Ok(())
    }

    fn draw_slot_separator(
        &self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        slot_bounds: RenderRect,
        metrics: &ScaledMetrics,
    ) -> Result<()> {
        let sep_w = metrics.border_width.round().max(2.0) as u32;
        let sep_bounds = RenderRect {
            x: slot_bounds.x,
            y: slot_bounds.y,
            width: sep_w,
            height: slot_bounds.height,
        };
        let sep_pixmap = self
            .renderer
            .render_widget_to_pixmap(ctx, SemanticWidget::Separator, sep_bounds)
            .context("failed to render slot separator")?;
        composite_pixmap(dst, &sep_pixmap, sep_bounds.x, sep_bounds.y);
        Ok(())
    }
}

fn parse_text_rgba(manifest: &ThemeManifest) -> Result<[u8; 4]> {
    let hex = if !manifest.colors.text_on_panel.trim().is_empty() {
        &manifest.colors.text_on_panel
    } else {
        &manifest.colors.text
    };
    let color = parse_hex_color(hex)
        .with_context(|| format!("invalid manifest panel text color '{hex}'"))?;
    let c8 = color.to_color_u8();
    Ok([c8.red(), c8.green(), c8.blue(), c8.alpha()])
}

fn ellipsize_title(title: &str, button_width_px: u32, scale_factor: f32) -> String {
    let approx_char_px = (7.2 * scale_factor.max(0.5)).max(4.0);
    let usable_w = (button_width_px as f32 - 14.0 * scale_factor.max(0.5)).max(approx_char_px);
    let max_chars = (usable_w / approx_char_px).floor().max(1.0) as usize;
    let chars: Vec<char> = title.chars().collect();
    if chars.len() <= max_chars {
        title.to_string()
    } else if max_chars <= 1 {
        "…".to_string()
    } else {
        let mut out: String = chars[..max_chars - 1].iter().collect();
        out.push('…');
        out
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

fn draw_aero_hover_glow(
    dst: &mut Pixmap,
    bounds: RenderRect,
    pointer_x: Option<f32>,
    intensity: f32,
    manifest: &ThemeManifest,
) -> Result<()> {
    let intensity = intensity.clamp(0.0, 1.0);
    if intensity <= 0.0 || bounds.width == 0 || bounds.height == 0 {
        return Ok(());
    }

    let highlight =
        parse_hex_color(&manifest.colors.highlight).context("invalid manifest highlight color")?;
    let accent =
        parse_hex_color(&manifest.colors.accent).context("invalid manifest accent color")?;

    let center_x = pointer_x
        .unwrap_or(bounds.x as f32 + bounds.width as f32 * 0.5)
        .clamp(bounds.x as f32, (bounds.x + bounds.width as i32) as f32);
    let center_y = bounds.y as f32 + bounds.height as f32 * 0.85;
    let radius = (bounds.width as f32 * 0.65)
        .max(bounds.height as f32 * 1.1)
        .max(4.0);

    let center_color = tiny_skia::Color::from_rgba(
        highlight.red(),
        highlight.green(),
        highlight.blue(),
        0.42 * intensity,
    )
    .unwrap_or(highlight);
    let mid_color = tiny_skia::Color::from_rgba(
        accent.red(),
        accent.green(),
        accent.blue(),
        0.22 * intensity,
    )
    .unwrap_or(accent);
    let edge_color = tiny_skia::Color::from_rgba(accent.red(), accent.green(), accent.blue(), 0.0)
        .unwrap_or(tiny_skia::Color::TRANSPARENT);

    let Some(shader) = tiny_skia::RadialGradient::new(
        tiny_skia::Point::from_xy(center_x, center_y),
        tiny_skia::Point::from_xy(center_x, center_y),
        radius,
        vec![
            tiny_skia::GradientStop::new(0.0, center_color),
            tiny_skia::GradientStop::new(0.55, mid_color),
            tiny_skia::GradientStop::new(1.0, edge_color),
        ],
        tiny_skia::SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return Ok(());
    };

    if let Some(rect) = tiny_skia::Rect::from_xywh(
        bounds.x as f32,
        bounds.y as f32,
        bounds.width as f32,
        bounds.height as f32,
    ) {
        let mut paint = tiny_skia::Paint {
            shader,
            anti_alias: true,
            ..Default::default()
        };
        paint.blend_mode = tiny_skia::BlendMode::Screen;
        dst.fill_rect(rect, &paint, Transform::identity(), None);
    }

    Ok(())
}

fn composite_centered_text(dst: &mut Pixmap, raster: &RasterizedText, bounds: RenderRect) {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return;
    }

    let Some(mut text_pixmap) = Pixmap::new(raster.width, raster.height) else {
        return;
    };

    for (dst_px, src_px) in text_pixmap
        .pixels_mut()
        .iter_mut()
        .zip(raster.pixels.as_chunks::<4>().0)
    {
        let a = src_px[3];
        if a == 0 {
            continue;
        }
        let alpha = a as f32 / 255.0;
        let r = (src_px[0] as f32 * alpha).round() as u8;
        let g = (src_px[1] as f32 * alpha).round() as u8;
        let b = (src_px[2] as f32 * alpha).round() as u8;
        if let Some(premul) = PremultipliedColorU8::from_rgba(r, g, b, a) {
            *dst_px = premul;
        }
    }

    let offset_x = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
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
    fn exclusive_zone_scaling_1x_15x_2x() {
        // Default Plastik panel_height = 36.0
        assert_eq!(calculate_exclusive_zone(36.0, 1.0), 36);
        assert_eq!(calculate_exclusive_zone(36.0, 1.5), 54);
        assert_eq!(calculate_exclusive_zone(36.0, 2.0), 72);

        // Aero / Aqua panel_height = 40.0
        assert_eq!(calculate_exclusive_zone(40.0, 1.0), 40);
        assert_eq!(calculate_exclusive_zone(40.0, 1.5), 60);
        assert_eq!(calculate_exclusive_zone(40.0, 2.0), 80);

        let manifest = ThemeManifest::plastik_2026();
        let panel = KickerPanelState::new(manifest, 1.5, 1920);
        let cfg = panel.layer_config();
        assert_eq!(cfg.anchor, Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        assert_eq!(cfg.layer, Layer::Top);
        assert_eq!(cfg.exclusive_zone, 54);
        assert_eq!(cfg.logical_height, 36);
        assert_eq!(cfg.physical_height, 54);
    }

    #[test]
    fn offscreen_panel_rendering_all_four_theme_presets() {
        let themes_dir = workspace_themes_dir();
        let presets = [
            "plastik.toml",
            "liquid-glass.toml",
            "frutiger-aero.toml",
            "aqua-fruit-2000.toml",
        ];

        for preset_file in presets {
            let path = themes_dir.join(preset_file);
            assert!(
                path.exists(),
                "expected theme preset file at {}",
                path.display()
            );

            for scale in [1.0_f32, 1.5_f32] {
                let mut state = KickerPanelState::from_theme_path(&path, scale, 1280)
                    .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
                state.set_tasks(vec![
                    TaskbarItem {
                        window_id: 1,
                        app_id: "org.krystal.Files".to_string(),
                        title: "Home".to_string(),
                        focused: true,
                    },
                    TaskbarItem {
                        window_id: 2,
                        app_id: "org.krystal.Amarok".to_string(),
                        title: "Amarok".to_string(),
                        focused: false,
                    },
                ]);
                state.set_applets(vec![AppletSlotItem {
                    plugin_id: "org.krystal.weather".to_string(),
                    name: "Weather".to_string(),
                    icon: "weather-clear".to_string(),
                    slot: PluginSlot::KickerApplet,
                }]);
                state.set_tray_items(vec![TrayItem {
                    id: "nm-applet".to_string(),
                    title: "Network".to_string(),
                    status: TrayStatus::Active,
                }]);
                state.set_clock_text("14:35");

                let pixmap = state.render_offscreen().unwrap_or_else(|e| {
                    panic!(
                        "failed offscreen render for {} at {scale}x: {e}",
                        preset_file
                    )
                });

                let cfg = state.layer_config();
                let expected_w = (1280.0_f32 * scale).round() as u32;
                assert_eq!(pixmap.width(), expected_w);
                assert_eq!(pixmap.height(), cfg.physical_height);

                let has_visible_pixels = pixmap.pixels().iter().any(|px| px.alpha() > 0);
                assert!(
                    has_visible_pixels,
                    "rendered pixmap for {} at {scale}x had no visible pixels",
                    preset_file
                );
            }
        }
    }

    #[test]
    fn layout_slots_non_overlapping_and_hit_testing() {
        let manifest = ThemeManifest::plastik_2026();
        let state = KickerPanelState::new(manifest, 1.5, 1920);
        let ctx = state.render_context();
        let layout = state.compute_layout(&ctx);

        let ordered = [
            (SlotKind::KButton, layout.k_button),
            (SlotKind::Taskbar, layout.taskbar),
            (SlotKind::AppletDock, layout.applet_dock),
            (SlotKind::SystemTray, layout.system_tray),
            (SlotKind::Clock, layout.clock),
        ];

        for i in 0..ordered.len() {
            let (kind, rect) = ordered[i];
            assert!(rect.width > 0, "slot {kind:?} has zero width");
            assert!(rect.height > 0, "slot {kind:?} has zero height");
            assert!(rect.x >= 0);
            assert!(rect.x + rect.width as i32 <= layout.total_bounds.width as i32);

            let mid_x = rect.x + (rect.width as i32 / 2);
            let mid_y = rect.y + (rect.height as i32 / 2);
            assert_eq!(layout.slot_at(mid_x, mid_y), Some(kind));

            if i + 1 < ordered.len() {
                let (_, next_rect) = ordered[i + 1];
                assert!(
                    rect.x + rect.width as i32 <= next_rect.x,
                    "slot {kind:?} overlaps next slot"
                );
            }
        }
    }

    #[test]
    fn hover_interpolation_and_aero_glow_rendering() {
        let manifest = ThemeManifest::plastik_2026();
        let mut state = KickerPanelState::new(manifest, 1.0, 1280);
        state.set_tasks(vec![TaskbarItem {
            window_id: 1,
            app_id: "org.kde.konqueror".to_string(),
            title: "Konqueror".to_string(),
            focused: false,
        }]);

        assert!((state.hover_intensity() - 0.0).abs() < f32::EPSILON);
        assert!(state.pointer_x().is_none());
        assert!(!state.tick_hover(16.0));

        let ctx = state.render_context();
        let layout = state.compute_layout(&ctx);

        // Move pointer into KButton
        let kx = (layout.k_button.x + layout.k_button.width as i32 / 2) as f64;
        let ky = (layout.k_button.y + layout.k_button.height as i32 / 2) as f64;
        assert!(state.handle_pointer_motion(kx, ky));
        assert_eq!(state.hovered_slot(), Some(SlotKind::KButton));
        assert!(state.pointer_x().is_some());

        let baseline = state.render_offscreen().expect("render baseline");

        // Tick hover intensity upward smoothly
        assert!(state.tick_hover(16.0));
        let mid_intensity = state.hover_intensity();
        assert!(mid_intensity > 0.0 && mid_intensity < 1.0);

        for _ in 0..30 {
            state.tick_hover(16.0);
        }
        assert!((state.hover_intensity() - 1.0).abs() < 0.001);
        assert!(!state.tick_hover(16.0));

        let hovered_k = state.render_offscreen().expect("render hovered KButton");
        assert_ne!(baseline.data(), hovered_k.data());

        // Move pointer into Taskbar
        let tx = (layout.taskbar.x + 20) as f64;
        let ty = (layout.taskbar.y + layout.taskbar.height as i32 / 2) as f64;
        assert!(state.handle_pointer_motion(tx, ty));
        assert_eq!(state.hovered_slot(), Some(SlotKind::Taskbar));
        let hovered_task = state.render_offscreen().expect("render hovered taskbar");
        assert!(hovered_task.pixels().iter().any(|px| px.alpha() > 0));

        // Clear hover -> fades back to 0.0
        assert!(state.clear_hover());
        assert!(state.tick_hover(16.0));
        assert!(state.hover_intensity() < 1.0);
        for _ in 0..40 {
            state.tick_hover(16.0);
        }
        assert!((state.hover_intensity() - 0.0).abs() < f32::EPSILON);
        assert!(!state.tick_hover(16.0));
    }
}
