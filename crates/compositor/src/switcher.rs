//! `Alt+Tab` / `Alt+Shift+Tab` visual window switcher for `kde35-rs`.
//!
//! Tracks open windows, maintains the active selection index with wrap-around
//! cycling, computes `FractionalScale` / `RenderContext`-scaled glass card
//! geometry, and renders an offscreen premultiplied-RGBA8 overlay using
//! [`theme_engine::VectorThemeRenderer`], [`theme_engine::TextEngine`], and
//! [`theme_engine::IconCache`] Crystal SVG icons.

use theme_engine::vector::parse_hex_color;
use theme_engine::{
    IconCache, RenderContext, RenderRect, ScaledMetrics, SemanticSurface, TextEngine, ThemeError,
    ThemeManifest, VectorThemeRenderer,
};

use crate::ssd::FractionalScale;

/// Logical card dimensions (in 1.0x logical pixels) before `FractionalScale` scaling.
const LOGICAL_CARD_WIDTH: f32 = 180.0;
const LOGICAL_CARD_HEIGHT: f32 = 144.0;
const MAX_CARDS_PER_ROW: usize = 6;

/// Metadata for a window entry displayed in the `Alt+Tab` switcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherWindowEntry {
    pub window_id: u64,
    pub app_id: String,
    pub title: String,
}

impl SwitcherWindowEntry {
    /// Creates a new [`SwitcherWindowEntry`].
    pub fn new(window_id: u64, app_id: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            window_id,
            app_id: app_id.into(),
            title: title.into(),
        }
    }

    fn icon_lookup_id(&self) -> &str {
        let trimmed = self.app_id.trim();
        if trimmed.is_empty() {
            "application-x-executable"
        } else {
            trimmed
        }
    }
}

/// Physical-pixel bounding boxes for a single window card in the switcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitcherCardLayout {
    pub window_id: u64,
    pub card_rect: RenderRect,
    pub icon_rect: RenderRect,
    pub title_rect: RenderRect,
    pub app_id_rect: RenderRect,
    pub selected: bool,
}

/// Physical-pixel layout of the switcher container and all window cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherLayout {
    pub container_rect: RenderRect,
    pub cards: Vec<SwitcherCardLayout>,
}

/// Offscreen rendered `Alt+Tab` switcher overlay (premultiplied RGBA8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitcherFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub layout: SwitcherLayout,
}

/// Visual `Alt+Tab` / `Alt+Shift+Tab` window switcher state & offscreen renderer.
pub struct WindowSwitcher {
    manifest: ThemeManifest,
    vector_renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    active: bool,
    windows: Vec<SwitcherWindowEntry>,
    selected_index: usize,
}

impl WindowSwitcher {
    /// Creates a new `WindowSwitcher` using the provided [`ThemeManifest`].
    pub fn new(manifest: ThemeManifest) -> Self {
        let text_engine = TextEngine::from_manifest(&manifest);
        let vector_renderer = VectorThemeRenderer::new(manifest.clone());
        Self {
            manifest,
            vector_renderer,
            text_engine,
            active: false,
            windows: Vec::new(),
            selected_index: 0,
        }
    }

    /// Creates a new `WindowSwitcher` with a pre-populated [`IconCache`].
    pub fn with_icon_cache(manifest: ThemeManifest, icon_cache: IconCache) -> Self {
        let text_engine = TextEngine::from_manifest(&manifest);
        let vector_renderer = VectorThemeRenderer::with_icon_cache(manifest.clone(), icon_cache);
        Self {
            manifest,
            vector_renderer,
            text_engine,
            active: false,
            windows: Vec::new(),
            selected_index: 0,
        }
    }

