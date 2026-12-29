//! Compiz / Beryl-inspired Wobbly Windows & Window Effects.
//!
//! Provides:
//! - [`WindowEffectStyle`] (`None`, `Wobbly`, `JellyBounce`, `MagicLamp`, `BurnDissolve`, `ZoomFade`)
//! - [`WobblyPreset`] (`Subtle`, `ClassicCompiz`, `SuperJelly`, and `Custom` physics parameters)
//! - [`WobblyMesh`]: 4×4 spring-mass grid (16 control points) integrated with Hooke's law + damping
//! - [`MagicLampTransform`], [`BurnDissolveTransform`], [`JellyBounceTransform`], [`ZoomFadeTransform`]
//! - [`WOBBLY_MESH_VERT`] / [`WOBBLY_MESH_FRAG`] OpenGL ES 2.0/3.0 (`#version 100`) shaders
//! - [`WobblyManager`] coordinating per-window spring meshes and open/minimize/close effects

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Number of columns in the [`WobblyMesh`] control-point grid.
pub const WOBBLY_GRID_COLS: usize = 4;
/// Number of rows in the [`WobblyMesh`] control-point grid.
pub const WOBBLY_GRID_ROWS: usize = 4;
/// Total number of control points in a 4×4 [`WobblyMesh`].
pub const WOBBLY_CONTROL_POINTS: usize = WOBBLY_GRID_COLS * WOBBLY_GRID_ROWS;
/// Number of triangle-list vertices emitted by [`WobblyMesh::sample_deformed_vertices`]
/// (`3 × 3` quads × `2` triangles × `3` vertices = `54`).
pub const WOBBLY_DEFORMED_VERTEX_COUNT: usize = (WOBBLY_GRID_COLS - 1) * (WOBBLY_GRID_ROWS - 1) * 6;

const REST_POS_EPSILON: f32 = 0.05;
const REST_VEL_EPSILON: f32 = 0.5;
const MAX_SUBSTEP_SECS: f32 = 1.0 / 120.0;

/// Number of triangle-list indices emitted by [`GlesWobblyMeshData`]
/// (`3 × 3` quads × `2` triangles × `3` indices = `54`).
pub const WOBBLY_INDEX_COUNT: usize = WOBBLY_DEFORMED_VERTEX_COUNT;

/// OpenGL ES 2.0 / 3.0 compatible vertex shader for deformed [`WobblyMesh`] quads.
pub const WOBBLY_MESH_VERT: &str = r#"#version 100
attribute vec2 a_pos;
attribute vec2 a_uv;
uniform mat4 u_projection;
varying vec2 v_uv;

void main() {
    v_uv = a_uv;
    gl_Position = u_projection * vec4(a_pos, 0.0, 1.0);
}
"#;

/// OpenGL ES 2.0 / 3.0 compatible fragment shader for wobbly windows, magic lamp,
/// and burn-dissolve ember edges.
pub const WOBBLY_MESH_FRAG: &str = r#"#version 100
precision mediump float;

uniform sampler2D u_tex;
uniform float u_opacity;
uniform float u_burn_progress;
uniform float u_ember_width;
varying vec2 v_uv;

void main() {
    vec4 texel = texture2D(u_tex, v_uv);
    if (u_burn_progress > 0.0) {
        float burn_edge = 1.0 - v_uv.y;
        float dist = burn_edge - u_burn_progress;
        if (dist < 0.0) {
            discard;
        }
        if (dist < u_ember_width) {
            float glow = 1.0 - (dist / max(u_ember_width, 0.001));
            vec3 ember = mix(vec3(1.0, 0.35, 0.05), vec3(1.0, 0.85, 0.25), glow);
            texel.rgb = mix(texel.rgb, ember, glow * 0.85);
        }
    }
    gl_FragColor = vec4(texel.rgb, texel.a * u_opacity);
}
"#;

/// Window effect style selectable via `compositor.effects.set` and `krystal-control`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WindowEffectStyle {
    None,
    #[default]
    Wobbly,
    JellyBounce,
    MagicLamp,
    BurnDissolve,
    ZoomFade,
}

impl WindowEffectStyle {
    /// Returns all supported [`WindowEffectStyle`] variants in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::None,
            Self::Wobbly,
            Self::JellyBounce,
            Self::MagicLamp,
            Self::BurnDissolve,
            Self::ZoomFade,
        ]
    }

    /// Returns the human-readable UI label for this effect style.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Wobbly => "Wobbly Windows",
            Self::JellyBounce => "Jelly Bounce",
            Self::MagicLamp => "Magic Lamp",
            Self::BurnDissolve => "Burn Dissolve",
            Self::ZoomFade => "Zoom & Fade",
        }
    }

    /// Returns the canonical `snake_case` identifier for IPC and config files.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Wobbly => "wobbly",
            Self::JellyBounce => "jelly_bounce",
            Self::MagicLamp => "magic_lamp",
            Self::BurnDissolve => "burn_dissolve",
            Self::ZoomFade => "zoom_fade",
        }
    }

    /// Parses a CLI or IPC string (case-insensitive, `-` or `_` tolerant) into a [`WindowEffectStyle`].
    #[must_use]
    pub fn from_cli_str(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "none" | "off" | "disabled" => Some(Self::None),
            "wobbly" | "wobbly_windows" | "compiz" => Some(Self::Wobbly),
            "jelly_bounce" | "jelly" | "bounce" => Some(Self::JellyBounce),
            "magic_lamp" | "genie" | "lamp" => Some(Self::MagicLamp),
            "burn_dissolve" | "burn" | "fire" => Some(Self::BurnDissolve),
            "zoom_fade" | "zoom" | "fade" => Some(Self::ZoomFade),
            _ => None,
        }
    }
}

/// Resolved spring-mass physics parameters for [`WobblyMesh`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WobblyParams {
    pub stiffness: f32,
    pub friction: f32,
    pub max_offset_px: f32,
}

impl WobblyParams {
    /// Clamps parameters into safe, numerically stable ranges.
    #[must_use]
    pub fn sanitized(self) -> Self {
        Self {
            stiffness: self.stiffness.clamp(20.0, 2000.0),
            friction: self.friction.clamp(1.0, 100.0),
            max_offset_px: self.max_offset_px.clamp(4.0, 400.0),
        }
    }
}

/// Spring-physics preset for Compiz-style wobbly windows.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WobblyPreset {
    Subtle,
    #[default]
    ClassicCompiz,
    SuperJelly,
    Custom {
        stiffness: f32,
        friction: f32,
        max_offset_px: f32,
    },
}

