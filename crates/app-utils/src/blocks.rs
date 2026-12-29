//! Classic falling-blocks (Tetris) micro-game for KDE 3.5.

use crate::game_ui::{
    KEYSYM_DOWN, KEYSYM_LEFT, KEYSYM_P_LOWER, KEYSYM_P_UPPER, KEYSYM_R_LOWER, KEYSYM_R_UPPER,
    KEYSYM_RIGHT, KEYSYM_SPACE, KEYSYM_UP, KEYSYM_X_LOWER, KEYSYM_X_UPPER, KEYSYM_Z_LOWER,
    KEYSYM_Z_UPPER, LogicalRect, SimpleRng, ThemePalette, color_to_rgba8, draw_themed_button,
    fill_rect, mix_colors, stroke_rect, with_alpha,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use theme_engine::{
    RenderContext, RenderRect, SemanticSurface, TextEngine, TextStyle, ThemeError, ThemeManifest,
    VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState, WindowPointerButton,
    WindowPointerEvent, WindowPointerKind, draw_plastik_bevel,
};
use tiny_skia::{Color, Pixmap, PixmapPaint, Transform};

pub const BOARD_COLS: usize = 10;
pub const BOARD_ROWS: usize = 20;

/// Standard 7 tetrominoes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TetrominoKind {
    I,
    O,
    T,
    S,
    Z,
    J,
    L,
}

impl TetrominoKind {
    pub const ALL: [Self; 7] = [
        Self::I,
        Self::O,
        Self::T,
        Self::S,
        Self::Z,
        Self::J,
        Self::L,
    ];

    /// Returns the 4 `(dx, dy)` cell offsets for rotation `rot % 4` inside a 4x4 local box.
    pub const fn cells(self, rot: u8) -> [(i32, i32); 4] {
        let r = rot % 4;
        match (self, r) {
            (Self::I, 0) | (Self::I, 2) => [(0, 1), (1, 1), (2, 1), (3, 1)],
            (Self::I, _) => [(2, 0), (2, 1), (2, 2), (2, 3)],

            (Self::O, _) => [(1, 0), (2, 0), (1, 1), (2, 1)],

            (Self::T, 0) => [(1, 0), (0, 1), (1, 1), (2, 1)],
            (Self::T, 1) => [(1, 0), (1, 1), (2, 1), (1, 2)],
            (Self::T, 2) => [(0, 1), (1, 1), (2, 1), (1, 2)],
            (Self::T, _) => [(1, 0), (0, 1), (1, 1), (1, 2)],

            (Self::S, 0) | (Self::S, 2) => [(1, 0), (2, 0), (0, 1), (1, 1)],
            (Self::S, _) => [(1, 0), (1, 1), (2, 1), (2, 2)],

            (Self::Z, 0) | (Self::Z, 2) => [(0, 0), (1, 0), (1, 1), (2, 1)],
            (Self::Z, _) => [(2, 0), (1, 1), (2, 1), (1, 2)],

            (Self::J, 0) => [(0, 0), (0, 1), (1, 1), (2, 1)],
            (Self::J, 1) => [(1, 0), (2, 0), (1, 1), (1, 2)],
            (Self::J, 2) => [(0, 1), (1, 1), (2, 1), (2, 2)],
            (Self::J, _) => [(1, 0), (1, 1), (0, 2), (1, 2)],

            (Self::L, 0) => [(2, 0), (0, 1), (1, 1), (2, 1)],
            (Self::L, 1) => [(1, 0), (1, 1), (1, 2), (2, 2)],
            (Self::L, 2) => [(0, 1), (1, 1), (2, 1), (0, 2)],
            (Self::L, _) => [(0, 0), (1, 0), (1, 1), (1, 2)],
        }
    }

    pub fn color_from_palette(self, palette: &ThemePalette) -> Color {
        match self {
            Self::I => mix_colors(palette.accent, palette.highlight, 0.25),
            Self::O => palette.status_warning,
            Self::T => mix_colors(palette.titlebar_active, palette.status_danger, 0.45),
            Self::S => palette.status_success,
            Self::Z => palette.status_danger,
            Self::J => palette.titlebar_active,
            Self::L => mix_colors(palette.status_warning, palette.status_danger, 0.5),
        }
    }
}

