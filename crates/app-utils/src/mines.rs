//! Classic KMines (Minesweeper) micro-game for KDE 3.5.

use crate::game_ui::{
    KEYSYM_1, KEYSYM_2, KEYSYM_3, KEYSYM_R_LOWER, KEYSYM_R_UPPER, LogicalRect, SimpleRng,
    ThemePalette, color_to_rgba8, draw_centered_text, draw_themed_button, fill_circle, fill_rect,
    mix_colors, stroke_rect,
};
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind, draw_plastik_bevel,
};
use tiny_skia::{Color, Paint, PathBuilder, Pixmap, PixmapPaint, Transform};

/// Difficulty presets matching classic KMines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinesDifficulty {
    Easy,
    Medium,
    Hard,
}

impl MinesDifficulty {
    pub const fn dimensions(self) -> (usize, usize, usize) {
        match self {
            Self::Easy => (9, 9, 10),
            Self::Medium => (16, 16, 40),
            Self::Hard => (30, 16, 99),
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Easy => "Easy",
            Self::Medium => "Med",
            Self::Hard => "Hard",
        }
    }
}

/// Current state of a KMines round.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinesStatus {
    Ready,
    Playing,
    Won,
    Lost,
}

/// Single cell on the KMines board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MineCell {
    pub has_mine: bool,
    pub revealed: bool,
    pub flagged: bool,
    pub adjacent_mines: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarAction {
    Difficulty(MinesDifficulty),
    Reset,
}

/// Classic KMines application implementing [`WindowApp`].
pub struct MinesApp {
    difficulty: MinesDifficulty,
    cols: usize,
    rows: usize,
    total_mines: usize,
    cells: Vec<MineCell>,
    mines_placed: bool,
    status: MinesStatus,
    elapsed_ms: f32,
    rng: SimpleRng,
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered_cell: Option<(usize, usize)>,
    hovered_action: Option<ToolbarAction>,
    toolbar_regions: Vec<(LogicalRect, ToolbarAction)>,
    grid_origin: (f32, f32),
    cell_size: f32,
}

impl Default for MinesApp {
    fn default() -> Self {
        Self::new(MinesDifficulty::Easy)
    }
}

impl MinesApp {
    /// Creates a new KMines game with the given difficulty and default Plastik 2026 theme.
    pub fn new(difficulty: MinesDifficulty) -> Self {
        Self::with_manifest_and_seed(difficulty, ThemeManifest::plastik_2026(), None)
    }

    /// Creates a new KMines game with a custom [`ThemeManifest`].
    pub fn with_manifest(difficulty: MinesDifficulty, manifest: ThemeManifest) -> Self {
        Self::with_manifest_and_seed(difficulty, manifest, None)
    }

    /// Creates a new KMines game with a deterministic PRNG seed (useful for tests).
    pub fn new_with_seed(difficulty: MinesDifficulty, seed: u64) -> Self {
        Self::with_manifest_and_seed(difficulty, ThemeManifest::plastik_2026(), Some(seed))
    }

    fn with_manifest_and_seed(
        difficulty: MinesDifficulty,
        manifest: ThemeManifest,
        seed: Option<u64>,
    ) -> Self {
        let (cols, rows, total_mines) = difficulty.dimensions();
        let rng = seed
            .map(SimpleRng::with_seed)
            .unwrap_or_else(SimpleRng::from_system_time);
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);