impl WobblyPreset {
    /// Returns the built-in named presets.
    #[must_use]
    pub const fn named_presets() -> &'static [Self] {
        &[Self::Subtle, Self::ClassicCompiz, Self::SuperJelly]
    }

    /// Returns the human-readable preset label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Subtle => "Subtle",
            Self::ClassicCompiz => "Classic Compiz",
            Self::SuperJelly => "Super Jelly",
            Self::Custom { .. } => "Custom",
        }
    }

    /// Returns the canonical `snake_case` preset name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Subtle => "subtle",
            Self::ClassicCompiz => "classic_compiz",
            Self::SuperJelly => "super_jelly",
            Self::Custom { .. } => "custom",
        }
    }

    /// Resolves this preset into concrete [`WobblyParams`].
    #[must_use]
    pub fn params(self) -> WobblyParams {
        match self {
            Self::Subtle => WobblyParams {
                stiffness: 380.0,
                friction: 18.0,
                max_offset_px: 28.0,
            },
            Self::ClassicCompiz => WobblyParams {
                stiffness: 240.0,
                friction: 11.5,
                max_offset_px: 64.0,
            },
            Self::SuperJelly => WobblyParams {
                stiffness: 150.0,
                friction: 6.5,
                max_offset_px: 120.0,
            },
            Self::Custom {
                stiffness,
                friction,
                max_offset_px,
            } => WobblyParams {
                stiffness,
                friction,
                max_offset_px,
            }
            .sanitized(),
        }
    }

    /// Parses a named preset from CLI/IPC text.
    #[must_use]
    pub fn from_cli_str(raw: &str) -> Option<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "subtle" => Some(Self::Subtle),
            "classic_compiz" | "classic" | "compiz" => Some(Self::ClassicCompiz),
            "super_jelly" | "jelly" | "super" => Some(Self::SuperJelly),
            _ => None,
        }
    }
}

/// Logical window rectangle in compositor coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    /// Creates a new [`LogicalRect`].
    #[must_use]
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Deformed vertex `(x, y, u, v)` emitted for OpenGL ES mesh rendering.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WobblyVertex {
    pub x: f32,
    pub y: f32,
    pub u: f32,
    pub v: f32,
}

/// Single control point in the 4×4 [`WobblyMesh`] spring-mass grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WobblyNode {
    pub rest_x: f32,
    pub rest_y: f32,
    pub pos_x: f32,
    pub pos_y: f32,
    pub vel_x: f32,
    pub vel_y: f32,
    pub u: f32,
    pub v: f32,
    pub pinned: bool,
}

/// 4×4 spring-mass mesh (16 control points) attached to a window's logical rectangle.
#[derive(Debug, Clone)]
pub struct WobblyMesh {
    rect: LogicalRect,
    params: WobblyParams,
    nodes: [WobblyNode; WOBBLY_CONTROL_POINTS],
    grab_active: bool,
    pinned_index: Option<usize>,
    last_grab: (f32, f32),
    wobbling: bool,
}

impl WobblyMesh {
    /// Creates a settled 4×4 [`WobblyMesh`] matching `rect` and `preset`.
    #[must_use]
    pub fn new(rect: LogicalRect, preset: WobblyPreset) -> Self {
        let params = preset.params();
        let nodes = build_rest_nodes(rect);
        Self {
            rect,
            params,
            nodes,
            grab_active: false,
            pinned_index: None,
            last_grab: (rect.x, rect.y),
            wobbling: false,
        }
    }

    /// Updates the spring-physics preset.
    pub fn set_preset(&mut self, preset: WobblyPreset) {
        self.params = preset.params();
    }

    /// Returns the active [`WobblyParams`].
    #[must_use]
    pub const fn params(&self) -> WobblyParams {
        self.params
    }

    /// Returns the current logical window rectangle.
    #[must_use]
    pub const fn rect(&self) -> LogicalRect {
        self.rect
    }

    /// Returns `true` if a pointer drag grab is currently active.
    #[must_use]
    pub const fn is_grabbed(&self) -> bool {
        self.grab_active
    }

    /// Returns `true` if the mesh is currently deformed or oscillating.
    #[must_use]
    pub const fn is_wobbling(&self) -> bool {
        self.wobbling
    }

    /// Returns the 16 control points in row-major 4×4 order.
    #[must_use]
    pub const fn control_points(&self) -> &[WobblyNode; WOBBLY_CONTROL_POINTS] {
        &self.nodes
    }

    /// Updates the window's logical rectangle (e.g. from external layout/resize),
    /// shifting rest positions while preserving ongoing spring lag.
    pub fn set_rect(&mut self, rect: LogicalRect) {
        if (self.rect.x - rect.x).abs() < 1e-4
            && (self.rect.y - rect.y).abs() < 1e-4
            && (self.rect.w - rect.w).abs() < 1e-4
            && (self.rect.h - rect.h).abs() < 1e-4
        {
            return;
        }
        self.rect = rect;
        for row in 0..WOBBLY_GRID_ROWS {
            for col in 0..WOBBLY_GRID_COLS {
                let idx = row * WOBBLY_GRID_COLS + col;
                let u = self.nodes[idx].u;
                let v = self.nodes[idx].v;
                self.nodes[idx].rest_x = rect.x + u * rect.w;
                self.nodes[idx].rest_y = rect.y + v * rect.h;
            }
        }
        self.wobbling = true;
    }

    /// Begins a pointer drag at `(grab_x, grab_y)`, pinning the nearest control point
    /// to the pointer so neighboring control points lag and oscillate via Hooke's law.
    pub fn begin_drag(&mut self, grab_x: f32, grab_y: f32) {
        self.grab_active = true;
        self.last_grab = (grab_x, grab_y);

        for node in &mut self.nodes {
            node.pinned = false;
        }

        let mut best_idx = 0usize;
        let mut best_dist_sq = f32::MAX;
        for (idx, node) in self.nodes.iter().enumerate() {
            let dx = node.pos_x - grab_x;
            let dy = node.pos_y - grab_y;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq < best_dist_sq {
                best_dist_sq = dist_sq;
                best_idx = idx;
            }
        }

        self.nodes[best_idx].pinned = true;
        self.nodes[best_idx].vel_x = 0.0;
        self.nodes[best_idx].vel_y = 0.0;
        self.pinned_index = Some(best_idx);
        self.wobbling = true;
    }

    /// Updates the pointer grab target to `(x, y)`, translating the window's logical rect
    /// and pinned control point while leaving unpinned neighbors to catch up via springs.
    pub fn move_grab(&mut self, x: f32, y: f32) {
        if !self.grab_active {
            self.begin_drag(x, y);
            return;
        }

        let dx = x - self.last_grab.0;
        let dy = y - self.last_grab.1;
        self.last_grab = (x, y);

        if dx.abs() < 1e-5 && dy.abs() < 1e-5 {
            return;
        }

        self.rect.x += dx;
        self.rect.y += dy;

        for node in &mut self.nodes {
            node.rest_x += dx;
            node.rest_y += dy;
            if node.pinned {
                node.pos_x += dx;
                node.pos_y += dy;
                node.vel_x = 0.0;
                node.vel_y = 0.0;
            }
        }

        self.wobbling = true;
    }

    /// Releases the pinned grab point so the entire mesh settles cleanly to rest.
    pub fn end_drag(&mut self) {
        self.grab_active = false;
        self.pinned_index = None;
        for node in &mut self.nodes {
            node.pinned = false;
        }
    }

