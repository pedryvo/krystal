//! Classic 4x4 / 6x4 Memory Card Matching micro-game for KDE 3.5 using Crystal SVG icons.

use crate::game_ui::{
    KEYSYM_1, KEYSYM_2, KEYSYM_R_LOWER, KEYSYM_R_UPPER, LogicalRect, SimpleRng, ThemePalette,
    blit_rgba_clipped, color_to_rgba8, draw_centered_text, draw_themed_button, fill_rect,
    mix_colors, stroke_rect,
};
use std::path::Path;
use std::sync::Arc;
use theme_engine::{
    IconCache, RenderContext, RenderRect, SemanticSurface, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind, draw_plastik_bevel,
};
use tiny_skia::{Pixmap, PixmapPaint, Transform};

/// Grid size presets for MemoryApp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryDifficulty {
    Grid4x4,
    Grid6x4,
}

impl MemoryDifficulty {
    pub const fn dimensions(self) -> (usize, usize) {
        match self {
            Self::Grid4x4 => (4, 4),
            Self::Grid6x4 => (6, 4),
        }
    }

    pub const fn total_pairs(self) -> usize {
        let (c, r) = self.dimensions();
        (c * r) / 2
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Grid4x4 => "4x4",
            Self::Grid6x4 => "6x4",
        }
    }
}

/// 12 Crystal SVG icon IDs (matches `assets/manifest.json` `crystal_svg.essential_aliases`).
pub const CRYSTAL_CARD_ICONS: [(&str, &str); 12] = [
    (
        "folder",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M6 16h20l6 6h26a4 4 0 0 1 4 4v24a4 4 0 0 1-4 4H6a4 4 0 0 1-4-4V20a4 4 0 0 1 4-4z" fill="#4A90D9" stroke="#1F4E79" stroke-width="2.5"/><path d="M4 24h56v24a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V24z" fill="#7AC0F8"/></svg>"##,
    ),
    (
        "kmenu",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="26" fill="#2B6CB0" stroke="#1A365D" stroke-width="3"/><path d="M22 18v28M22 32l16-14M22 32l18 14" stroke="#FFFFFF" stroke-width="5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "audio",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M24 44V16l26-6v28" fill="none" stroke="#2D3748" stroke-width="4" stroke-linejoin="round"/><circle cx="18" cy="46" r="8" fill="#48BB78" stroke="#22543D" stroke-width="2.5"/><circle cx="44" cy="40" r="8" fill="#48BB78" stroke="#22543D" stroke-width="2.5"/></svg>"##,
    ),
    (
        "terminal",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="6" y="10" width="52" height="44" rx="6" fill="#1A202C" stroke="#4A5568" stroke-width="3"/><path d="M16 24l10 8-10 8M30 40h16" fill="none" stroke="#68D391" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "browser",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="25" fill="#63B3ED" stroke="#2B6CB0" stroke-width="3"/><ellipse cx="32" cy="32" rx="12" ry="25" fill="none" stroke="#EBF8FF" stroke-width="2.5"/><path d="M8 26h48M8 38h48" stroke="#EBF8FF" stroke-width="2.5"/></svg>"##,
    ),
    (
        "clock",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="25" fill="#EDF2F7" stroke="#4A5568" stroke-width="3"/><path d="M32 16v16l11 7" fill="none" stroke="#C53030" stroke-width="4" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "settings",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><circle cx="32" cy="32" r="18" fill="#A0AEC0" stroke="#2D3748" stroke-width="4" stroke-dasharray="7 5"/><circle cx="32" cy="32" r="8" fill="#EDF2F7" stroke="#2D3748" stroke-width="2.5"/></svg>"##,
    ),
    (
        "trash_empty",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M18 18h28l-3 36H21z" fill="#CBD5E0" stroke="#4A5568" stroke-width="2.5"/><path d="M14 16h36M26 10h12v6H26z" fill="none" stroke="#4A5568" stroke-width="3" stroke-linecap="round"/><path d="M26 26v20M32 26v20M38 26v20" stroke="#718096" stroke-width="2.5" stroke-linecap="round"/></svg>"##,
    ),
    (
        "file_generic",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M14 6h24l12 12v40H14z" fill="#F7FAFC" stroke="#4A5568" stroke-width="2.5"/><path d="M38 6v12h12z" fill="#CBD5E0"/><path d="M20 28h24M20 36h24M20 44h16" stroke="#4299E1" stroke-width="3" stroke-linecap="round"/></svg>"##,
    ),
    (
        "display",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="6" y="10" width="52" height="34" rx="4" fill="#3182CE" stroke="#2C5282" stroke-width="3"/><path d="M24 52h16M32 44v8" stroke="#4A5568" stroke-width="4" stroke-linecap="round"/></svg>"##,
    ),
    (
        "sysguard",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="8" y="10" width="48" height="44" rx="5" fill="#1A202C" stroke="#4A5568" stroke-width="3"/><path d="M12 36h10l6-14 8 22 6-12h10" fill="none" stroke="#F56565" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    ),
    (
        "file_open",
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><path d="M8 14h20l6 6h22v10H8z" fill="#ECC94B" stroke="#975A16" stroke-width="2.5"/><path d="M6 26h48l-4 24H10z" fill="#F6E05E" stroke="#975A16" stroke-width="2.5"/></svg>"##,
    ),
];