    /// Replaces the active [`ThemeManifest`] and refreshes vector/text engines.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.vector_renderer = VectorThemeRenderer::new(manifest.clone());
        self.text_engine = TextEngine::from_manifest(&manifest);
        self.manifest = manifest;
    }

    /// Returns the active [`ThemeManifest`].
    #[must_use]
    pub const fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns `true` when the switcher overlay is currently active.
    #[must_use]
    pub const fn is_active(&self) -> bool {
        self.active
    }

    /// Returns the tracked open windows in switcher order.
    #[must_use]
    pub fn windows(&self) -> &[SwitcherWindowEntry] {
        &self.windows
    }

    /// Returns the currently highlighted window index.
    #[must_use]
    pub const fn selected_index(&self) -> usize {
        self.selected_index
    }

    /// Returns the currently highlighted window entry, if any.
    #[must_use]
    pub fn selected_window(&self) -> Option<&SwitcherWindowEntry> {
        self.windows.get(self.selected_index)
    }

    /// Opens (or cycles) the switcher for `windows`.
    ///
    /// When `windows` is non-empty, `active` becomes `true` and the initial
    /// selection advances by one step (`Alt+Tab` when `reverse == false`,
    /// `Alt+Shift+Tab` when `reverse == true`) if more than one window is open.
    pub fn open_with_windows(&mut self, windows: Vec<SwitcherWindowEntry>, reverse: bool) {
        self.windows = windows;
        if self.windows.is_empty() {
            self.active = false;
            self.selected_index = 0;
            return;
        }
        self.active = true;
        self.selected_index = if self.windows.len() == 1 {
            0
        } else if reverse {
            self.windows.len() - 1
        } else {
            1
        };
    }

    /// Advances selection forward (`Alt+Tab`) with wrap-around.
    pub fn step_next(&mut self) {
        if self.windows.is_empty() {
            self.selected_index = 0;
            self.active = false;
            return;
        }
        self.active = true;
        self.selected_index = (self.selected_index + 1) % self.windows.len();
    }

    /// Advances selection backward (`Alt+Shift+Tab`) with wrap-around.
    pub fn step_prev(&mut self) {
        if self.windows.is_empty() {
            self.selected_index = 0;
            self.active = false;
            return;
        }
        self.active = true;
        self.selected_index = (self.selected_index + self.windows.len() - 1) % self.windows.len();
    }

    /// Commits the current selection (e.g. when `Alt` is released), closing the switcher
    /// and returning the selected `window_id`.
    pub fn commit(&mut self) -> Option<u64> {
        let selected = self.selected_window().map(|w| w.window_id);
        self.active = false;
        selected
    }

    /// Cancels the switcher without focusing a new window.
    pub fn cancel(&mut self) {
        self.active = false;
    }

    /// Computes physical-pixel card layout using a [`FractionalScale`] and viewport size.
    #[must_use]
    pub fn compute_layout_with_scale(
        &self,
        physical_width: u32,
        physical_height: u32,
        scale: FractionalScale,
    ) -> SwitcherLayout {
        let ctx = scale.to_render_context(physical_width, physical_height);
        self.compute_layout(&ctx)
    }

    /// Computes physical-pixel card layout using a [`RenderContext`].
    #[must_use]
    pub fn compute_layout(&self, ctx: &RenderContext) -> SwitcherLayout {
        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let pad = metrics.padding.round().max(4.0) as u32;
        let outer_pad = pad.saturating_mul(2);

        if self.windows.is_empty() || ctx.physical_width == 0 || ctx.physical_height == 0 {
            return SwitcherLayout {
                container_rect: RenderRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
                cards: Vec::new(),
            };
        }

        let count = self.windows.len();
        let cols = count.min(MAX_CARDS_PER_ROW) as u32;
        let rows = count.div_ceil(MAX_CARDS_PER_ROW) as u32;

        let desired_card_w = ctx.scale_px_rounded(LOGICAL_CARD_WIDTH).max(64);
        let desired_card_h = ctx.scale_px_rounded(LOGICAL_CARD_HEIGHT).max(56);

        let max_container_w = ctx.physical_width.saturating_sub(outer_pad * 2).max(1);
        let max_container_h = ctx.physical_height.saturating_sub(outer_pad * 2).max(1);

        let total_gaps_x = pad.saturating_mul(cols.saturating_sub(1));
        let card_w = desired_card_w
            .min(
                max_container_w
                    .saturating_sub(outer_pad * 2 + total_gaps_x)
                    / cols.max(1),
            )
            .max(32);

        let total_gaps_y = pad.saturating_mul(rows.saturating_sub(1));
        let card_h = desired_card_h
            .min(
                max_container_h
                    .saturating_sub(outer_pad * 2 + total_gaps_y)
                    / rows.max(1),
            )
            .max(32);

        let container_w = (cols * card_w + total_gaps_x + outer_pad * 2).min(ctx.physical_width);
        let container_h = (rows * card_h + total_gaps_y + outer_pad * 2).min(ctx.physical_height);

        let container_x = ((ctx.physical_width.saturating_sub(container_w)) / 2) as i32;
        let container_y = ((ctx.physical_height.saturating_sub(container_h)) / 2) as i32;

        let icon_px = (metrics.icon_large.round().max(16.0) as u32)
            .min(card_w.saturating_sub(pad * 2).max(16))
            .min(card_h / 2);
        let text_line_h = (metrics.base_font_px * 1.4).round().max(12.0) as u32;

        let mut cards = Vec::with_capacity(count);
        for (idx, win) in self.windows.iter().enumerate() {
            let row = (idx / MAX_CARDS_PER_ROW) as u32;
            let col = (idx % MAX_CARDS_PER_ROW) as u32;

            let row_count = if (row as usize + 1) * MAX_CARDS_PER_ROW > count {
                (count % MAX_CARDS_PER_ROW).max(1) as u32
            } else {
                cols
            };
            let row_w = row_count * card_w + pad.saturating_mul(row_count.saturating_sub(1));
            let row_start_x =
                container_x + ((container_w.saturating_sub(row_w)) / 2) as i32;

            let card_x = row_start_x + (col * (card_w + pad)) as i32;
            let card_y = container_y + outer_pad as i32 + (row * (card_h + pad)) as i32;

            let icon_x = card_x + ((card_w.saturating_sub(icon_px)) / 2) as i32;
            let icon_y = card_y + pad as i32;

            let label_w = card_w.saturating_sub(pad * 2).max(1);
            let title_y = icon_y + icon_px as i32 + (pad as i32 / 2).max(2);
            let app_id_y = title_y + text_line_h as i32 + 2;

            cards.push(SwitcherCardLayout {
                window_id: win.window_id,
                card_rect: RenderRect {
                    x: card_x,
                    y: card_y,
                    width: card_w,
                    height: card_h,
                },
                icon_rect: RenderRect {
                    x: icon_x,
                    y: icon_y,
                    width: icon_px,
                    height: icon_px,
                },
                title_rect: RenderRect {
                    x: card_x + pad as i32,
                    y: title_y,
                    width: label_w,
                    height: text_line_h,
                },
                app_id_rect: RenderRect {
                    x: card_x + pad as i32,
                    y: app_id_y,
                    width: label_w,
                    height: text_line_h,
                },
                selected: idx == self.selected_index,
            });
        }

        SwitcherLayout {
            container_rect: RenderRect {
                x: container_x,
                y: container_y,
                width: container_w,
                height: container_h,
            },
            cards,
        }
    }

    /// Renders the `Alt+Tab` switcher overlay into an offscreen premultiplied-RGBA8 buffer
    /// scaled by `FractionalScale`.
    pub fn render_offscreen(
        &mut self,
        physical_width: u32,
        physical_height: u32,
        scale: FractionalScale,
    ) -> Result<SwitcherFrame, ThemeError> {
        let ctx = scale.to_render_context(physical_width, physical_height);
        self.render_offscreen_with_context(&ctx)
    }

    /// Renders the `Alt+Tab` switcher overlay into an offscreen premultiplied-RGBA8 buffer
    /// using an explicit [`RenderContext`].
    pub fn render_offscreen_with_context(
        &mut self,
        ctx: &RenderContext,
    ) -> Result<SwitcherFrame, ThemeError> {
        if ctx.physical_width == 0 || ctx.physical_height == 0 {
            return Err(ThemeError::InvalidContext(
                "switcher physical dimensions must be non-zero".to_string(),
            ));
        }

        let layout = self.compute_layout(ctx);
        let mut pixels = vec![0u8; (ctx.physical_width * ctx.physical_height * 4) as usize];

        if layout.cards.is_empty() {
            return Ok(SwitcherFrame {
                width: ctx.physical_width,
                height: ctx.physical_height,
                pixels,
                layout,
            });
        }

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let text_rgba = color_to_straight_rgba8(&self.manifest.colors.text)?;
        let surface_rgba = color_to_straight_rgba8(&self.manifest.colors.surface)?;
        let muted_rgba = blend_straight_rgba(text_rgba, surface_rgba, 0.35);
        let accent_premul = color_to_premul_rgba8(&self.manifest.colors.accent)?;
        let highlight_premul = color_to_premul_rgba8(&self.manifest.colors.highlight)?;

        // 1. Translucent glass container backdrop (`SemanticSurface::Panel`).
        let container_ctx = RenderContext::new(
            ctx.scale_factor,
            layout.container_rect.width,
            layout.container_rect.height,
        );
        let container_pix = self.vector_renderer.render_surface_to_pixmap(
            &container_ctx,
            SemanticSurface::Panel,
            RenderRect {
                x: 0,
                y: 0,
                width: layout.container_rect.width,
                height: layout.container_rect.height,
            },
        )?;
        composite_premul_onto_premul(
            &mut pixels,
            ctx.physical_width,
            ctx.physical_height,
            container_pix.data(),
            container_pix.width(),
            container_pix.height(),
            layout.container_rect.x,
            layout.container_rect.y,
        );

        let icon_logical = self
            .manifest
            .metrics
            .icon_sizes
            .large
            .round()
            .max(16.0) as u32;
        let border_px = metrics.border_width.round().max(2.0) as u32;

        // 2. Individual glass/card tiles with Crystal SVG icon + window title/app_id.
        for (card, entry) in layout.cards.iter().zip(self.windows.iter()) {
            let card_ctx = RenderContext::new(
                ctx.scale_factor,
                card.card_rect.width,
                card.card_rect.height,
            );
            let card_surface = if card.selected {
                SemanticSurface::Panel
            } else {
                SemanticSurface::Card
            };
            let card_pix = self.vector_renderer.render_surface_to_pixmap(
                &card_ctx,
                card_surface,
                RenderRect {
                    x: 0,
                    y: 0,
                    width: card.card_rect.width,
                    height: card.card_rect.height,
                },
            )?;
            composite_premul_onto_premul(
                &mut pixels,
                ctx.physical_width,
                ctx.physical_height,
                card_pix.data(),
                card_pix.width(),
                card_pix.height(),
                card.card_rect.x,
                card.card_rect.y,
            );

            if card.selected {
                stroke_premul_rect_border(
                    &mut pixels,
                    ctx.physical_width,
                    ctx.physical_height,
                    card.card_rect,
                    accent_premul,
                    border_px,
                );
                // Subtle top highlight strip from theme `highlight` token.
                let strip_rect = RenderRect {
                    x: card.card_rect.x + border_px as i32,
                    y: card.card_rect.y + border_px as i32,
                    width: card.card_rect.width.saturating_sub(border_px * 2),
                    height: border_px.max(2),
                };
                fill_premul_rect_tinted(
                    &mut pixels,
                    ctx.physical_width,
                    ctx.physical_height,
                    strip_rect,
                    highlight_premul,
                    0.55,
                );
            }

            if let Ok(mut cache) = self.vector_renderer.icon_cache().lock()
                && let Ok(icon_pix) =
                    cache.get_or_load_icon(entry.icon_lookup_id(), icon_logical, ctx.scale_factor)
            {
                let draw_x = card.icon_rect.x
                    + ((card.icon_rect.width as i32 - icon_pix.width() as i32) / 2);
                let draw_y = card.icon_rect.y
                    + ((card.icon_rect.height as i32 - icon_pix.height() as i32) / 2);
                composite_premul_onto_premul(
                    &mut pixels,
                    ctx.physical_width,
                    ctx.physical_height,
                    icon_pix.data(),
                    icon_pix.width(),
                    icon_pix.height(),
                    draw_x,
                    draw_y,
                );
            }

            let title_raster = self.text_engine.rasterize_text(
                &entry.title,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_centered_text(
                &mut pixels,
                ctx.physical_width,
                ctx.physical_height,
                &title_raster.pixels,
                title_raster.width,
                title_raster.height,
                card.title_rect,
            );

            let app_raster = self.text_engine.rasterize_text(
                &entry.app_id,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                muted_rgba,
            );
            composite_centered_text(
                &mut pixels,
                ctx.physical_width,
                ctx.physical_height,
                &app_raster.pixels,
                app_raster.width,
                app_raster.height,
                card.app_id_rect,
            );
        }

        Ok(SwitcherFrame {
            width: ctx.physical_width,
            height: ctx.physical_height,
            pixels,
            layout,
        })
    }
}