    /// Integrates spring forces and damping over `dt_secs`.
    ///
    /// Returns `true` while the mesh is still wobbling or grabbed, and `false` once
    /// all control points have settled cleanly to `0` velocity at their rest positions.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        if !self.wobbling && !self.grab_active {
            return false;
        }

        let total_dt = dt_secs.clamp(0.0, 0.1);
        if total_dt <= 0.0 {
            return self.wobbling || self.grab_active;
        }

        let substeps = ((total_dt / MAX_SUBSTEP_SECS).ceil() as usize).clamp(1, 16);
        let sub_dt = total_dt / substeps as f32;
        let k_anchor = self.params.stiffness;
        let k_neighbor = self.params.stiffness * 0.45;
        let damping = self.params.friction;
        let max_off = self.params.max_offset_px;

        for _ in 0..substeps {
            let snapshot = self.nodes;

            for row in 0..WOBBLY_GRID_ROWS {
                for col in 0..WOBBLY_GRID_COLS {
                    let idx = row * WOBBLY_GRID_COLS + col;
                    if snapshot[idx].pinned {
                        continue;
                    }

                    // Hooke's law toward rest anchor: F = -k * (pos - rest).
                    let mut fx = -k_anchor * (snapshot[idx].pos_x - snapshot[idx].rest_x);
                    let mut fy = -k_anchor * (snapshot[idx].pos_y - snapshot[idx].rest_y);

                    // Neighbor coupling springs preserve window cohesion and create wave lag.
                    let neighbors = [
                        (col.wrapping_sub(1), row, col > 0),
                        (col + 1, row, col + 1 < WOBBLY_GRID_COLS),
                        (col, row.wrapping_sub(1), row > 0),
                        (col, row + 1, row + 1 < WOBBLY_GRID_ROWS),
                    ];
                    for (nc, nr, valid) in neighbors {
                        if !valid {
                            continue;
                        }
                        let nidx = nr * WOBBLY_GRID_COLS + nc;
                        let target_dx = snapshot[idx].rest_x - snapshot[nidx].rest_x;
                        let target_dy = snapshot[idx].rest_y - snapshot[nidx].rest_y;
                        let actual_dx = snapshot[idx].pos_x - snapshot[nidx].pos_x;
                        let actual_dy = snapshot[idx].pos_y - snapshot[nidx].pos_y;
                        fx += -k_neighbor * (actual_dx - target_dx);
                        fy += -k_neighbor * (actual_dy - target_dy);
                    }

                    // Viscous damping: F_damp = -c * vel.
                    fx += -damping * snapshot[idx].vel_x;
                    fy += -damping * snapshot[idx].vel_y;

                    let node = &mut self.nodes[idx];
                    node.vel_x += fx * sub_dt;
                    node.vel_y += fy * sub_dt;
                    node.pos_x += node.vel_x * sub_dt;
                    node.pos_y += node.vel_y * sub_dt;

                    // Clamp extreme displacement from rest so mesh never inverts or explodes.
                    let off_x = node.pos_x - node.rest_x;
                    let off_y = node.pos_y - node.rest_y;
                    let dist = (off_x * off_x + off_y * off_y).sqrt();
                    if dist > max_off && dist > 1e-5 {
                        let scale = max_off / dist;
                        node.pos_x = node.rest_x + off_x * scale;
                        node.pos_y = node.rest_y + off_y * scale;
                    }
                }
            }
        }

        if self.grab_active {
            self.wobbling = true;
            return true;
        }

        let mut max_disp_sq = 0.0_f32;
        let mut max_vel_sq = 0.0_f32;
        for node in &self.nodes {
            let dx = node.pos_x - node.rest_x;
            let dy = node.pos_y - node.rest_y;
            max_disp_sq = max_disp_sq.max(dx * dx + dy * dy);
            max_vel_sq = max_vel_sq.max(node.vel_x * node.vel_x + node.vel_y * node.vel_y);
        }

        if max_disp_sq <= REST_POS_EPSILON * REST_POS_EPSILON
            && max_vel_sq <= REST_VEL_EPSILON * REST_VEL_EPSILON
        {
            self.snap_to_rest();
            return false;
        }

        self.wobbling = true;
        true
    }

    /// Snaps all 16 control points to their rest positions with `0` velocity.
    pub fn snap_to_rest(&mut self) {
        for node in &mut self.nodes {
            node.pos_x = node.rest_x;
            node.pos_y = node.rest_y;
            node.vel_x = 0.0;
            node.vel_y = 0.0;
            node.pinned = false;
        }
        self.grab_active = false;
        self.pinned_index = None;
        self.wobbling = false;
    }

    /// Outputs 54 deformed `(x, y, u, v)` triangle-list vertices (`3×3` quads)
    /// ready for OpenGL ES mesh rendering with [`WOBBLY_MESH_VERT`].
    #[must_use]
    pub fn sample_deformed_vertices(&self) -> Vec<WobblyVertex> {
        let mut vertices = Vec::with_capacity(WOBBLY_DEFORMED_VERTEX_COUNT);
        for row in 0..(WOBBLY_GRID_ROWS - 1) {
            for col in 0..(WOBBLY_GRID_COLS - 1) {
                let tl = self.nodes[row * WOBBLY_GRID_COLS + col];
                let tr = self.nodes[row * WOBBLY_GRID_COLS + (col + 1)];
                let bl = self.nodes[(row + 1) * WOBBLY_GRID_COLS + col];
                let br = self.nodes[(row + 1) * WOBBLY_GRID_COLS + (col + 1)];

                let v_tl = WobblyVertex {
                    x: tl.pos_x,
                    y: tl.pos_y,
                    u: tl.u,
                    v: tl.v,
                };
                let v_tr = WobblyVertex {
                    x: tr.pos_x,
                    y: tr.pos_y,
                    u: tr.u,
                    v: tr.v,
                };
                let v_bl = WobblyVertex {
                    x: bl.pos_x,
                    y: bl.pos_y,
                    u: bl.u,
                    v: bl.v,
                };
                let v_br = WobblyVertex {
                    x: br.pos_x,
                    y: br.pos_y,
                    u: br.u,
                    v: br.v,
                };

                vertices.extend_from_slice(&[v_tl, v_bl, v_tr, v_tr, v_bl, v_br]);
            }
        }
        vertices
    }
}

fn build_rest_nodes(rect: LogicalRect) -> [WobblyNode; WOBBLY_CONTROL_POINTS] {
    let mut nodes = [WobblyNode {
        rest_x: 0.0,
        rest_y: 0.0,
        pos_x: 0.0,
        pos_y: 0.0,
        vel_x: 0.0,
        vel_y: 0.0,
        u: 0.0,
        v: 0.0,
        pinned: false,
    }; WOBBLY_CONTROL_POINTS];

    for row in 0..WOBBLY_GRID_ROWS {
        let v = row as f32 / (WOBBLY_GRID_ROWS - 1) as f32;
        for col in 0..WOBBLY_GRID_COLS {
            let u = col as f32 / (WOBBLY_GRID_COLS - 1) as f32;
            let idx = row * WOBBLY_GRID_COLS + col;
            let x = rect.x + u * rect.w;
            let y = rect.y + v * rect.h;
            nodes[idx] = WobblyNode {
                rest_x: x,
                rest_y: y,
                pos_x: x,
                pos_y: y,
                vel_x: 0.0,
                vel_y: 0.0,
                u,
                v,
                pinned: false,
            };
        }
    }
    nodes
}