/// Single card in the Memory game.
#[derive(Debug, Clone)]
pub struct MemoryCard {
    pub pair_id: usize,
    pub icon_id: &'static str,
    pub face_up: bool,
    pub matched: bool,
    /// Visual flip progress in `0.0..=1.0` (`0.0` = face down, `1.0` = face up).
    pub flip_progress: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarAction {
    Difficulty(MemoryDifficulty),
    Reset,
}

/// Classic 4x4 / 6x4 Memory Card Matching application implementing [`WindowApp`].
pub struct MemoryApp {
    difficulty: MemoryDifficulty,
    cols: usize,
    rows: usize,
    cards: Vec<MemoryCard>,
    selected_indices: Vec<usize>,
    mismatch_timer_ms: Option<f32>,
    moves: u32,
    matched_pairs: usize,
    elapsed_ms: f32,
    won: bool,
    rng: SimpleRng,
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered_card: Option<usize>,
    hovered_action: Option<ToolbarAction>,
    toolbar_regions: Vec<(LogicalRect, ToolbarAction)>,
    card_rects: Vec<LogicalRect>,
}

impl Default for MemoryApp {
    fn default() -> Self {
        Self::new(MemoryDifficulty::Grid4x4)
    }
}

impl MemoryApp {
    /// Creates a new Memory game with the given grid preset and default Plastik 2026 theme.
    pub fn new(difficulty: MemoryDifficulty) -> Self {
        Self::create(difficulty, ThemeManifest::plastik_2026(), None)
    }

    /// Creates a new Memory game with a custom [`ThemeManifest`].
    pub fn with_manifest(difficulty: MemoryDifficulty, manifest: ThemeManifest) -> Self {
        Self::create(difficulty, manifest, None)
    }

    /// Creates a deterministic Memory game with a fixed seed (useful for unit tests).
    pub fn new_with_seed(difficulty: MemoryDifficulty, seed: u64) -> Self {
        Self::create(difficulty, ThemeManifest::plastik_2026(), Some(seed))
    }

    fn create(difficulty: MemoryDifficulty, manifest: ThemeManifest, seed: Option<u64>) -> Self {
        let icon_cache =
            IconCache::from_workspace_root(Path::new(".")).unwrap_or_else(|_| IconCache::new());
        let renderer = VectorThemeRenderer::with_icon_cache(manifest.clone(), icon_cache);
        let text_engine = TextEngine::from_manifest(&manifest);
        let rng = seed
            .map(SimpleRng::with_seed)
            .unwrap_or_else(SimpleRng::from_system_time);
        let (cols, rows) = difficulty.dimensions();

        let mut app = Self {
            difficulty,
            cols,
            rows,
            cards: Vec::new(),
            selected_indices: Vec::with_capacity(2),
            mismatch_timer_ms: None,
            moves: 0,
            matched_pairs: 0,
            elapsed_ms: 0.0,
            won: false,
            rng,
            manifest,
            renderer,
            text_engine,
            logical_width: 620,
            logical_height: 500,
            scale_factor: 1.0,
            hovered_card: None,
            hovered_action: None,
            toolbar_regions: Vec::new(),
            card_rects: Vec::new(),
        };
        app.reset();
        app
    }