/// Active falling piece state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivePiece {
    pub kind: TetrominoKind,
    pub x: i32,
    pub y: i32,
    pub rot: u8,
}

impl ActivePiece {
    pub fn world_cells(self) -> [(i32, i32); 4] {
        let local = self.kind.cells(self.rot);
        [
            (self.x + local[0].0, self.y + local[0].1),
            (self.x + local[1].0, self.y + local[1].1),
            (self.x + local[2].0, self.y + local[2].1),
            (self.x + local[3].0, self.y + local[3].1),
        ]
    }
}

/// Play state for BlocksApp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlocksStatus {
    Playing,
    Paused,
    GameOver,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct HighScoreRecord {
    high_score: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SidebarAction {
    PauseToggle,
    Reset,
}

/// Classic falling-blocks / Tetris game implementing [`WindowApp`] at 60 FPS.
pub struct BlocksApp {
    board: [[Option<TetrominoKind>; BOARD_COLS]; BOARD_ROWS],
    active: ActivePiece,
    next_kind: TetrominoKind,
    bag: Vec<TetrominoKind>,
    rng: SimpleRng,
    score: u64,
    high_score: u64,
    high_score_path: Option<PathBuf>,
    lines_cleared: u32,
    level: u32,
    status: BlocksStatus,
    drop_accum_ms: f32,
    frame_accum_ms: f32,
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    hovered_action: Option<SidebarAction>,
    sidebar_buttons: Vec<(LogicalRect, SidebarAction)>,
}

impl Default for BlocksApp {
    fn default() -> Self {
        Self::new()
    }
}

impl BlocksApp {
    /// Creates a new Blocks game with default Plastik 2026 theme and XDG high-score persistence.
    pub fn new() -> Self {
        Self::create(
            ThemeManifest::plastik_2026(),
            None,
            default_high_score_path(),
        )
    }

    /// Creates a new Blocks game with a custom [`ThemeManifest`].
    pub fn with_manifest(manifest: ThemeManifest) -> Self {
        Self::create(manifest, None, default_high_score_path())
    }

    /// Creates a deterministic Blocks game with a fixed seed and custom high-score file path.
    pub fn new_with_seed_and_path(seed: u64, high_score_path: Option<PathBuf>) -> Self {
        Self::create(ThemeManifest::plastik_2026(), Some(seed), high_score_path)
    }

    fn create(
        manifest: ThemeManifest,
        seed: Option<u64>,
        high_score_path: Option<PathBuf>,
    ) -> Self {
        let mut rng = seed
            .map(SimpleRng::with_seed)
            .unwrap_or_else(SimpleRng::from_system_time);
        let mut bag = Vec::new();
        refill_bag(&mut bag, &mut rng);
        let first_kind = bag.pop().unwrap_or(TetrominoKind::T);
        let next_kind = bag.pop().unwrap_or(TetrominoKind::I);
        let high_score = high_score_path
            .as_deref()
            .map(load_high_score)
            .unwrap_or(0);

        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);

        let mut app = Self {
            board: [[None; BOARD_COLS]; BOARD_ROWS],
            active: ActivePiece {
                kind: first_kind,
                x: 3,
                y: 0,
                rot: 0,
            },
            next_kind,
            bag,
            rng,
            score: 0,
            high_score,
            high_score_path,
            lines_cleared: 0,
            level: 1,
            status: BlocksStatus::Playing,
            drop_accum_ms: 0.0,
            frame_accum_ms: 0.0,
            manifest,
            renderer,
            text_engine,
            logical_width: 460,
            logical_height: 540,
            scale_factor: 1.0,
            hovered_action: None,
            sidebar_buttons: Vec::new(),
        };
        app.recompute_layout();
        app
    }

    pub fn score(&self) -> u64 {
        self.score
    }

    pub fn high_score(&self) -> u64 {
        self.high_score
    }

    pub fn level(&self) -> u32 {
        self.level
    }

    pub fn lines_cleared(&self) -> u32 {
        self.lines_cleared
    }

    pub fn status(&self) -> BlocksStatus {
        self.status
    }

    pub fn active_piece(&self) -> ActivePiece {
        self.active
    }

    pub fn board(&self) -> &[[Option<TetrominoKind>; BOARD_COLS]; BOARD_ROWS] {
        &self.board
    }

    /// Sets a board cell directly (for deterministic unit tests).
    #[cfg(test)]
    pub(crate) fn set_cell_for_test(&mut self, col: usize, row: usize, kind: Option<TetrominoKind>) {
        if col < BOARD_COLS && row < BOARD_ROWS {
            self.board[row][col] = kind;
        }
    }

    /// Sets the active piece directly (for deterministic unit tests).
    #[cfg(test)]
    pub(crate) fn set_active_for_test(&mut self, piece: ActivePiece) {
        self.active = piece;
    }

    pub fn drop_interval_ms(&self) -> f32 {
        let exp = (self.level.saturating_sub(1)) as i32;
        (800.0 * 0.85_f32.powi(exp)).max(60.0)
    }

    pub fn reset(&mut self) {
        self.board = [[None; BOARD_COLS]; BOARD_ROWS];
        self.bag.clear();
        refill_bag(&mut self.bag, &mut self.rng);
        let first = self.draw_from_bag();
        self.next_kind = self.draw_from_bag();
        self.active = ActivePiece {
            kind: first,
            x: 3,
            y: 0,
            rot: 0,
        };
        self.score = 0;
        self.lines_cleared = 0;
        self.level = 1;
        self.status = BlocksStatus::Playing;
        self.drop_accum_ms = 0.0;
        self.frame_accum_ms = 0.0;
    }

    pub fn toggle_pause(&mut self) {
        match self.status {
            BlocksStatus::Playing => self.status = BlocksStatus::Paused,
            BlocksStatus::Paused => self.status = BlocksStatus::Playing,
            BlocksStatus::GameOver => {}
        }
    }

    pub fn move_horizontal(&mut self, dx: i32) -> bool {
        if self.status != BlocksStatus::Playing {
            return false;
        }
        let candidate = ActivePiece {
            x: self.active.x + dx,
            ..self.active
        };
        if self.fits(candidate) {
            self.active = candidate;
            true
        } else {
            false
        }
    }

    pub fn rotate(&mut self, clockwise: bool) -> bool {
        if self.status != BlocksStatus::Playing {
            return false;
        }
        let next_rot = if clockwise {
            (self.active.rot + 1) % 4
        } else {
            (self.active.rot + 3) % 4
        };
        for kick_x in [0, -1, 1, -2, 2] {
            let candidate = ActivePiece {
                x: self.active.x + kick_x,
                rot: next_rot,
                ..self.active
            };
            if self.fits(candidate) {
                self.active = candidate;
                return true;
            }
        }
        false
    }

    pub fn soft_drop(&mut self) -> bool {
        if self.status != BlocksStatus::Playing {
            return false;
        }
        let candidate = ActivePiece {
            y: self.active.y + 1,
            ..self.active
        };
        if self.fits(candidate) {
            self.active = candidate;
            self.add_score(1);
            true
        } else {
            self.lock_active_and_spawn();
            true
        }
    }

    pub fn hard_drop(&mut self) -> bool {
        if self.status != BlocksStatus::Playing {
            return false;
        }
        let mut dropped = 0u64;
        loop {
            let candidate = ActivePiece {
                y: self.active.y + 1,
                ..self.active
            };
            if self.fits(candidate) {
                self.active = candidate;
                dropped += 1;
            } else {
                break;
            }
        }
        self.add_score(dropped * 2);
        self.lock_active_and_spawn();
        true
    }

    fn fits(&self, piece: ActivePiece) -> bool {
        for (cx, cy) in piece.world_cells() {
            if cx < 0 || cx >= BOARD_COLS as i32 || cy >= BOARD_ROWS as i32 {
                return false;
            }
            if cy >= 0 && self.board[cy as usize][cx as usize].is_some() {
                return false;
            }
        }
        true
    }

    fn ghost_piece(&self) -> ActivePiece {
        let mut ghost = self.active;
        loop {
            let next = ActivePiece {
                y: ghost.y + 1,
                ..ghost
            };
            if self.fits(next) {
                ghost = next;
            } else {
                return ghost;
            }
        }
    }

    fn lock_active_and_spawn(&mut self) {
        for (cx, cy) in self.active.world_cells() {
            if cy < 0 {
                self.status = BlocksStatus::GameOver;
                return;
            }
            if cx >= 0 && cx < BOARD_COLS as i32 && cy < BOARD_ROWS as i32 {
                self.board[cy as usize][cx as usize] = Some(self.active.kind);
            }
        }

        let cleared = self.clear_full_lines();
        if cleared > 0 {
            let line_points = match cleared {
                1 => 100,
                2 => 300,
                3 => 500,
                _ => 800,
            };
            self.add_score(line_points * self.level as u64);
            self.lines_cleared += cleared;
            self.level = 1 + (self.lines_cleared / 10);
        }

        let spawned = ActivePiece {
            kind: self.next_kind,
            x: 3,
            y: 0,
            rot: 0,
        };
        self.next_kind = self.draw_from_bag();
        if self.fits(spawned) {
            self.active = spawned;
        } else {
            self.active = spawned;
            self.status = BlocksStatus::GameOver;
        }
        self.drop_accum_ms = 0.0;
    }

    fn clear_full_lines(&mut self) -> u32 {
        let mut write_row = BOARD_ROWS;
        let mut cleared = 0u32;
        let mut next_board = [[None; BOARD_COLS]; BOARD_ROWS];

        for r in (0..BOARD_ROWS).rev() {
            if self.board[r].iter().all(Option::is_some) {
                cleared += 1;
            } else {
                write_row -= 1;
                next_board[write_row] = self.board[r];
            }
        }
        self.board = next_board;
        cleared
    }

    fn add_score(&mut self, pts: u64) {
        self.score = self.score.saturating_add(pts);
        if self.score > self.high_score {
            self.high_score = self.score;
            if let Some(path) = self.high_score_path.as_deref() {
                save_high_score(path, self.high_score);
            }
        }
    }

    fn draw_from_bag(&mut self) -> TetrominoKind {
        if self.bag.is_empty() {
            refill_bag(&mut self.bag, &mut self.rng);
        }
        self.bag.pop().unwrap_or(TetrominoKind::T)
    }

    fn board_geometry(&self) -> (f32, f32, f32, f32) {
        let pad = self.manifest.metrics.padding.max(10.0);
        let sidebar_w = 148.0;
        let avail_w = (self.logical_width as f32 - pad * 3.0 - sidebar_w).max(100.0);
        let avail_h = (self.logical_height as f32 - pad * 2.0).max(200.0);
        let cell = (avail_w / BOARD_COLS as f32)
            .min(avail_h / BOARD_ROWS as f32)
            .clamp(10.0, 28.0)
            .floor();
        let board_w = cell * BOARD_COLS as f32;
        let board_h = cell * BOARD_ROWS as f32;
        let bx = pad;
        let by = ((self.logical_height as f32 - board_h) * 0.5).max(pad);
        let sidebar_x = bx + board_w + pad;
        (bx, by, cell, sidebar_x)
    }

    fn recompute_layout(&mut self) {
        let (_, by, _, sidebar_x) = self.board_geometry();
        let btn_w = 128.0;
        let btn_h = 28.0;
        let base_y = by + 260.0;
        self.sidebar_buttons.clear();
        self.sidebar_buttons.push((
            LogicalRect::new(sidebar_x, base_y, btn_w, btn_h),
            SidebarAction::PauseToggle,
        ));
        self.sidebar_buttons.push((
            LogicalRect::new(sidebar_x, base_y + btn_h + 8.0, btn_w, btn_h),
            SidebarAction::Reset,
        ));
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_block(
        canvas: &mut Pixmap,
        manifest: &ThemeManifest,
        ctx: &RenderContext,
        palette: &ThemePalette,
        x: f32,
        y: f32,
        size: f32,
        color: Color,
    ) -> Result<(), ThemeError> {
        let w = (size.round() as u32).max(2);
        let h = w;
        let mut pm = Pixmap::new(w, h)
            .ok_or_else(|| ThemeError::Render("failed to allocate block pixmap".to_string()))?;
        draw_plastik_bevel(
            &mut pm,
            RenderRect {
                x: 0,
                y: 0,
                width: w,
                height: h,
            },
            manifest,
            ctx,
            false,
        )?;
        fill_rect(
            &mut pm,
            1.0,
            1.0,
            (w as f32 - 2.0).max(1.0),
            (h as f32 - 2.0).max(1.0),
            with_alpha(color, 0.72),
        );
        stroke_rect(
            &mut pm,
            0.0,
            0.0,
            w as f32,
            h as f32,
            1.0,
            mix_colors(color, palette.shadow, 0.35),
        );
        canvas.draw_pixmap(
            x.round() as i32,
            y.round() as i32,
            pm.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
        Ok(())
    }
}

impl WindowApp for BlocksApp {
    fn title(&self) -> &str {
        "KBlocks — KDE 3.5"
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

        let (bx, by, cell, sidebar_x) = self.board_geometry();
        let board_phys = LogicalRect::new(
            bx,
            by,
            cell * BOARD_COLS as f32,
            cell * BOARD_ROWS as f32,
        )
        .to_physical(s);
        let panel_px = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::Panel,
            board_phys,
        )?;
        canvas.draw_pixmap(
            board_phys.x,
            board_phys.y,
            panel_px.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let cell_phys = cell * s;
        let grid_line = with_alpha(palette.border, 0.25);
        for r in 0..BOARD_ROWS {
            for c in 0..BOARD_COLS {
                let px = board_phys.x as f32 + c as f32 * cell_phys;
                let py = board_phys.y as f32 + r as f32 * cell_phys;
                stroke_rect(&mut canvas, px, py, cell_phys, cell_phys, 1.0, grid_line);
                if let Some(kind) = self.board[r][c] {
                    Self::draw_block(
                        &mut canvas,
                        &self.manifest,
                        ctx,
                        &palette,
                        px,
                        py,
                        cell_phys,
                        kind.color_from_palette(&palette),
                    )?;
                }
            }
        }

        // Ghost piece
        if self.status == BlocksStatus::Playing {
            let ghost = self.ghost_piece();
            let ghost_color = with_alpha(self.active.kind.color_from_palette(&palette), 0.35);
            for (cx, cy) in ghost.world_cells() {
                if cy >= 0 && cx >= 0 && cx < BOARD_COLS as i32 && cy < BOARD_ROWS as i32 {
                    let px = board_phys.x as f32 + cx as f32 * cell_phys;
                    let py = board_phys.y as f32 + cy as f32 * cell_phys;
                    stroke_rect(
                        &mut canvas,
                        px + s,
                        py + s,
                        (cell_phys - 2.0 * s).max(2.0),
                        (cell_phys - 2.0 * s).max(2.0),
                        (1.5 * s).max(1.0),
                        ghost_color,
                    );
                }
            }
        }

        // Active piece
        let active_col = self.active.kind.color_from_palette(&palette);
        for (cx, cy) in self.active.world_cells() {
            if cy >= 0 && cx >= 0 && cx < BOARD_COLS as i32 && cy < BOARD_ROWS as i32 {
                let px = board_phys.x as f32 + cx as f32 * cell_phys;
                let py = board_phys.y as f32 + cy as f32 * cell_phys;
                Self::draw_block(
                    &mut canvas,
                    &self.manifest,
                    ctx,
                    &palette,
                    px,
                    py,
                    cell_phys,
                    active_col,
                )?;
            }
        }

        // Sidebar: Next preview & stats
        let next_box = LogicalRect::new(sidebar_x, by, 128.0, 96.0).to_physical(s);
        let next_panel = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::Panel,
            next_box,
        )?;
        canvas.draw_pixmap(
            next_box.x,
            next_box.y,
            next_panel.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let label_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.88);
        let value_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(1.05);

        let next_lbl = self.text_engine.rasterize_text_with_style(
            "NEXT",
            &label_style,
            s,
            color_to_rgba8(palette.text_muted),
        );
        crate::game_ui::blit_rgba_clipped(
            &mut canvas,
            &next_lbl.pixels,
            next_lbl.width,
            next_lbl.height,
            next_box.x + (8.0 * s).round() as i32,
            next_box.y + (6.0 * s).round() as i32,
        );

        let preview_cell = (cell * 0.75 * s).max(8.0);
        let preview_col = self.next_kind.color_from_palette(&palette);
        for (dx, dy) in self.next_kind.cells(0) {
            let px = next_box.x as f32 + (24.0 * s) + dx as f32 * preview_cell;
            let py = next_box.y as f32 + (32.0 * s) + dy as f32 * preview_cell;
            Self::draw_block(
                &mut canvas,
                &self.manifest,
                ctx,
                &palette,
                px,
                py,
                preview_cell,
                preview_col,
            )?;
        }

        let stats = [
            ("SCORE", self.score.to_string()),
            ("HIGH", self.high_score.to_string()),
            ("LEVEL", self.level.to_string()),
            ("LINES", self.lines_cleared.to_string()),
        ];
        let mut sy = by + 108.0;
        for (k, v) in stats {
            let kr = self.text_engine.rasterize_text_with_style(
                k,
                &label_style,
                s,
                color_to_rgba8(palette.text_muted),
            );
            crate::game_ui::blit_rgba_clipped(
                &mut canvas,
                &kr.pixels,
                kr.width,
                kr.height,
                (sidebar_x * s).round() as i32,
                (sy * s).round() as i32,
            );
            let vr = self.text_engine.rasterize_text_with_style(
                &v,
                &value_style,
                s,
                color_to_rgba8(palette.text),
            );
            crate::game_ui::blit_rgba_clipped(
                &mut canvas,
                &vr.pixels,
                vr.width,
                vr.height,
                (sidebar_x * s).round() as i32,
                ((sy + 14.0) * s).round() as i32,
            );
            sy += 36.0;
        }

        let buttons = self.sidebar_buttons.clone();
        for (rect, action) in buttons {
            let hovered = self.hovered_action == Some(action);
            let (label, active) = match action {
                SidebarAction::PauseToggle => (
                    if self.status == BlocksStatus::Paused {
                        "Resume"
                    } else {
                        "Pause"
                    },
                    self.status == BlocksStatus::Paused,
                ),
                SidebarAction::Reset => ("New Game", false),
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

        if self.status != BlocksStatus::Playing {
            let msg = match self.status {
                BlocksStatus::Paused => "PAUSED",
                BlocksStatus::GameOver => "GAME OVER",
                BlocksStatus::Playing => "",
            };
            let banner_h = (44.0 * s).round();
            let banner_y = board_phys.y as f32 + (board_phys.height as f32 - banner_h) * 0.5;
            fill_rect(
                &mut canvas,
                board_phys.x as f32,
                banner_y,
                board_phys.width as f32,
                banner_h,
                with_alpha(palette.shadow, 0.78),
            );
            let banner_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.25);
            crate::game_ui::draw_centered_text(
                &mut canvas,
                &mut self.text_engine,
                msg,
                &banner_style,
                s,
                color_to_rgba8(palette.text_on_accent),
                RenderRect {
                    x: board_phys.x,
                    y: banner_y.round() as i32,
                    width: board_phys.width,
                    height: banner_h as u32,
                },
            );
        }

        Ok(canvas)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        match event.kind {
            WindowPointerKind::Motion => {
                let next = self
                    .sidebar_buttons
                    .iter()
                    .find(|(r, _)| r.contains(event.x, event.y))
                    .map(|(_, a)| *a);
                let changed = next != self.hovered_action;
                self.hovered_action = next;
                changed
            }
            WindowPointerKind::Leave => {
                let changed = self.hovered_action.is_some();
                self.hovered_action = None;
                changed
            }
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                if let Some((_, action)) = self
                    .sidebar_buttons
                    .iter()
                    .find(|(r, _)| r.contains(event.x, event.y))
                    .copied()
                {
                    match action {
                        SidebarAction::PauseToggle => self.toggle_pause(),
                        SidebarAction::Reset => self.reset(),
                    }
                    return true;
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
            KEYSYM_LEFT => self.move_horizontal(-1),
            KEYSYM_RIGHT => self.move_horizontal(1),
            KEYSYM_DOWN => self.soft_drop(),
            KEYSYM_UP | KEYSYM_X_LOWER | KEYSYM_X_UPPER => self.rotate(true),
            KEYSYM_Z_LOWER | KEYSYM_Z_UPPER => self.rotate(false),
            KEYSYM_SPACE => self.hard_drop(),
            KEYSYM_P_LOWER | KEYSYM_P_UPPER => {
                self.toggle_pause();
                true
            }
            KEYSYM_R_LOWER | KEYSYM_R_UPPER => {
                self.reset();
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
        if self.status != BlocksStatus::Playing || !dt_ms.is_finite() || dt_ms <= 0.0 {
            return false;
        }
        // 60 FPS frame pacing (~16.6667 ms) + gravity step
        self.frame_accum_ms += dt_ms;
        self.drop_accum_ms += dt_ms;
        let interval = self.drop_interval_ms();
        let mut changed = false;
        while self.drop_accum_ms >= interval {
            self.drop_accum_ms -= interval;
            let candidate = ActivePiece {
                y: self.active.y + 1,
                ..self.active
            };
            if self.fits(candidate) {
                self.active = candidate;
            } else {
                self.lock_active_and_spawn();
            }
            changed = true;
            if self.status != BlocksStatus::Playing {
                break;
            }
        }
        if self.frame_accum_ms >= (1000.0 / 60.0) {
            self.frame_accum_ms = 0.0;
            changed = true;
        }
        changed
    }
}

fn refill_bag(bag: &mut Vec<TetrominoKind>, rng: &mut SimpleRng) {
    let mut next = TetrominoKind::ALL.to_vec();
    rng.shuffle(&mut next);
    bag.extend(next);
}

fn default_high_score_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("kde35-rs").join("blocks_highscore.json"));
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return Some(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("kde35-rs")
                .join("blocks_highscore.json"),
        );
    }
    None
}

fn load_high_score(path: &std::path::Path) -> u64 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<HighScoreRecord>(&raw).ok())
        .map(|rec| rec.high_score)
        .unwrap_or(0)
}