/// Evaluated Compiz/Genie Magic Lamp funnel transform for minimize/restore animations.
#[derive(Debug, Clone, PartialEq)]
pub struct MagicLampTransform {
    pub progress: f32,
    pub opacity: f32,
    pub dock_point: (f32, f32),
    pub vertices: Vec<WobblyVertex>,
}

impl MagicLampTransform {
    /// Evaluates the Magic Lamp funnel deformation for `window_rect` collapsing toward
    /// `dock_point` at normalized `progress` (`0.0` = full window, `1.0` = inside dock).
    #[must_use]
    pub fn evaluate(window_rect: LogicalRect, dock_point: (f32, f32), progress: f32) -> Self {
        let t = progress.clamp(0.0, 1.0);
        let mut grid = [WobblyVertex {
            x: 0.0,
            y: 0.0,
            u: 0.0,
            v: 0.0,
        }; WOBBLY_CONTROL_POINTS];

        for row in 0..WOBBLY_GRID_ROWS {
            let v = row as f32 / (WOBBLY_GRID_ROWS - 1) as f32;
            // Bottom rows (v near 1.0) are pulled into the dock earlier than top rows.
            let row_phase = ((t * 1.35) - (1.0 - v) * 0.35).clamp(0.0, 1.0);
            let s_curve = smoothstep(row_phase);

            for col in 0..WOBBLY_GRID_COLS {
                let u = col as f32 / (WOBBLY_GRID_COLS - 1) as f32;
                let base_x = window_rect.x + u * window_rect.w;
                let base_y = window_rect.y + v * window_rect.h;

                // Funnel width narrows smoothly toward dock_point.0 as s_curve approaches 1.0.
                let x = lerp(base_x, dock_point.0, s_curve);
                let y = lerp(base_y, dock_point.1, s_curve * s_curve);
                grid[row * WOBBLY_GRID_COLS + col] = WobblyVertex { x, y, u, v };
            }
        }

        let mut vertices = Vec::with_capacity(WOBBLY_DEFORMED_VERTEX_COUNT);
        for row in 0..(WOBBLY_GRID_ROWS - 1) {
            for col in 0..(WOBBLY_GRID_COLS - 1) {
                let tl = grid[row * WOBBLY_GRID_COLS + col];
                let tr = grid[row * WOBBLY_GRID_COLS + (col + 1)];
                let bl = grid[(row + 1) * WOBBLY_GRID_COLS + col];
                let br = grid[(row + 1) * WOBBLY_GRID_COLS + (col + 1)];
                vertices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
            }
        }

        let opacity = (1.0 - smoothstep(((t - 0.65) / 0.35).clamp(0.0, 1.0))).clamp(0.0, 1.0);
        Self {
            progress: t,
            opacity,
            dock_point,
            vertices,
        }
    }
}

/// Evaluated Compiz Burn-Dissolve transform for window close/open ember transitions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BurnDissolveTransform {
    pub progress: f32,
    pub burn_threshold: f32,
    pub ember_width: f32,
    pub heat_glow: f32,
    pub opacity: f32,
    pub scale: f32,
}

impl BurnDissolveTransform {
    /// Evaluates burn-dissolve shader uniforms and opacity at normalized `progress` (`0.0..=1.0`).
    #[must_use]
    pub fn evaluate(progress: f32) -> Self {
        let t = progress.clamp(0.0, 1.0);
        let burn_threshold = smoothstep(t);
        let ember_width = if t > 0.0 && t < 1.0 { 0.14 } else { 0.0 };
        let heat_glow = (std::f32::consts::PI * t).sin().max(0.0);
        let opacity = (1.0 - smoothstep(((t - 0.45) / 0.55).clamp(0.0, 1.0))).clamp(0.0, 1.0);
        let scale = lerp(1.0, 0.96, t);
        Self {
            progress: t,
            burn_threshold,
            ember_width,
            heat_glow,
            opacity,
            scale,
        }
    }
}

/// Evaluated Jelly Bounce transform for playful window open/focus overshoot.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct JellyBounceTransform {
    pub progress: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub opacity: f32,
}

impl JellyBounceTransform {
    /// Evaluates squash-and-stretch jelly bounce at normalized `progress` (`0.0..=1.0`).
    #[must_use]
    pub fn evaluate(progress: f32) -> Self {
        let t = progress.clamp(0.0, 1.0);
        if t >= 1.0 {
            return Self {
                progress: 1.0,
                scale_x: 1.0,
                scale_y: 1.0,
                opacity: 1.0,
            };
        }
        // Underdamped harmonic oscillation around 1.0.
        let decay = (-6.0 * t).exp();
        let wave = (t * std::f32::consts::TAU * 2.0).sin();
        let scale_x = 1.0 + 0.14 * decay * wave;
        let scale_y = 1.0 - 0.12 * decay * wave;
        let opacity = (t / 0.25).clamp(0.0, 1.0);
        Self {
            progress: t,
            scale_x,
            scale_y,
            opacity,
        }
    }
}

/// Evaluated Zoom & Fade transform for clean open/close transitions.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoomFadeTransform {
    pub progress: f32,
    pub scale: f32,
    pub opacity: f32,
}

impl ZoomFadeTransform {
    /// Evaluates zoom-fade at normalized `progress` (`0.0..=1.0`).
    #[must_use]
    pub fn evaluate(progress: f32, opening: bool) -> Self {
        let t = progress.clamp(0.0, 1.0);
        let eased = smoothstep(t);
        let (scale, opacity) = if opening {
            (lerp(0.88, 1.0, eased), eased)
        } else {
            (lerp(1.0, 0.88, eased), 1.0 - eased)
        };
        Self {
            progress: t,
            scale,
            opacity,
        }
    }
}

/// Lifecycle phase for a transient per-window effect animation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowEffectPhase {
    Open,
    Minimize,
    Close,
}

/// Active transient open/minimize/close effect on a window.
#[derive(Debug, Clone)]
pub struct ActiveWindowEffect {
    pub window_id: u64,
    pub style: WindowEffectStyle,
    pub phase: WindowEffectPhase,
    pub rect: LogicalRect,
    pub dock_point: (f32, f32),
    pub elapsed_secs: f32,
    pub duration_secs: f32,
}

impl ActiveWindowEffect {
    /// Normalized progress in `0.0..=1.0`.
    #[must_use]
    pub fn progress(&self) -> f32 {
        if self.duration_secs <= 0.0 {
            1.0
        } else {
            (self.elapsed_secs / self.duration_secs).clamp(0.0, 1.0)
        }
    }