fn blend_straight_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    [
        (a[0] as f32 * inv + b[0] as f32 * t).round() as u8,
        (a[1] as f32 * inv + b[1] as f32 * t).round() as u8,
        (a[2] as f32 * inv + b[2] as f32 * t).round() as u8,
        a[3],
    ]
}

fn color_to_straight_rgba8(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    Ok([
        (c.red() * 255.0).round() as u8,
        (c.green() * 255.0).round() as u8,
        (c.blue() * 255.0).round() as u8,
        (c.alpha() * 255.0).round() as u8,
    ])
}

fn color_to_premul_rgba8(hex: &str) -> Result<[u8; 4], ThemeError> {
    let c = parse_hex_color(hex)?;
    let a = c.alpha();
    Ok([
        (c.red() * a * 255.0).round() as u8,
        (c.green() * a * 255.0).round() as u8,
        (c.blue() * a * 255.0).round() as u8,
        (a * 255.0).round() as u8,
    ])
}

#[allow(clippy::too_many_arguments)]
fn composite_premul_onto_premul(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    for sy in 0..src_h {
        let dy = dst_y + sy as i32;
        if dy < 0 || dy >= dst_h as i32 {
            continue;
        }
        for sx in 0..src_w {
            let dx = dst_x + sx as i32;
            if dx < 0 || dx >= dst_w as i32 {
                continue;
            }
            let si = ((sy * src_w + sx) * 4) as usize;
            let sa = src[si + 3];
            if sa == 0 {
                continue;
            }
            let di = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
            let inv_sa = 255 - sa as u16;
            for ch in 0..4 {
                let blended = src[si + ch] as u16 + ((dst[di + ch] as u16 * inv_sa + 127) / 255);
                dst[di + ch] = blended.min(255) as u8;
            }
        }
    }
}