        let mut app = Self {
            difficulty,
            cols,
            rows,
            total_mines,
            cells: vec![MineCell::default(); cols * rows],
            mines_placed: false,
            status: MinesStatus::Ready,
            elapsed_ms: 0.0,
            rng,
            manifest,
            renderer,
            text_engine,
            logical_width: 680,
            logical_height: 480,
            scale_factor: 1.0,
            hovered_cell: None,
            hovered_action: None,
            toolbar_regions: Vec::new(),
            grid_origin: (0.0, 0.0),
            cell_size: 24.0,
        };
        app.recompute_layout();
        app
    }

    /// Builds a deterministic board with explicit mine coordinates for unit tests.
    pub fn from_fixed_mines(cols: usize, rows: usize, mine_coords: &[(usize, usize)]) -> Self {
        let mut app = Self::new_with_seed(MinesDifficulty::Easy, 1);
        app.cols = cols.max(1);
        app.rows = rows.max(1);
        app.cells = vec![MineCell::default(); app.cols * app.rows];
        let mut count = 0;
        for &(c, r) in mine_coords {
            if c < app.cols && r < app.rows {
                let idx = r * app.cols + c;
                if !app.cells[idx].has_mine {
                    app.cells[idx].has_mine = true;
                    count += 1;
                }
            }
        }
        app.total_mines = count;
        app.mines_placed = true;
        app.status = MinesStatus::Playing;
        app.compute_adjacency();
        app.recompute_layout();
        app
    }

    pub fn difficulty(&self) -> MinesDifficulty {
        self.difficulty
    }

    pub fn cols(&self) -> usize {
        self.cols
    }

    pub fn rows(&self) -> usize {
        self.rows
    }

    pub fn total_mines(&self) -> usize {
        self.total_mines
    }

    pub fn status(&self) -> MinesStatus {
        self.status
    }

    pub fn elapsed_seconds(&self) -> u32 {
        (self.elapsed_ms / 1000.0).floor() as u32
    }

    pub fn cell(&self, col: usize, row: usize) -> Option<&MineCell> {
        if col < self.cols && row < self.rows {
            Some(&self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    /// Remaining mines (`total_mines - flagged_count`), which may become negative if over-flagged.
    pub fn mines_remaining(&self) -> i32 {
        let flagged = self.cells.iter().filter(|c| c.flagged).count() as i32;
        self.total_mines as i32 - flagged
    }

    /// Switches difficulty and resets the board.
    pub fn set_difficulty(&mut self, difficulty: MinesDifficulty) {
        self.difficulty = difficulty;
        let (cols, rows, mines) = difficulty.dimensions();
        self.cols = cols;
        self.rows = rows;
        self.total_mines = mines;
        self.reset();
    }

    /// Resets the board for a new game.
    pub fn reset(&mut self) {
        self.cells = vec![MineCell::default(); self.cols * self.rows];
        self.mines_placed = false;
        self.status = MinesStatus::Ready;
        self.elapsed_ms = 0.0;
        self.hovered_cell = None;
        self.recompute_layout();
    }

    /// Reveals `(col, row)` with flood-fill on zero-adjacent cells. Returns `true` if board changed.
    pub fn reveal(&mut self, col: usize, row: usize) -> bool {
        if col >= self.cols
            || row >= self.rows
            || matches!(self.status, MinesStatus::Won | MinesStatus::Lost)
        {
            return false;
        }

        if !self.mines_placed {
            self.place_mines_avoiding(col, row);
            self.mines_placed = true;
            self.status = MinesStatus::Playing;
        }

        let idx = row * self.cols + col;
        let cell = self.cells[idx];
        if cell.flagged {
            return false;
        }

        // Classic chord reveal when clicking an already-revealed numbered cell.
        if cell.revealed {
            if cell.adjacent_mines == 0 {
                return false;
            }
            let flagged_neighbors = self
                .neighbors(col, row)
                .into_iter()
                .filter(|&(nc, nr)| self.cells[nr * self.cols + nc].flagged)
                .count();
            if flagged_neighbors != cell.adjacent_mines as usize {
                return false;
            }
            let mut changed = false;
            for (nc, nr) in self.neighbors(col, row) {
                let n_idx = nr * self.cols + nc;
                if !self.cells[n_idx].revealed && !self.cells[n_idx].flagged {
                    changed |= self.reveal_flood(nc, nr);
                }
            }
            self.check_win_condition();
            return changed;
        }

        let changed = self.reveal_flood(col, row);
        self.check_win_condition();
        changed
    }

    /// Toggles a flag on an unrevealed cell. Returns `true` if board changed.
    pub fn toggle_flag(&mut self, col: usize, row: usize) -> bool {
        if col >= self.cols
            || row >= self.rows
            || matches!(self.status, MinesStatus::Won | MinesStatus::Lost)
        {
            return false;
        }
        let idx = row * self.cols + col;
        if self.cells[idx].revealed {
            return false;
        }
        self.cells[idx].flagged = !self.cells[idx].flagged;
        true
    }

    fn reveal_flood(&mut self, start_col: usize, start_row: usize) -> bool {
        let start_idx = start_row * self.cols + start_col;
        if self.cells[start_idx].revealed || self.cells[start_idx].flagged {
            return false;
        }

        if self.cells[start_idx].has_mine {
            self.cells[start_idx].revealed = true;
            self.status = MinesStatus::Lost;
            for cell in &mut self.cells {
                if cell.has_mine {
                    cell.revealed = true;
                }
            }
            return true;
        }

        let mut stack = vec![(start_col, start_row)];
        while let Some((c, r)) = stack.pop() {
            let idx = r * self.cols + c;
            if self.cells[idx].revealed || self.cells[idx].flagged || self.cells[idx].has_mine {
                continue;
            }
            self.cells[idx].revealed = true;
            if self.cells[idx].adjacent_mines == 0 {
                for (nc, nr) in self.neighbors(c, r) {
                    let n_idx = nr * self.cols + nc;
                    if !self.cells[n_idx].revealed && !self.cells[n_idx].flagged {
                        stack.push((nc, nr));
                    }
                }
            }
        }
        true
    }

    fn check_win_condition(&mut self) {
        if self.status == MinesStatus::Lost {
            return;
        }
        let unrevealed_safe = self
            .cells
            .iter()
            .any(|c| !c.has_mine && !c.revealed);
        if !unrevealed_safe {
            self.status = MinesStatus::Won;
            for cell in &mut self.cells {
                if cell.has_mine {
                    cell.flagged = true;
                }
            }
        }
    }

    fn place_mines_avoiding(&mut self, safe_col: usize, safe_row: usize) {
        let mut candidates: Vec<usize> = (0..self.cells.len())
            .filter(|&idx| {
                let c = idx % self.cols;
                let r = idx / self.cols;
                c.abs_diff(safe_col) > 1 || r.abs_diff(safe_row) > 1
            })
            .collect();

        if candidates.len() < self.total_mines {
            let safe_idx = safe_row * self.cols + safe_col;
            candidates = (0..self.cells.len())
                .filter(|&idx| idx != safe_idx)
                .collect();
        }

        self.rng.shuffle(&mut candidates);
        for &idx in candidates.iter().take(self.total_mines) {
            self.cells[idx].has_mine = true;
        }
        self.compute_adjacency();
    }

    fn compute_adjacency(&mut self) {
        for r in 0..self.rows {
            for c in 0..self.cols {
                let idx = r * self.cols + c;
                if self.cells[idx].has_mine {
                    self.cells[idx].adjacent_mines = 0;
                    continue;
                }
                let count = self
                    .neighbors(c, r)
                    .into_iter()
                    .filter(|&(nc, nr)| self.cells[nr * self.cols + nc].has_mine)
                    .count();
                self.cells[idx].adjacent_mines = count as u8;
            }
        }
    }

    fn neighbors(&self, col: usize, row: usize) -> Vec<(usize, usize)> {
        let mut out = Vec::with_capacity(8);
        let r_start = row.saturating_sub(1);
        let r_end = (row + 1).min(self.rows - 1);
        let c_start = col.saturating_sub(1);
        let c_end = (col + 1).min(self.cols - 1);
        for nr in r_start..=r_end {
            for nc in c_start..=c_end {
                if nc != col || nr != row {
                    out.push((nc, nr));
                }
            }
        }
        out
    }

    fn recompute_layout(&mut self) {
        let pad = self.manifest.metrics.padding.max(8.0);
        let top_bar_h = 44.0;
        let avail_w = (self.logical_width as f32 - pad * 2.0).max(40.0);
        let avail_h = (self.logical_height as f32 - pad * 3.0 - top_bar_h).max(40.0);

        let cell_w = avail_w / self.cols as f32;
        let cell_h = avail_h / self.rows as f32;
        self.cell_size = cell_w.min(cell_h).clamp(12.0, 36.0).floor();

        let board_w = self.cell_size * self.cols as f32;
        let board_h = self.cell_size * self.rows as f32;
        let ox = ((self.logical_width as f32 - board_w) * 0.5).max(pad);
        let oy = top_bar_h + pad + ((avail_h - board_h) * 0.5).max(0.0);
        self.grid_origin = (ox, oy);

        self.toolbar_regions.clear();
        let mut x = pad;
        let y = pad;
        let btn_h = 28.0;
        for diff in [
            MinesDifficulty::Easy,
            MinesDifficulty::Medium,
            MinesDifficulty::Hard,
        ] {
            let btn_w = 50.0;
            self.toolbar_regions.push((
                LogicalRect::new(x, y, btn_w, btn_h),
                ToolbarAction::Difficulty(diff),
            ));
            x += btn_w + 6.0;
        }
        let reset_w = 64.0;
        let reset_x = ((self.logical_width as f32 - reset_w) * 0.5).max(x + 8.0);
        self.toolbar_regions.push((
            LogicalRect::new(reset_x, y, reset_w, btn_h),
            ToolbarAction::Reset,
        ));
    }

    fn cell_at_logical(&self, px: f64, py: f64) -> Option<(usize, usize)> {
        let x = px as f32 - self.grid_origin.0;
        let y = py as f32 - self.grid_origin.1;
        if x < 0.0 || y < 0.0 {
            return None;
        }
        let col = (x / self.cell_size) as usize;
        let row = (y / self.cell_size) as usize;
        if col < self.cols && row < self.rows {
            Some((col, row))
        } else {
            None
        }
    }

    fn number_color(palette: &ThemePalette, n: u8) -> Color {
        match n {
            1 => palette.accent,
            2 => palette.status_success,
            3 => palette.status_danger,
            4 => palette.titlebar_active,
            5 => mix_colors(palette.status_danger, palette.text, 0.35),
            6 => mix_colors(palette.accent, palette.status_success, 0.5),
            7 => palette.text,
            _ => palette.text_muted,
        }
    }

    fn draw_flag(canvas: &mut Pixmap, palette: &ThemePalette, rect: RenderRect, scale: f32) {
        let cx = rect.x as f32 + rect.width as f32 * 0.5;
        let cy = rect.y as f32 + rect.height as f32 * 0.5;
        let s = (rect.width.min(rect.height) as f32) * 0.32;

        // Pole
        fill_rect(
            canvas,
            cx - s * 0.25,
            cy - s * 0.75,
            (2.0 * scale).max(1.5),
            s * 1.45,
            palette.text,
        );
        // Base
        fill_rect(
            canvas,
            cx - s * 0.6,
            cy + s * 0.55,
            s * 1.2,
            (2.2 * scale).max(1.5),
            palette.text,
        );
        // Triangle pennant
        let mut pb = PathBuilder::new();
        pb.move_to(cx - s * 0.15, cy - s * 0.75);
        pb.line_to(cx + s * 0.75, cy - s * 0.3);
        pb.line_to(cx - s * 0.15, cy + s * 0.15);
        pb.close();
        if let Some(path) = pb.finish() {
            let mut paint = Paint::default();
            paint.set_color(palette.status_danger);
            paint.anti_alias = true;
            canvas.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn draw_mine(canvas: &mut Pixmap, palette: &ThemePalette, rect: RenderRect, scale: f32) {
        let cx = rect.x as f32 + rect.width as f32 * 0.5;
        let cy = rect.y as f32 + rect.height as f32 * 0.5;
        let r = (rect.width.min(rect.height) as f32) * 0.26;
        let spike_w = (2.0 * scale).max(1.5);
        fill_rect(
            canvas,
            cx - r * 1.35,
            cy - spike_w * 0.5,
            r * 2.7,
            spike_w,
            palette.text,
        );
        fill_rect(
            canvas,
            cx - spike_w * 0.5,
            cy - r * 1.35,
            spike_w,
            r * 2.7,
            palette.text,
        );
        fill_circle(canvas, cx, cy, r, palette.text);
        fill_circle(
            canvas,
            cx - r * 0.28,
            cy - r * 0.28,
            (r * 0.25).max(1.0),
            palette.highlight,
        );
    }
}

impl WindowApp for MinesApp {
    fn title(&self) -> &str {
        "KMines — KDE 3.5"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> Result<Pixmap, ThemeError> {
        let s = ctx.scale_factor;
        let palette = ThemePalette::from_manifest(&self.manifest)?;
        let bg_rect = RenderRect {
            x: 0,
            y: 0,
            width: ctx.physical_width,
            height: ctx.physical_height,
        };
        let mut canvas = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::WindowFrame { active: true },
            bg_rect,
        )?;

        // Toolbar buttons
        let regions = self.toolbar_regions.clone();
        for (rect, action) in regions {
            let hovered = self.hovered_action == Some(action);
            let (label, active) = match action {
                ToolbarAction::Difficulty(d) => (d.label(), self.difficulty == d),
                ToolbarAction::Reset => (
                    match self.status {
                        MinesStatus::Won => "Won!",
                        MinesStatus::Lost => "Boom",
                        _ => "New",
                    },
                    false,
                ),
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

        // HUD counters on right side of toolbar
        let pad = self.manifest.metrics.padding.max(8.0);
        let hud_text = format!(
            "Mines: {:03}   Time: {:03}s",
            self.mines_remaining(),
            self.elapsed_seconds()
        );
        let hud_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.95);
        let hud_raster = self.text_engine.rasterize_text_with_style(
            &hud_text,
            &hud_style,
            s,
            color_to_rgba8(palette.text),
        );
        let hud_x = (ctx.physical_width as i32
            - hud_raster.width as i32
            - (pad * s).round() as i32)
            .max(0);
        let hud_y = ((pad + 6.0) * s).round() as i32;
        crate::game_ui::blit_rgba_clipped(
            &mut canvas,
            &hud_raster.pixels,
            hud_raster.width,
            hud_raster.height,
            hud_x,
            hud_y,
        );

        // Board frame
        let board_phys = LogicalRect::new(
            self.grid_origin.0 - 2.0,
            self.grid_origin.1 - 2.0,
            self.cell_size * self.cols as f32 + 4.0,
            self.cell_size * self.rows as f32 + 4.0,
        )
        .to_physical(s);
        let frame_px = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::Panel,
            board_phys,
        )?;
        canvas.draw_pixmap(
            board_phys.x,
            board_phys.y,
            frame_px.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let num_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.95);

        for row in 0..self.rows {
            for col in 0..self.cols {
                let cell = self.cells[row * self.cols + col];
                let cell_rect = LogicalRect::new(
                    self.grid_origin.0 + col as f32 * self.cell_size,
                    self.grid_origin.1 + row as f32 * self.cell_size,
                    self.cell_size,
                    self.cell_size,
                )
                .to_physical(s);

                if !cell.revealed {
                    let is_hovered = self.hovered_cell == Some((col, row));
                    let mut tile_pm = Pixmap::new(cell_rect.width, cell_rect.height).ok_or_else(
                        || ThemeError::Render("failed to allocate mines tile pixmap".to_string()),
                    )?;
                    draw_plastik_bevel(
                        &mut tile_pm,
                        RenderRect {
                            x: 0,
                            y: 0,
                            width: cell_rect.width,
                            height: cell_rect.height,
                        },
                        &self.manifest,
                        ctx,
                        false,
                    )?;
                    if is_hovered {
                        fill_rect(
                            &mut tile_pm,
                            0.0,
                            0.0,
                            cell_rect.width as f32,
                            cell_rect.height as f32,
                            crate::game_ui::with_alpha(palette.accent, 0.16),
                        );
                    }
                    canvas.draw_pixmap(
                        cell_rect.x,
                        cell_rect.y,
                        tile_pm.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                    if cell.flagged {
                        Self::draw_flag(&mut canvas, &palette, cell_rect, s);
                    }
                } else {
                    let bg = if cell.has_mine {
                        mix_colors(palette.surface, palette.status_danger, 0.45)
                    } else {
                        mix_colors(palette.surface, palette.shadow, 0.06)
                    };
                    fill_rect(
                        &mut canvas,
                        cell_rect.x as f32,
                        cell_rect.y as f32,
                        cell_rect.width as f32,
                        cell_rect.height as f32,
                        bg,
                    );
                    stroke_rect(
                        &mut canvas,
                        cell_rect.x as f32,
                        cell_rect.y as f32,
                        cell_rect.width as f32,
                        cell_rect.height as f32,
                        (1.0 * s).max(1.0),
                        mix_colors(palette.border, palette.surface, 0.4),
                    );
                    if cell.has_mine {
                        Self::draw_mine(&mut canvas, &palette, cell_rect, s);
                    } else if cell.adjacent_mines > 0 {
                        let label = cell.adjacent_mines.to_string();
                        let col_rgba = color_to_rgba8(Self::number_color(&palette, cell.adjacent_mines));
                        draw_centered_text(
                            &mut canvas,
                            &mut self.text_engine,
                            &label,
                            &num_style,
                            s,
                            col_rgba,
                            cell_rect,
                        );
                    }
                }
            }
        }

        Ok(canvas)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                let next_cell = self.cell_at_logical(event.x, event.y);
                let next_action = self
                    .toolbar_regions
                    .iter()
                    .find(|(r, _)| r.contains(event.x, event.y))
                    .map(|(_, a)| *a);
                let changed = next_cell != self.hovered_cell || next_action != self.hovered_action;
                self.hovered_cell = next_cell;
                self.hovered_action = next_action;
                changed
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered_cell.is_some() || self.hovered_action.is_some();
                self.hovered_cell = None;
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
                if let Some((col, row)) = self.cell_at_logical(event.x, event.y) {
                    return self.reveal(col, row);
                }
                false
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Right,
            } => {
                if let Some((col, row)) = self.cell_at_logical(event.x, event.y) {
                    return self.toggle_flag(col, row);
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
                self.set_difficulty(MinesDifficulty::Easy);
                true
            }
            KEYSYM_2 => {
                self.set_difficulty(MinesDifficulty::Medium);
                true
            }
            KEYSYM_3 => {
                self.set_difficulty(MinesDifficulty::Hard);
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
        if self.status != MinesStatus::Playing || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        let prev_sec = self.elapsed_seconds();
        self.elapsed_ms += dt_ms;
        self.elapsed_seconds() != prev_sec
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    #[test]
    fn difficulty_dimensions_match_classic_kmines() {
        assert_eq!(MinesDifficulty::Easy.dimensions(), (9, 9, 10));
        assert_eq!(MinesDifficulty::Medium.dimensions(), (16, 16, 40));
        assert_eq!(MinesDifficulty::Hard.dimensions(), (30, 16, 99));
    }

    #[test]
    fn first_click_is_always_safe_and_starts_playing() {
        let mut app = MinesApp::new_with_seed(MinesDifficulty::Easy, 42);
        assert_eq!(app.status(), MinesStatus::Ready);
        assert!(app.reveal(4, 4));
        assert_ne!(app.status(), MinesStatus::Lost);
        assert!(!app.cell(4, 4).expect("cell").has_mine);
        assert!(app.cell(4, 4).expect("cell").revealed);
    }

    #[test]
    fn flood_fill_and_win_detection() {
        // 4x4 board with a single mine at (3, 3)
        let mut app = MinesApp::from_fixed_mines(4, 4, &[(3, 3)]);
        assert!(app.reveal(0, 0));
        assert_eq!(app.status(), MinesStatus::Won);
        assert!(app.cell(3, 3).expect("mine cell").flagged);
        assert_eq!(app.mines_remaining(), 0);
    }

    #[test]
    fn right_click_flag_updates_mine_counter_and_blocks_reveal() {
        let mut app = MinesApp::from_fixed_mines(4, 4, &[(3, 3), (2, 3)]);
        assert_eq!(app.mines_remaining(), 2);
        assert!(app.toggle_flag(3, 3));
        assert_eq!(app.mines_remaining(), 1);
        assert!(!app.reveal(3, 3));
        assert_eq!(app.status(), MinesStatus::Playing);

        assert!(app.toggle_flag(3, 3));
        assert_eq!(app.mines_remaining(), 2);
        assert!(app.reveal(3, 3));
        assert_eq!(app.status(), MinesStatus::Lost);
    }

    #[test]
    fn tick_advances_timer_only_while_playing() {
        let mut app = MinesApp::new_with_seed(MinesDifficulty::Easy, 7);
        assert!(!app.tick(1000.0));
        assert_eq!(app.elapsed_seconds(), 0);

        app.reveal(0, 0);
        if app.status() == MinesStatus::Playing {
            assert!(!app.tick(500.0));
            assert_eq!(app.elapsed_seconds(), 0);
            assert!(app.tick(600.0));
            assert_eq!(app.elapsed_seconds(), 1);
        }
    }

    #[test]
    fn headless_render_1x_and_15x() {
        let mut app = MinesApp::new_with_seed(MinesDifficulty::Medium, 99);
        app.reveal(3, 3);
        app.toggle_flag(0, 0);

        let pm_1x = WindowHost::render_once_headless(&mut app, 680, 480, 1.0)
            .expect("render mines 1.0x");
        assert_eq!(pm_1x.width(), 680);
        assert_eq!(pm_1x.height(), 480);

        let pm_15x = WindowHost::render_once_headless(&mut app, 680, 480, 1.5)
            .expect("render mines 1.5x");
        assert_eq!(pm_15x.width(), 1020);
        assert_eq!(pm_15x.height(), 720);
    }
}