    /// Evaluates [`MagicLampTransform`] if `style == WindowEffectStyle::MagicLamp`.
    #[must_use]
    pub fn magic_lamp(&self) -> Option<MagicLampTransform> {
        (self.style == WindowEffectStyle::MagicLamp)
            .then(|| MagicLampTransform::evaluate(self.rect, self.dock_point, self.progress()))
    }

    /// Evaluates [`BurnDissolveTransform`] if `style == WindowEffectStyle::BurnDissolve`.
    #[must_use]
    pub fn burn_dissolve(&self) -> Option<BurnDissolveTransform> {
        (self.style == WindowEffectStyle::BurnDissolve)
            .then(|| BurnDissolveTransform::evaluate(self.progress()))
    }

    /// Evaluates [`JellyBounceTransform`] if `style == WindowEffectStyle::JellyBounce`.
    #[must_use]
    pub fn jelly_bounce(&self) -> Option<JellyBounceTransform> {
        (self.style == WindowEffectStyle::JellyBounce)
            .then(|| JellyBounceTransform::evaluate(self.progress()))
    }

    /// Evaluates [`ZoomFadeTransform`] if `style == WindowEffectStyle::ZoomFade`.
    #[must_use]
    pub fn zoom_fade(&self) -> Option<ZoomFadeTransform> {
        (self.style == WindowEffectStyle::ZoomFade).then(|| {
            ZoomFadeTransform::evaluate(self.progress(), self.phase == WindowEffectPhase::Open)
        })
    }
}

/// Coordinates [`WobblyMesh`] physics and transient window effects across all compositor windows.
#[derive(Debug, Clone)]
pub struct WobblyManager {
    effect_style: WindowEffectStyle,
    preset: WobblyPreset,
    meshes: HashMap<u64, WobblyMesh>,
    effects: HashMap<u64, ActiveWindowEffect>,
}

impl Default for WobblyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WobblyManager {
    /// Creates a new [`WobblyManager`] with [`WindowEffectStyle::Wobbly`] and [`WobblyPreset::ClassicCompiz`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            effect_style: WindowEffectStyle::default(),
            preset: WobblyPreset::default(),
            meshes: HashMap::new(),
            effects: HashMap::new(),
        }
    }

    /// Returns the active [`WindowEffectStyle`].
    #[must_use]
    pub const fn effect_style(&self) -> WindowEffectStyle {
        self.effect_style
    }

    /// Sets the active [`WindowEffectStyle`], snapping meshes if disabled.
    pub fn set_effect_style(&mut self, style: WindowEffectStyle) {
        self.effect_style = style;
        if style == WindowEffectStyle::None {
            for mesh in self.meshes.values_mut() {
                mesh.snap_to_rest();
            }
            self.effects.clear();
        }
    }

    /// Returns `true` when any effect style other than [`WindowEffectStyle::None`] is active.
    #[must_use]
    pub const fn enabled(&self) -> bool {
        !matches!(self.effect_style, WindowEffectStyle::None)
    }

    /// Returns the active [`WobblyPreset`].
    #[must_use]
    pub const fn preset(&self) -> WobblyPreset {
        self.preset
    }

    /// Updates the [`WobblyPreset`] for all existing and future [`WobblyMesh`] instances.
    pub fn set_preset(&mut self, preset: WobblyPreset) {
        self.preset = preset;
        for mesh in self.meshes.values_mut() {
            mesh.set_preset(preset);
        }
    }

    /// Ensures a [`WobblyMesh`] exists for `window_id` and updates its logical rectangle.
    pub fn ensure_window(&mut self, window_id: u64, rect: LogicalRect) -> &mut WobblyMesh {
        let preset = self.preset;
        let mesh = self
            .meshes
            .entry(window_id)
            .or_insert_with(|| WobblyMesh::new(rect, preset));
        mesh.set_rect(rect);
        mesh
    }

    /// Removes all tracked state for `window_id`.
    pub fn remove_window(&mut self, window_id: u64) {
        self.meshes.remove(&window_id);
        self.effects.remove(&window_id);
    }

    /// Starts a wobbly drag on `window_id` at `(grab_x, grab_y)`.
    pub fn begin_drag(&mut self, window_id: u64, rect: LogicalRect, grab_x: f32, grab_y: f32) {
        if self.effect_style == WindowEffectStyle::None {
            return;
        }
        let mesh = self.ensure_window(window_id, rect);
        mesh.begin_drag(grab_x, grab_y);
    }

    /// Updates the pointer grab target for `window_id`.
    pub fn move_grab(&mut self, window_id: u64, x: f32, y: f32) {
        if self.effect_style == WindowEffectStyle::None {
            return;
        }
        if let Some(mesh) = self.meshes.get_mut(&window_id) {
            mesh.move_grab(x, y);
        }
    }

    /// Ends any active drag on `window_id`, allowing its spring mesh to settle.
    pub fn end_drag(&mut self, window_id: u64) {
        if let Some(mesh) = self.meshes.get_mut(&window_id) {
            mesh.end_drag();
        }
    }

    /// Triggers an open effect for `window_id` using the active [`WindowEffectStyle`].
    pub fn trigger_open(&mut self, window_id: u64, rect: LogicalRect) {
        if self.effect_style == WindowEffectStyle::None {
            return;
        }
        let style = match self.effect_style {
            WindowEffectStyle::Wobbly => WindowEffectStyle::JellyBounce,
            other => other,
        };
        self.effects.insert(
            window_id,
            ActiveWindowEffect {
                window_id,
                style,
                phase: WindowEffectPhase::Open,
                rect,
                dock_point: (rect.x + rect.w * 0.5, rect.y + rect.h),
                elapsed_secs: 0.0,
                duration_secs: 0.24,
            },
        );
    }

    /// Triggers a minimize effect (defaulting to [`WindowEffectStyle::MagicLamp`] when wobbly is selected).
    pub fn trigger_minimize(&mut self, window_id: u64, rect: LogicalRect, dock_point: (f32, f32)) {
        if self.effect_style == WindowEffectStyle::None {
            return;
        }
        let style = match self.effect_style {
            WindowEffectStyle::Wobbly => WindowEffectStyle::MagicLamp,
            other => other,
        };
        self.effects.insert(
            window_id,
            ActiveWindowEffect {
                window_id,
                style,
                phase: WindowEffectPhase::Minimize,
                rect,
                dock_point,
                elapsed_secs: 0.0,
                duration_secs: 0.28,
            },
        );
    }

    /// Triggers a close effect (defaulting to [`WindowEffectStyle::BurnDissolve`] when selected,
    /// or [`WindowEffectStyle::ZoomFade`] for general effects).
    pub fn trigger_close(&mut self, window_id: u64, rect: LogicalRect) {
        if self.effect_style == WindowEffectStyle::None {
            return;
        }
        let style = match self.effect_style {
            WindowEffectStyle::Wobbly => WindowEffectStyle::ZoomFade,
            other => other,
        };
        self.effects.insert(
            window_id,
            ActiveWindowEffect {
                window_id,
                style,
                phase: WindowEffectPhase::Close,
                rect,
                dock_point: (rect.x + rect.w * 0.5, rect.y + rect.h),
                elapsed_secs: 0.0,
                duration_secs: 0.26,
            },
        );
    }

    /// Advances all active [`WobblyMesh`] simulations and transient effects by `dt_secs`.
    /// Returns `true` if any animation or wobble remains active.
    pub fn step(&mut self, dt_secs: f32) -> bool {
        let mut any_active = false;
        for mesh in self.meshes.values_mut() {
            if mesh.step(dt_secs) {
                any_active = true;
            }
        }

        let dt = dt_secs.max(0.0);
        let mut finished = Vec::new();
        for (&id, effect) in &mut self.effects {
            effect.elapsed_secs += dt;
            if effect.progress() >= 1.0 {
                finished.push(id);
            } else {
                any_active = true;
            }
        }
        for id in finished {
            self.effects.remove(&id);
        }

        any_active
    }

    /// Returns the [`WobblyMesh`] for `window_id`, if tracked.
    #[must_use]
    pub fn mesh_for(&self, window_id: u64) -> Option<&WobblyMesh> {
        self.meshes.get(&window_id)
    }

    /// Returns the active transient [`ActiveWindowEffect`] for `window_id`, if any.
    #[must_use]
    pub fn active_effect(&self, window_id: u64) -> Option<&ActiveWindowEffect> {
        self.effects.get(&window_id)
    }
}

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn smoothstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Interleaved-free GLES-ready mesh buffers (`positions`, `uvs`, `indices`) for the 4×4
/// [`WobblyMesh`] control-point grid (16 vertices, 54 `u16` triangle indices).
#[derive(Debug, Clone, PartialEq)]
pub struct GlesWobblyMeshData {
    /// Flattened `(x, y)` vertex positions (`2 * 16 = 32` floats).
    pub positions: Vec<f32>,
    /// Flattened `(u, v)` texture coordinates (`2 * 16 = 32` floats).
    pub uvs: Vec<f32>,
    /// Triangle-list indices referencing `0..16` (`3×3` quads × `6` indices = `54`).
    pub indices: Vec<u16>,
}