fn composite_centered_text(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    src_straight: &[u8],
    src_w: u32,
    src_h: u32,
    bounds: RenderRect,
) {
    if src_w == 0 || src_h == 0 || bounds.width == 0 || bounds.height == 0 {
        return;
    }
    let start_x = bounds.x + ((bounds.width as i32 - src_w as i32) / 2).max(0);
    let start_y = bounds.y + ((bounds.height as i32 - src_h as i32) / 2).max(0);
    let max_x = bounds.x + bounds.width as i32;
    let max_y = bounds.y + bounds.height as i32;

    for sy in 0..src_h {
        let dy = start_y + sy as i32;
        if dy < bounds.y || dy >= max_y || dy < 0 || dy >= dst_h as i32 {
            continue;
        }
        for sx in 0..src_w {
            let dx = start_x + sx as i32;
            if dx < bounds.x || dx >= max_x || dx < 0 || dx >= dst_w as i32 {
                continue;
            }
            let si = ((sy * src_w + sx) * 4) as usize;
            let sa = src_straight[si + 3] as u16;
            if sa == 0 {
                continue;
            }
            let di = ((dy as u32 * dst_w + dx as u32) * 4) as usize;
            let inv_sa = 255 - sa;
            for ch in 0..3 {
                let src_pm = (src_straight[si + ch] as u16 * sa + 127) / 255;
                let blended = src_pm + ((dst[di + ch] as u16 * inv_sa + 127) / 255);
                dst[di + ch] = blended.min(255) as u8;
            }
            let blended_a = sa + ((dst[di + 3] as u16 * inv_sa + 127) / 255);
            dst[di + 3] = blended_a.min(255) as u8;
        }
    }
}