    pub fn difficulty(&self) -> MemoryDifficulty {
        self.difficulty
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn cards(&self) -> &[MemoryCard] {
        &self.cards
    }

    pub fn moves(&self) -> u32 {
        self.moves
    }

    pub fn matched_pairs(&self) -> usize {
        self.matched_pairs
    }

    pub fn total_pairs(&self) -> usize {
        self.difficulty.total_pairs()
    }

    pub fn is_won(&self) -> bool {
        self.won
    }

    pub fn elapsed_seconds(&self) -> u32 {
        (self.elapsed_ms / 1000.0).floor() as u32
    }

    /// Switches grid preset and deals a fresh board.
    pub fn set_difficulty(&mut self, difficulty: MemoryDifficulty) {
        self.difficulty = difficulty;
        let (cols, rows) = difficulty.dimensions();
        self.cols = cols;
        self.rows = rows;
        self.reset();
    }

    /// Deals a fresh shuffled board.
    pub fn reset(&mut self) {
        let pairs = self.difficulty.total_pairs();
        let mut deck = Vec::with_capacity(pairs * 2);
        for pair_id in 0..pairs {
            let (icon_id, _) = CRYSTAL_CARD_ICONS[pair_id % CRYSTAL_CARD_ICONS.len()];
            for _ in 0..2 {
                deck.push(MemoryCard {
                    pair_id,
                    icon_id,
                    face_up: false,
                    matched: false,
                    flip_progress: 0.0,
                });
            }
        }
        self.rng.shuffle(&mut deck);
        self.cards = deck;
        self.selected_indices.clear();
        self.mismatch_timer_ms = None;
        self.moves = 0;
        self.matched_pairs = 0;
        self.elapsed_ms = 0.0;
        self.won = false;
        self.hovered_card = None;
        self.recompute_layout();
    }

    /// Flips the card at `index` face-up if eligible. Returns `true` if state changed.
    pub fn flip_card(&mut self, index: usize) -> bool {
        if self.won || self.mismatch_timer_ms.is_some() || index >= self.cards.len() {
            return false;
        }
        if self.cards[index].face_up || self.cards[index].matched {
            return false;
        }
        if self.selected_indices.len() >= 2 {
            return false;
        }

        self.cards[index].face_up = true;
        self.selected_indices.push(index);

        if self.selected_indices.len() == 2 {
            self.moves += 1;
            let a = self.selected_indices[0];
            let b = self.selected_indices[1];
            if self.cards[a].pair_id == self.cards[b].pair_id {
                self.cards[a].matched = true;
                self.cards[b].matched = true;
                self.selected_indices.clear();
                self.matched_pairs += 1;
                if self.matched_pairs == self.total_pairs() {
                    self.won = true;
                }
            } else {
                self.mismatch_timer_ms = Some(750.0);
            }
        }
        true
    }

    fn load_crystal_icon(
        &self,
        icon_id: &str,
        logical_size: u32,
        scale_factor: f32,
    ) -> Result<Arc<Pixmap>, ThemeError> {
        let mut cache = self
            .renderer
            .icon_cache()
            .lock()
            .map_err(|e| ThemeError::Render(format!("icon cache lock poisoned: {e}")))?;

        // Use Crystal SVG fallback vector data if not already rasterized from `reference/`.
        if let Some((_, svg_str)) = CRYSTAL_CARD_ICONS.iter().find(|(id, _)| *id == icon_id) {
            return cache.get_or_rasterize_svg(
                icon_id,
                svg_str.as_bytes(),
                logical_size,
                scale_factor,
            );
        }
        cache.get_or_load_icon(icon_id, logical_size, scale_factor)
    }

    fn recompute_layout(&mut self) {
        let pad = self.manifest.metrics.padding.max(10.0);
        let top_bar_h = 44.0;
        let gap = 10.0;

        self.toolbar_regions.clear();
        let mut x = pad;
        let y = pad;
        let btn_h = 28.0;
        for diff in [MemoryDifficulty::Grid4x4, MemoryDifficulty::Grid6x4] {
            let btn_w = 52.0;
            self.toolbar_regions.push((
                LogicalRect::new(x, y, btn_w, btn_h),
                ToolbarAction::Difficulty(diff),
            ));
            x += btn_w + 6.0;
        }
        self.toolbar_regions.push((
            LogicalRect::new(x + 4.0, y, 64.0, btn_h),
            ToolbarAction::Reset,
        ));

        let avail_w =
            (self.logical_width as f32 - pad * 2.0 - gap * (self.cols as f32 - 1.0)).max(60.0);
        let avail_h =
            (self.logical_height as f32 - pad * 2.0 - top_bar_h - gap * (self.rows as f32 - 1.0))
                .max(60.0);
        let card_size = (avail_w / self.cols as f32)
            .min(avail_h / self.rows as f32)
            .clamp(32.0, 108.0)
            .floor();

        let grid_w = card_size * self.cols as f32 + gap * (self.cols as f32 - 1.0);
        let grid_h = card_size * self.rows as f32 + gap * (self.rows as f32 - 1.0);
        let ox = ((self.logical_width as f32 - grid_w) * 0.5).max(pad);
        let oy = top_bar_h + pad + ((avail_h - grid_h) * 0.5).max(0.0);

        self.card_rects.clear();
        for r in 0..self.rows {
            for c in 0..self.cols {
                self.card_rects.push(LogicalRect::new(
                    ox + c as f32 * (card_size + gap),
                    oy + r as f32 * (card_size + gap),
                    card_size,
                    card_size,
                ));
            }
        }
    }
}

impl WindowApp for MemoryApp {
    fn title(&self) -> &str {
        "KMemory — KDE 3.5"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let s = ctx.scale_factor;
        let palette = ThemePalette::from_manifest(&self.manifest)?;
        let mut canvas = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::WindowFrame { active: true },
            RenderRect {
                x: 0,
                y: 0,
                width: ctx.physical_width,
                height: ctx.physical_height,
            },
        )?;