impl GlesWobblyMeshData {
    /// Builds GLES upload buffers from a [`WobblyMesh`]'s 16 control points.
    #[must_use]
    pub fn from_mesh(mesh: &WobblyMesh) -> Self {
        Self::from_nodes(mesh.control_points())
    }

    /// Builds GLES upload buffers directly from a 4×4 array of [`WobblyNode`]s.
    #[must_use]
    pub fn from_nodes(nodes: &[WobblyNode; WOBBLY_CONTROL_POINTS]) -> Self {
        let mut positions = Vec::with_capacity(WOBBLY_CONTROL_POINTS * 2);
        let mut uvs = Vec::with_capacity(WOBBLY_CONTROL_POINTS * 2);
        for node in nodes {
            positions.push(node.pos_x);
            positions.push(node.pos_y);
            uvs.push(node.u);
            uvs.push(node.v);
        }

        let mut indices = Vec::with_capacity(WOBBLY_INDEX_COUNT);
        for row in 0..(WOBBLY_GRID_ROWS - 1) {
            for col in 0..(WOBBLY_GRID_COLS - 1) {
                let tl = (row * WOBBLY_GRID_COLS + col) as u16;
                let tr = (row * WOBBLY_GRID_COLS + (col + 1)) as u16;
                let bl = ((row + 1) * WOBBLY_GRID_COLS + col) as u16;
                let br = ((row + 1) * WOBBLY_GRID_COLS + (col + 1)) as u16;
                indices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
            }
        }

        Self {
            positions,
            uvs,
            indices,
        }
    }

    /// Number of unique vertices (`16` for a 4×4 grid).
    #[must_use]
    pub fn vertex_count(&self) -> usize {
        self.positions.len() / 2
    }

    /// Number of triangle-list indices (`54` for `3×3` quads).
    #[must_use]
    pub fn index_count(&self) -> usize {
        self.indices.len()
    }
}

/// OpenGL ES 2.0/3.0 renderer compiling [`WOBBLY_MESH_VERT`] / [`WOBBLY_MESH_FRAG`] via
/// Smithay's [`smithay::backend::renderer::gles::ffi::Gles2`] bindings and drawing deformed
/// [`GlesWobblyMeshData`] quads.
pub struct GlesWobblyRenderer {
    gl: Option<smithay::backend::renderer::gles::ffi::Gles2>,
    program: u32,
}

impl Default for GlesWobblyRenderer {
    fn default() -> Self {
        Self::uninitialized()
    }
}

impl GlesWobblyRenderer {
    /// Creates an uninitialized placeholder renderer (safe in headless tests without GL).
    #[must_use]
    pub fn uninitialized() -> Self {
        Self {
            gl: None,
            program: 0,
        }
    }

    /// Compiles and links [`WOBBLY_MESH_VERT`] and [`WOBBLY_MESH_FRAG`] on the provided `gl` context.
    pub fn compile(gl: smithay::backend::renderer::gles::ffi::Gles2) -> Result<Self, String> {
        use smithay::backend::renderer::gles::ffi;

        let vert = compile_wobbly_shader(&gl, ffi::VERTEX_SHADER, WOBBLY_MESH_VERT)?;
        let frag = match compile_wobbly_shader(&gl, ffi::FRAGMENT_SHADER, WOBBLY_MESH_FRAG) {
            Ok(id) => id,
            Err(err) => {
                unsafe { gl.DeleteShader(vert) };
                return Err(err);
            }
        };

        let program = unsafe {
            let prog = gl.CreateProgram();
            gl.AttachShader(prog, vert);
            gl.AttachShader(prog, frag);
            gl.LinkProgram(prog);
            gl.DeleteShader(vert);
            gl.DeleteShader(frag);

            let mut status = 0i32;
            gl.GetProgramiv(prog, ffi::LINK_STATUS, &mut status);
            if status == 0 {
                let mut len = 0i32;
                gl.GetProgramiv(prog, ffi::INFO_LOG_LENGTH, &mut len);
                let mut buf = vec![0u8; len.max(1) as usize];
                gl.GetProgramInfoLog(prog, buf.len() as i32, &mut len, buf.as_mut_ptr().cast());
                gl.DeleteProgram(prog);
                let msg = String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned();
                return Err(format!("wobbly GLSL program link failed: {msg}"));
            }
            prog
        };

        Ok(Self {
            gl: Some(gl),
            program,
        })
    }

    /// Returns `true` if the GLES shader program is compiled and ready to draw.
    #[must_use]
    pub fn is_compiled(&self) -> bool {
        self.program != 0 && self.gl.is_some()
    }