fn stroke_premul_rect_border(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    rect: RenderRect,
    color: [u8; 4],
    thickness: u32,
) {
    if rect.width == 0 || rect.height == 0 || thickness == 0 {
        return;
    }
    let t = thickness.min(rect.width / 2).min(rect.height / 2).max(1);
    let edges = [
        RenderRect {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: t,
        },
        RenderRect {
            x: rect.x,
            y: rect.y + rect.height as i32 - t as i32,
            width: rect.width,
            height: t,
        },
        RenderRect {
            x: rect.x,
            y: rect.y,
            width: t,
            height: rect.height,
        },
        RenderRect {
            x: rect.x + rect.width as i32 - t as i32,
            y: rect.y,
            width: t,
            height: rect.height,
        },
    ];
    for edge in edges {
        fill_premul_rect_tinted(dst, dst_w, dst_h, edge, color, 1.0);
    }
}

fn fill_premul_rect_tinted(
    dst: &mut [u8],
    dst_w: u32,
    dst_h: u32,
    rect: RenderRect,
    color: [u8; 4],
    alpha_mul: f32,
) {
    let mul = alpha_mul.clamp(0.0, 1.0);
    let src_px = [
        ((color[0] as f32) * mul).round() as u8,
        ((color[1] as f32) * mul).round() as u8,
        ((color[2] as f32) * mul).round() as u8,
        ((color[3] as f32) * mul).round() as u8,
    ];
    let sa = src_px[3] as u16;
    if sa == 0 {
        return;
    }
    let inv_sa = 255 - sa;
    let x0 = rect.x.max(0) as u32;
    let y0 = rect.y.max(0) as u32;
    let x1 = (rect.x + rect.width as i32).max(0).min(dst_w as i32) as u32;
    let y1 = (rect.y + rect.height as i32).max(0).min(dst_h as i32) as u32;

    for y in y0..y1 {
        for x in x0..x1 {
            let di = ((y * dst_w + x) * 4) as usize;
            for ch in 0..4 {
                let blended = src_px[ch] as u16 + ((dst[di + ch] as u16 * inv_sa + 127) / 255);
                dst[di + ch] = blended.min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_windows() -> Vec<SwitcherWindowEntry> {
        vec![
            SwitcherWindowEntry::new(101, "org.kde.konqueror", "Home - Konqueror"),
            SwitcherWindowEntry::new(102, "org.kde.amarok", "Amarok"),
            SwitcherWindowEntry::new(103, "org.kde.kate", "lib.rs - Kate"),
        ]
    }

    #[test]
    fn alt_tab_and_alt_shift_tab_cycling_wraps_around() {
        let mut switcher = WindowSwitcher::new(ThemeManifest::plastik_2026());
        assert!(!switcher.is_active());
        assert!(switcher.selected_window().is_none());

        switcher.open_with_windows(sample_windows(), false);
        assert!(switcher.is_active());
        assert_eq!(switcher.selected_index(), 1);
        assert_eq!(switcher.selected_window().map(|w| w.window_id), Some(102));

        switcher.step_next();
        assert_eq!(switcher.selected_index(), 2);
        assert_eq!(switcher.selected_window().map(|w| w.window_id), Some(103));

        // Wrap forward: 2 -> 0
        switcher.step_next();
        assert_eq!(switcher.selected_index(), 0);
        assert_eq!(switcher.selected_window().map(|w| w.window_id), Some(101));

        // Wrap backward (Alt+Shift+Tab): 0 -> 2
        switcher.step_prev();
        assert_eq!(switcher.selected_index(), 2);
        assert_eq!(switcher.selected_window().map(|w| w.window_id), Some(103));

        // Commit returns selected window_id and closes switcher
        assert_eq!(switcher.commit(), Some(103));
        assert!(!switcher.is_active());

        // Opening in reverse selects last window immediately
        switcher.open_with_windows(sample_windows(), true);
        assert!(switcher.is_active());
        assert_eq!(switcher.selected_index(), 2);
        switcher.cancel();
        assert!(!switcher.is_active());
    }

    #[test]
    fn offscreen_render_scales_cleanly_at_1x_and_15x() {
        let mut switcher = WindowSwitcher::new(ThemeManifest::plastik_2026());
        switcher.open_with_windows(sample_windows(), false);

        let frame_1x = switcher
            .render_offscreen(1280, 720, FractionalScale::from_f32(1.0))
            .expect("1.0x switcher render should succeed");
        assert_eq!(frame_1x.width, 1280);
        assert_eq!(frame_1x.height, 720);
        assert_eq!(frame_1x.layout.cards.len(), 3);
        assert!(frame_1x.pixels.iter().any(|&b| b > 0));

        let frame_15x = switcher
            .render_offscreen(1920, 1080, FractionalScale::from_f32(1.5))
            .expect("1.5x switcher render should succeed");
        assert_eq!(frame_15x.width, 1920);
        assert_eq!(frame_15x.height, 1080);
        assert_eq!(frame_15x.layout.cards.len(), 3);
        assert!(frame_15x.pixels.iter().any(|&b| b > 0));

        // Card dimensions at 1.5x should be larger than at 1.0x
        assert!(
            frame_15x.layout.cards[0].card_rect.width > frame_1x.layout.cards[0].card_rect.width
        );
        assert!(
            frame_15x.layout.cards[0].card_rect.height > frame_1x.layout.cards[0].card_rect.height
        );
        assert!(frame_15x.layout.cards[1].selected);
        assert!(!frame_15x.layout.cards[0].selected);
    }
}