fn save_high_score(path: &std::path::Path, high_score: u64) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(&HighScoreRecord { high_score }) {
        let _ = std::fs::write(path, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    #[test]
    fn rotation_and_wall_collision() {
        let mut app = BlocksApp::new_with_seed_and_path(1, None);
        app.set_active_for_test(ActivePiece {
            kind: TetrominoKind::T,
            x: 4,
            y: 4,
            rot: 0,
        });
        assert!(app.rotate(true));
        assert_eq!(app.active_piece().rot, 1);

        // Push to left wall and verify cannot move past x = 0
        for _ in 0..10 {
            app.move_horizontal(-1);
        }
        let x_at_wall = app.active_piece().x;
        assert!(!app.move_horizontal(-1));
        assert_eq!(app.active_piece().x, x_at_wall);
    }

    #[test]
    fn line_clear_updates_score_lines_and_level() {
        let mut app = BlocksApp::new_with_seed_and_path(2, None);
        // Fill bottom row except col 0..4, then drop an I-piece horizontally into it
        for c in 4..BOARD_COLS {
            app.set_cell_for_test(c, BOARD_ROWS - 1, Some(TetrominoKind::J));
        }
        app.set_active_for_test(ActivePiece {
            kind: TetrominoKind::I,
            x: 0,
            y: (BOARD_ROWS - 3) as i32,
            rot: 0,
        });
        assert!(app.hard_drop());
        assert_eq!(app.lines_cleared(), 1);
        assert!(app.score() >= 100);
        assert_eq!(app.level(), 1);
    }

    #[test]
    fn tick_runs_at_60_fps_and_drops_piece_over_time() {
        let mut app = BlocksApp::new_with_seed_and_path(3, None);
        let start_y = app.active_piece().y;
        // 60 FPS frame step
        assert!(app.tick(16.67));
        // Advance past 800ms drop interval
        for _ in 0..55 {
            app.tick(16.67);
        }
        assert!(app.active_piece().y > start_y);
    }

    #[test]
    fn high_score_persists_to_disk() {
        let dir = std::env::temp_dir().join(format!("kde35_blocks_test_{}", std::process::id()));
        let path = dir.join("highscore.json");
        let _ = std::fs::remove_dir_all(&dir);

        {
            let mut app = BlocksApp::new_with_seed_and_path(4, Some(path.clone()));
            app.hard_drop();
            assert!(app.high_score() > 0);
        }

        let reloaded = BlocksApp::new_with_seed_and_path(4, Some(path.clone()));
        assert!(reloaded.high_score() > 0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn headless_render_1x_and_15x() {
        let mut app = BlocksApp::new_with_seed_and_path(5, None);
        let pm_1x = WindowHost::render_once_headless(&mut app, 460, 540, 1.0)
            .expect("render blocks 1.0x");
        assert_eq!(pm_1x.width(), 460);
        assert_eq!(pm_1x.height(), 540);

        let pm_15x = WindowHost::render_once_headless(&mut app, 460, 540, 1.5)
            .expect("render blocks 1.5x");
        assert_eq!(pm_15x.width(), 690);
        assert_eq!(pm_15x.height(), 810);
    }
}