    /// Draws `mesh_data` textured with `texture_id` using the compiled wobbly GLSL program.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_mesh(
        &self,
        mesh_data: &GlesWobblyMeshData,
        texture_id: u32,
        projection: &[f32; 16],
        opacity: f32,
        burn_progress: f32,
        ember_width: f32,
    ) -> Result<(), String> {
        use smithay::backend::renderer::gles::ffi;

        let gl = self
            .gl
            .as_ref()
            .ok_or_else(|| "GlesWobblyRenderer is not initialized".to_string())?;
        if self.program == 0 {
            return Err("GlesWobblyRenderer shader program is missing".to_string());
        }
        if mesh_data.positions.len() != WOBBLY_CONTROL_POINTS * 2
            || mesh_data.uvs.len() != WOBBLY_CONTROL_POINTS * 2
            || mesh_data.indices.is_empty()
        {
            return Err("invalid GlesWobblyMeshData buffer lengths".to_string());
        }

        unsafe {
            gl.UseProgram(self.program);

            let proj_loc = gl.GetUniformLocation(self.program, c"u_projection".as_ptr());
            if proj_loc >= 0 {
                gl.UniformMatrix4fv(proj_loc, 1, ffi::FALSE, projection.as_ptr());
            }
            let tex_loc = gl.GetUniformLocation(self.program, c"u_tex".as_ptr());
            if tex_loc >= 0 {
                gl.ActiveTexture(ffi::TEXTURE0);
                gl.BindTexture(ffi::TEXTURE_2D, texture_id);
                gl.Uniform1i(tex_loc, 0);
            }
            let opacity_loc = gl.GetUniformLocation(self.program, c"u_opacity".as_ptr());
            if opacity_loc >= 0 {
                gl.Uniform1f(opacity_loc, opacity.clamp(0.0, 1.0));
            }
            let burn_loc = gl.GetUniformLocation(self.program, c"u_burn_progress".as_ptr());
            if burn_loc >= 0 {
                gl.Uniform1f(burn_loc, burn_progress.clamp(0.0, 1.0));
            }
            let ember_loc = gl.GetUniformLocation(self.program, c"u_ember_width".as_ptr());
            if ember_loc >= 0 {
                gl.Uniform1f(ember_loc, ember_width.max(0.0));
            }

            let pos_loc = gl.GetAttribLocation(self.program, c"a_pos".as_ptr());
            let uv_loc = gl.GetAttribLocation(self.program, c"a_uv".as_ptr());
            if pos_loc >= 0 {
                gl.EnableVertexAttribArray(pos_loc as u32);
                gl.VertexAttribPointer(
                    pos_loc as u32,
                    2,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    mesh_data.positions.as_ptr().cast(),
                );
            }
            if uv_loc >= 0 {
                gl.EnableVertexAttribArray(uv_loc as u32);
                gl.VertexAttribPointer(
                    uv_loc as u32,
                    2,
                    ffi::FLOAT,
                    ffi::FALSE,
                    0,
                    mesh_data.uvs.as_ptr().cast(),
                );
            }

            gl.DrawElements(
                ffi::TRIANGLES,
                mesh_data.indices.len() as i32,
                ffi::UNSIGNED_SHORT,
                mesh_data.indices.as_ptr().cast(),
            );

            if pos_loc >= 0 {
                gl.DisableVertexAttribArray(pos_loc as u32);
            }
            if uv_loc >= 0 {
                gl.DisableVertexAttribArray(uv_loc as u32);
            }
            gl.BindTexture(ffi::TEXTURE_2D, 0);
            gl.UseProgram(0);
        }
        Ok(())
    }
}

impl Drop for GlesWobblyRenderer {
    fn drop(&mut self) {
        if self.program != 0
            && let Some(gl) = self.gl.take()
        {
            unsafe {
                gl.DeleteProgram(self.program);
            }
            self.program = 0;
        }
    }
}