        let regions = self.toolbar_regions.clone();
        for (rect, action) in regions {
            let hovered = self.hovered_action == Some(action);
            let (label, active) = match action {
                ToolbarAction::Difficulty(d) => (d.label(), self.difficulty == d),
                ToolbarAction::Reset => (if self.won { "Won!" } else { "New" }, false),
            };
            draw_themed_button(
                &mut canvas,
                &self.renderer,
                &mut self.text_engine,
                &self.manifest,
                ctx,
                rect,
                label,
                active,
                hovered,
            )?;
        }

        // HUD text
        let pad = self.manifest.metrics.padding.max(10.0);
        let hud = format!(
            "Moves: {}   Pairs: {}/{}   Time: {}s",
            self.moves,
            self.matched_pairs,
            self.total_pairs(),
            self.elapsed_seconds()
        );
        let hud_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.92);
        let hud_raster = self.text_engine.rasterize_text_with_style(
            &hud,
            &hud_style,
            s,
            color_to_rgba8(palette.text),
        );
        let hud_x =
            (ctx.physical_width as i32 - hud_raster.width as i32 - (pad * s).round() as i32).max(0);
        let hud_y = ((pad + 6.0) * s).round() as i32;
        blit_rgba_clipped(
            &mut canvas,
            &hud_raster.pixels,
            hud_raster.width,
            hud_raster.height,
            hud_x,
            hud_y,
        );

        let back_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.2);
        for (idx, card) in self.cards.iter().enumerate() {
            let Some(rect) = self.card_rects.get(idx).copied() else {
                continue;
            };
            let phys = rect.to_physical(s);
            let flip_scale = (card.flip_progress * std::f32::consts::PI)
                .cos()
                .abs()
                .max(0.12);
            let draw_w = ((phys.width as f32) * flip_scale).round().max(4.0) as u32;
            let draw_x = phys.x + ((phys.width as i32 - draw_w as i32) / 2);

            let mut card_pm = Pixmap::new(draw_w, phys.height).ok_or_else(|| {
                ThemeError::Render("failed to allocate memory card pixmap".to_string())
            })?;

            let show_face = card.flip_progress >= 0.5;
            if show_face {
                let bg = if card.matched {
                    mix_colors(palette.surface, palette.status_success, 0.16)
                } else {
                    palette.surface
                };
                fill_rect(
                    &mut card_pm,
                    0.0,
                    0.0,
                    draw_w as f32,
                    phys.height as f32,
                    bg,
                );
                let border_col = if card.matched {
                    palette.status_success
                } else {
                    palette.accent
                };
                stroke_rect(
                    &mut card_pm,
                    0.0,
                    0.0,
                    draw_w as f32,
                    phys.height as f32,
                    (2.0 * s).max(1.5),
                    border_col,
                );

                // Draw Crystal SVG icon centered inside the card face
                let logical_icon = ((rect.w * 0.62).round() as u32).clamp(16, 96);
                let icon_pm = self.load_crystal_icon(card.icon_id, logical_icon, s)?;
                let ix = (draw_w as i32 - icon_pm.width() as i32) / 2;
                let iy = (phys.height as i32 - icon_pm.height() as i32) / 2;
                card_pm.draw_pixmap(
                    ix,
                    iy,
                    (*icon_pm).as_ref(),
                    &PixmapPaint::default(),
                    Transform::from_scale(flip_scale, 1.0),
                    None,
                );
            } else {
                let hovered = self.hovered_card == Some(idx);
                draw_plastik_bevel(
                    &mut card_pm,
                    RenderRect {
                        x: 0,
                        y: 0,
                        width: draw_w,
                        height: phys.height,
                    },
                    &self.manifest,
                    ctx,
                    false,
                )?;
                let tint = if hovered {
                    crate::game_ui::with_alpha(palette.accent, 0.35)
                } else {
                    crate::game_ui::with_alpha(palette.titlebar_active, 0.65)
                };
                fill_rect(
                    &mut card_pm,
                    1.0,
                    1.0,
                    (draw_w as f32 - 2.0).max(1.0),
                    (phys.height as f32 - 2.0).max(1.0),
                    tint,
                );
                draw_centered_text(
                    &mut card_pm,
                    &mut self.text_engine,
                    "?",
                    &back_style,
                    s,
                    color_to_rgba8(palette.text_on_accent),
                    RenderRect {
                        x: 0,
                        y: 0,
                        width: draw_w,
                        height: phys.height,
                    },
                );
            }

            canvas.draw_pixmap(
                draw_x,
                phys.y,
                card_pm.as_ref(),
                &PixmapPaint::default(),
                Transform::identity(),
                None,
            );
        }

        Ok(canvas)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                let next_card = self
                    .card_rects
                    .iter()
                    .position(|r| r.contains(event.x, event.y));
                let next_action = self
                    .toolbar_regions
                    .iter()
                    .find(|(r, _)| r.contains(event.x, event.y))
                    .map(|(_, a)| *a);
                let changed = next_card != self.hovered_card || next_action != self.hovered_action;
                self.hovered_card = next_card;
                self.hovered_action = next_action;
                changed
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered_card.is_some() || self.hovered_action.is_some();
                self.hovered_card = None;
                self.hovered_action = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                if let Some((_, action)) = self
                    .toolbar_regions
                    .iter()
                    .find(|(r, _)| r.contains(event.x, event.y))
                    .copied()
                {
                    match action {
                        ToolbarAction::Difficulty(d) => self.set_difficulty(d),
                        ToolbarAction::Reset => self.reset(),
                    }
                    return true;
                }
                if let Some(idx) = self
                    .card_rects
                    .iter()
                    .position(|r| r.contains(event.x, event.y))
                {
                    return self.flip_card(idx);
                }
                false
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        match event.keysym {
            KEYSYM_R_LOWER | KEYSYM_R_UPPER => {
                self.reset();
                true
            }
            KEYSYM_1 => {
                self.set_difficulty(MemoryDifficulty::Grid4x4);
                true
            }
            KEYSYM_2 => {
                self.set_difficulty(MemoryDifficulty::Grid6x4);
                true
            }
            _ => false,
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        self.scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        self.recompute_layout();
    }