fn compile_wobbly_shader(
    gl: &smithay::backend::renderer::gles::ffi::Gles2,
    shader_type: smithay::backend::renderer::gles::ffi::types::GLenum,
    source: &str,
) -> Result<u32, String> {
    use smithay::backend::renderer::gles::ffi;

    unsafe {
        let shader = gl.CreateShader(shader_type);
        let ptr = source.as_ptr().cast();
        let len = source.len() as i32;
        gl.ShaderSource(shader, 1, &ptr, &len);
        gl.CompileShader(shader);

        let mut status = 0i32;
        gl.GetShaderiv(shader, ffi::COMPILE_STATUS, &mut status);
        if status == 0 {
            let mut log_len = 0i32;
            gl.GetShaderiv(shader, ffi::INFO_LOG_LENGTH, &mut log_len);
            let mut buf = vec![0u8; log_len.max(1) as usize];
            gl.GetShaderInfoLog(
                shader,
                buf.len() as i32,
                &mut log_len,
                buf.as_mut_ptr().cast(),
            );
            gl.DeleteShader(shader);
            let msg = String::from_utf8_lossy(&buf[..log_len.max(0) as usize]).into_owned();
            return Err(format!("wobbly GLSL shader compile failed: {msg}"));
        }
        Ok(shader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ipc::handle_request, state::CompositorState};
    use krystal_protocol::ipc::IpcRequest;
    use serde_json::json;
    use smithay::reexports::wayland_server::Display;

    #[test]
    fn effect_style_serde_labels_and_cli_parsing() {
        assert_eq!(WindowEffectStyle::all().len(), 6);
        for style in WindowEffectStyle::all() {
            assert!(!style.label().is_empty());
            let json = serde_json::to_string(style).expect("serialize effect style");
            let expected = format!("\"{}\"", style.as_str());
            assert_eq!(json, expected);
            let parsed: WindowEffectStyle =
                serde_json::from_str(&json).expect("deserialize effect style");
            assert_eq!(parsed, *style);
            assert_eq!(
                WindowEffectStyle::from_cli_str(style.as_str()),
                Some(*style)
            );
        }
    }

    #[test]
    fn wobbly_mesh_oscillates_during_drag_and_settles_after_release() {
        let rect = LogicalRect::new(100.0, 100.0, 400.0, 300.0);
        let mut mesh = WobblyMesh::new(rect, WobblyPreset::ClassicCompiz);
        assert!(!mesh.is_wobbling());

        mesh.begin_drag(120.0, 110.0);
        assert!(mesh.is_grabbed());

        // Move pointer sharply right and down; unpinned corners must lag behind rest.
        mesh.move_grab(220.0, 170.0);
        assert!(mesh.step(0.016));

        let pts = mesh.control_points();
        assert_eq!(pts.len(), WOBBLY_CONTROL_POINTS);
        // Bottom-right corner (index 15) should lag behind its new rest position.
        let br = pts[15];
        assert!(
            (br.pos_x - br.rest_x).abs() > 1.0,
            "expected unpinned corner to lag during drag, got dx={}",
            br.pos_x - br.rest_x
        );

        // Release and step until settled cleanly to zero velocity.
        mesh.end_drag();
        assert!(!mesh.is_grabbed());

        let mut settled = false;
        for _ in 0..240 {
            if !mesh.step(1.0 / 60.0) {
                settled = true;
                break;
            }
        }
        assert!(settled, "wobbly mesh should settle after release");
        assert!(!mesh.is_wobbling());
        for node in mesh.control_points() {
            assert_eq!(node.vel_x, 0.0);
            assert_eq!(node.vel_y, 0.0);
            assert!((node.pos_x - node.rest_x).abs() < 1e-4);
            assert!((node.pos_y - node.rest_y).abs() < 1e-4);
        }

        let verts = mesh.sample_deformed_vertices();
        assert_eq!(verts.len(), WOBBLY_DEFORMED_VERTEX_COUNT);
        assert_eq!(verts[0].u, 0.0);
        assert_eq!(verts[0].v, 0.0);
    }

    #[test]
    fn magic_lamp_jelly_bounce_and_burn_dissolve_curves() {
        let rect = LogicalRect::new(200.0, 100.0, 500.0, 400.0);
        let dock = (450.0, 1080.0);

        let lamp_start = MagicLampTransform::evaluate(rect, dock, 0.0);
        let lamp_mid = MagicLampTransform::evaluate(rect, dock, 0.5);
        let lamp_end = MagicLampTransform::evaluate(rect, dock, 1.0);
        assert_eq!(lamp_start.vertices.len(), WOBBLY_DEFORMED_VERTEX_COUNT);
        assert_eq!(lamp_start.opacity, 1.0);
        assert!(lamp_mid.opacity > 0.0 && lamp_mid.opacity <= 1.0);
        assert_eq!(lamp_end.opacity, 0.0);
        // At t=1.0 all vertices converge to dock_point.
        for v in &lamp_end.vertices {
            assert!((v.x - dock.0).abs() < 1e-3);
            assert!((v.y - dock.1).abs() < 1e-3);
        }

        let jelly_peak = JellyBounceTransform::evaluate(0.125);
        let jelly_end = JellyBounceTransform::evaluate(1.0);
        assert!((jelly_peak.scale_x - 1.0).abs() > 0.05);
        assert!((jelly_peak.scale_y - 1.0).abs() > 0.04);
        assert_eq!(jelly_end.scale_x, 1.0);
        assert_eq!(jelly_end.scale_y, 1.0);
        assert_eq!(jelly_end.opacity, 1.0);

        let burn_start = BurnDissolveTransform::evaluate(0.0);
        let burn_mid = BurnDissolveTransform::evaluate(0.5);
        let burn_end = BurnDissolveTransform::evaluate(1.0);
        assert_eq!(burn_start.burn_threshold, 0.0);
        assert_eq!(burn_start.opacity, 1.0);
        assert!(burn_mid.heat_glow > 0.9);
        assert!(burn_mid.ember_width > 0.0);
        assert_eq!(burn_end.burn_threshold, 1.0);
        assert_eq!(burn_end.opacity, 0.0);
    }

    #[test]
    fn glsl_shaders_are_valid_gles_100() {
        for (name, src, reqs) in [
            (
                "WOBBLY_MESH_VERT",
                WOBBLY_MESH_VERT,
                &[
                    "#version 100",
                    "attribute vec2 a_pos",
                    "attribute vec2 a_uv",
                    "gl_Position",
                ][..],
            ),
            (
                "WOBBLY_MESH_FRAG",
                WOBBLY_MESH_FRAG,
                &[
                    "#version 100",
                    "precision mediump float;",
                    "u_burn_progress",
                    "gl_FragColor",
                ][..],
            ),
        ] {
            assert!(src.contains("void main()"), "{name} missing main");
            assert_eq!(
                src.chars().filter(|&c| c == '{').count(),
                src.chars().filter(|&c| c == '}').count(),
                "{name} unbalanced braces"
            );
            for sym in reqs {
                assert!(src.contains(sym), "{name} missing `{sym}`");
            }
        }
    }

    #[test]
    fn ipc_compositor_effects_set_round_trip() {
        let display = Display::<CompositorState>::new().expect("display");
        let mut state = CompositorState::new(&display.handle());

        let req = IpcRequest::new(
            1,
            "compositor.effects.set",
            json!({
                "effect": "magic_lamp",
                "preset": "super_jelly"
            }),
        );
        let resp = handle_request(&mut state, &req);
        let result = resp.result.expect("effects.set ok");
        assert_eq!(result["effect"], "magic_lamp");
        assert_eq!(result["label"], "Magic Lamp");
        assert_eq!(result["enabled"], true);
        assert_eq!(result["preset"], "super_jelly");
        assert_eq!(
            state.wobbly_manager.effect_style(),
            WindowEffectStyle::MagicLamp
        );
        assert_eq!(state.wobbly_manager.preset(), WobblyPreset::SuperJelly);

        // Custom physics override via IPC.
        let custom_req = IpcRequest::new(
            2,
            "compositor.effects.set",
            json!({
                "effect": "wobbly",
                "stiffness": 310.0,
                "friction": 14.0,
                "max_offset_px": 48.0
            }),
        );
        let custom_resp = handle_request(&mut state, &custom_req);
        let custom_res = custom_resp.result.expect("custom effects.set ok");
        assert_eq!(custom_res["effect"], "wobbly");
        assert_eq!(custom_res["preset"], "custom");
        assert_eq!(custom_res["stiffness"], 310.0);
        assert_eq!(custom_res["friction"], 14.0);
        assert_eq!(custom_res["max_offset_px"], 48.0);
    }

    #[test]
    fn gles_wobbly_mesh_data_generates_deformed_4x4_buffers() {
        let rect = LogicalRect::new(50.0, 80.0, 320.0, 240.0);
        let mut mesh = WobblyMesh::new(rect, WobblyPreset::SuperJelly);
        mesh.begin_drag(60.0, 90.0);
        mesh.move_grab(160.0, 140.0);
        assert!(mesh.step(0.016));

        let data = GlesWobblyMeshData::from_mesh(&mesh);
        assert_eq!(data.vertex_count(), WOBBLY_CONTROL_POINTS);
        assert_eq!(data.positions.len(), WOBBLY_CONTROL_POINTS * 2);
        assert_eq!(data.uvs.len(), WOBBLY_CONTROL_POINTS * 2);
        assert_eq!(data.index_count(), WOBBLY_INDEX_COUNT);

        for &idx in &data.indices {
            assert!((idx as usize) < WOBBLY_CONTROL_POINTS);
        }
        for &uv in &data.uvs {
            assert!((0.0..=1.0).contains(&uv));
        }
        // Bottom-right corner should reflect deformation lag relative to the moved rest rect.
        let br_x = data.positions[(WOBBLY_CONTROL_POINTS - 1) * 2];
        let br_rest_x = mesh.control_points()[WOBBLY_CONTROL_POINTS - 1].rest_x;
        assert!((br_x - br_rest_x).abs() > 1.0);

        let renderer = GlesWobblyRenderer::uninitialized();
        assert!(!renderer.is_compiled());
    }
}