    fn tick(&mut self, dt_ms: f32) -> bool {
        if !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let mut changed = false;

        if !self.won && (self.moves > 0 || !self.selected_indices.is_empty()) {
            let prev_sec = self.elapsed_seconds();
            self.elapsed_ms += dt_ms;
            if self.elapsed_seconds() != prev_sec {
                changed = true;
            }
        }

        if let Some(rem) = self.mismatch_timer_ms {
            let next = rem - dt_ms;
            if next <= 0.0 {
                self.mismatch_timer_ms = None;
                for idx in self.selected_indices.drain(..) {
                    if let Some(card) = self.cards.get_mut(idx) {
                        card.face_up = false;
                    }
                }
                changed = true;
            } else {
                self.mismatch_timer_ms = Some(next);
            }
        }

        let step = (dt_ms / 180.0).clamp(0.0, 1.0);
        for card in &mut self.cards {
            let target = if card.face_up || card.matched {
                1.0
            } else {
                0.0
            };
            let diff = target - card.flip_progress;
            if diff.abs() > 0.001 {
                if diff.abs() <= step {
                    card.flip_progress = target;
                } else {
                    card.flip_progress += step * diff.signum();
                }
                changed = true;
            }
        }

        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    #[test]
    fn grid_presets_create_correct_pair_counts() {
        let app4 = MemoryApp::new_with_seed(MemoryDifficulty::Grid4x4, 10);
        assert_eq!(app4.cards().len(), 16);
        assert_eq!(app4.total_pairs(), 8);

        let app6 = MemoryApp::new_with_seed(MemoryDifficulty::Grid6x4, 10);
        assert_eq!(app6.cards().len(), 24);
        assert_eq!(app6.total_pairs(), 12);
    }

    #[test]
    fn match_detection_and_mismatch_flip_back() {
        let mut app = MemoryApp::new_with_seed(MemoryDifficulty::Grid4x4, 12);
        let pair0_a = 0;
        let target_pair = app.cards()[pair0_a].pair_id;
        let pair0_b = app
            .cards()
            .iter()
            .enumerate()
            .find(|&(i, c)| i != pair0_a && c.pair_id == target_pair)
            .map(|(i, _)| i)
            .expect("matching card");
        let mismatch_idx = app
            .cards()
            .iter()
            .enumerate()
            .find(|&(_, c)| c.pair_id != target_pair)
            .map(|(i, _)| i)
            .expect("mismatch card");

        // Mismatch test
        assert!(app.flip_card(pair0_a));
        assert!(app.flip_card(mismatch_idx));
        assert_eq!(app.moves(), 1);
        assert_eq!(app.matched_pairs(), 0);
        // Advance mismatch timer past 750ms
        assert!(app.tick(800.0));
        assert!(!app.cards()[pair0_a].face_up);
        assert!(!app.cards()[mismatch_idx].face_up);

        // Match test
        assert!(app.flip_card(pair0_a));
        assert!(app.flip_card(pair0_b));
        assert_eq!(app.moves(), 2);
        assert_eq!(app.matched_pairs(), 1);
        assert!(app.cards()[pair0_a].matched);
        assert!(app.cards()[pair0_b].matched);
    }

    #[test]
    fn flip_animation_progress_advances_via_tick() {
        let mut app = MemoryApp::new_with_seed(MemoryDifficulty::Grid4x4, 21);
        assert!(app.flip_card(0));
        assert_eq!(app.cards()[0].flip_progress, 0.0);
        assert!(app.tick(90.0));
        assert!(app.cards()[0].flip_progress > 0.0 && app.cards()[0].flip_progress < 1.0);
        assert!(app.tick(180.0));
        assert!((app.cards()[0].flip_progress - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn headless_render_1x_and_15x() {
        let mut app = MemoryApp::new_with_seed(MemoryDifficulty::Grid6x4, 77);
        app.flip_card(0);
        app.tick(200.0);

        let pm_1x =
            WindowHost::render_once_headless(&mut app, 620, 500, 1.0).expect("render memory 1.0x");
        assert_eq!(pm_1x.width(), 620);
        assert_eq!(pm_1x.height(), 500);

        let pm_15x =
            WindowHost::render_once_headless(&mut app, 620, 500, 1.5).expect("render memory 1.5x");
        assert_eq!(pm_15x.width(), 930);
        assert_eq!(pm_15x.height(), 750);
    }
}
