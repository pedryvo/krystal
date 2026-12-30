use anyhow::{Context, Result};
use plugin_host::{
    BridgedWidgetKind, PluginManifest, PluginSlot, SemanticSpacing, WidgetBridge, WidgetNode,
};
use serde::{Deserialize, Serialize};
use theme_engine::{
    RasterizedText, RenderContext, RenderRect, ScaledMetrics, SemanticSurface, SemanticWidget,
    TextEngine, TextStyle, ThemeManifest, ThemeRenderer, VectorThemeRenderer,
    vector::parse_hex_color,
};
use tiny_skia::{Color, Paint, Pixmap, PixmapPaint, PremultipliedColorU8, Rect, Transform};

const DEFAULT_LOGICAL_WIDTH: u32 = 1280;
const DEFAULT_LOGICAL_HEIGHT: u32 = 800;

/// Playback transport state for the Amarok player.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackState {
    Playing,
    Paused,
    Stopped,
}

/// Top-bar transport and quick-search state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportState {
    pub playback: PlaybackState,
    pub position_secs: u32,
    pub duration_secs: u32,
    pub volume: f32,
    pub search_query: String,
}

impl Default for TransportState {
    fn default() -> Self {
        Self {
            playback: PlaybackState::Stopped,
            position_secs: 0,
            duration_secs: 0,
            volume: 0.75,
            search_query: String::new(),
        }
    }
}

impl TransportState {
    /// Returns seek progress clamped to `0.0..=1.0`.
    pub fn seek_progress(&self) -> f32 {
        if self.duration_secs == 0 {
            return 0.0;
        }
        (self.position_secs as f32 / self.duration_secs as f32).clamp(0.0, 1.0)
    }

    /// Formats `position_secs / duration_secs` as `MM:SS / MM:SS`.
    pub fn formatted_time(&self) -> String {
        format!(
            "{} / {}",
            format_duration(self.position_secs),
            format_duration(self.duration_secs)
        )
    }
}

/// Kind of node in the Collection tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionNodeKind {
    Artist,
    Album,
    Genre,
    Folder,
}

/// Hierarchical item in the left-pane Collection tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectionNode {
    pub id: String,
    pub label: String,
    pub kind: CollectionNodeKind,
    pub expanded: bool,
    pub children: Vec<CollectionNode>,
}

/// Single track row in the center Playlist table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackEntry {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u32,
    pub playing: bool,
}

impl TrackEntry {
    /// Formats track duration as `M:SS`.
    pub fn formatted_duration(&self) -> String {
        format_duration(self.duration_secs)
    }
}

/// Plugin widget bound to `PluginSlot::AmarokPanel` inside the Context pane.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AmarokPluginSlot {
    pub plugin_id: String,
    pub title: String,
    pub slot: PluginSlot,
    pub icon: String,
    pub content: WidgetNode,
}

impl AmarokPluginSlot {
    /// Creates an [`AmarokPluginSlot`] from a validated [`PluginManifest`] if its slot is
    /// [`PluginSlot::AmarokPanel`].
    pub fn from_manifest(manifest: &PluginManifest, content: WidgetNode) -> Option<Self> {
        if manifest.extension.slot != PluginSlot::AmarokPanel {
            return None;
        }
        Some(Self {
            plugin_id: manifest.plugin.id.clone(),
            title: manifest.plugin.name.clone(),
            slot: manifest.extension.slot,
            icon: manifest.plugin.icon.clone(),
            content,
        })
    }

    /// Default `lyrics-story` plugin slot content for the Context pane.
    pub fn default_lyrics_story() -> Self {
        Self {
            plugin_id: "org.krystal.lyrics-story".to_string(),
            title: "Lyrics & Track Story".to_string(),
            slot: PluginSlot::AmarokPanel,
            icon: "view-media-lyrics".to_string(),
            content: WidgetNode::Column {
                spacing: SemanticSpacing::Compact,
                children: vec![
                    WidgetNode::Label {
                        text: "Midnight signals over copper wires...".to_string(),
                        muted: false,
                        monospace: false,
                    },
                    WidgetNode::Label {
                        text: "Recorded in 2005; remastered for Krystal.".to_string(),
                        muted: true,
                        monospace: false,
                    },
                ],
            },
        }
    }

    /// Default `auto-playlist-mood` plugin slot content for the Context pane.
    pub fn default_auto_playlist_mood() -> Self {
        Self {
            plugin_id: "org.krystal.auto-playlist-mood".to_string(),
            title: "Auto Playlist Mood".to_string(),
            slot: PluginSlot::AmarokPanel,
            icon: "media-playlist-shuffle".to_string(),
            content: WidgetNode::Row {
                spacing: SemanticSpacing::Compact,
                children: vec![
                    WidgetNode::Label {
                        text: "Mood: Focus / Synthwave".to_string(),
                        muted: false,
                        monospace: false,
                    },
                    WidgetNode::Button {
                        id: "mood.generate".to_string(),
                        label: "Queue Mix".to_string(),
                        enabled: true,
                        primary: true,
                    },
                ],
            },
        }
    }
}

/// Physical pixel bounds for the top-bar transport controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportLayout {
    pub prev: RenderRect,
    pub play_pause: RenderRect,
    pub stop: RenderRect,
    pub next: RenderRect,
    pub seek_bar: RenderRect,
    pub time_label: RenderRect,
    pub volume_bar: RenderRect,
}

/// Physical pixel bounds for one `PluginSlot::AmarokPanel` card in the Context pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginSlotLayout {
    pub plugin_id: String,
    pub card_rect: RenderRect,
    pub header_rect: RenderRect,
    pub content_rect: RenderRect,
}

/// Complete physical-pixel layout for Amarok's classic 3-pane window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AmarokLayout {
    pub total_bounds: RenderRect,
    pub top_bar: RenderRect,
    pub quick_search: RenderRect,
    pub transport_controls: TransportLayout,
    pub left_pane: RenderRect,
    pub collection_pane: RenderRect,
    pub context_pane: RenderRect,
    pub album_art_rect: RenderRect,
    pub track_info_rect: RenderRect,
    pub plugin_slots: Vec<PluginSlotLayout>,
    pub playlist_pane: RenderRect,
    pub playlist_header: RenderRect,
    pub playlist_rows: Vec<RenderRect>,
}

/// Stateful Amarok 1.4-inspired 3-pane UI renderer.
pub struct AmarokUiState {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    scale_factor: f32,
    logical_width: u32,
    logical_height: u32,
    pub transport: TransportState,
    pub collection: Vec<CollectionNode>,
    pub playlist: Vec<TrackEntry>,
    pub active_track_index: Option<usize>,
    pub plugin_panels: Vec<AmarokPluginSlot>,
}

impl AmarokUiState {
    /// Creates an empty [`AmarokUiState`] for the given theme, scale factor, and logical size.
    pub fn new(
        manifest: ThemeManifest,
        scale_factor: f32,
        logical_width: u32,
        logical_height: u32,
    ) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        Self {
            manifest,
            renderer,
            text_engine,
            scale_factor: sanitize_scale(scale_factor),
            logical_width: logical_width.max(320),
            logical_height: logical_height.max(240),
            transport: TransportState::default(),
            collection: Vec::new(),
            playlist: Vec::new(),
            active_track_index: None,
            plugin_panels: Vec::new(),
        }
    }

    /// Creates an [`AmarokUiState`] pre-populated with sample collection, playlist, transport,
    /// and the two `PluginSlot::AmarokPanel` slots (`lyrics-story` and `auto-playlist-mood`).
    pub fn with_demo_data(
        manifest: ThemeManifest,
        scale_factor: f32,
        logical_width: u32,
        logical_height: u32,
    ) -> Self {
        let mut state = Self::new(manifest, scale_factor, logical_width, logical_height);
        state.transport = TransportState {
            playback: PlaybackState::Playing,
            position_secs: 84,
            duration_secs: 225,
            volume: 0.78,
            search_query: String::new(),
        };
        state.collection = vec![
            CollectionNode {
                id: "artist-1".to_string(),
                label: "Boards of Canada".to_string(),
                kind: CollectionNodeKind::Artist,
                expanded: true,
                children: vec![
                    CollectionNode {
                        id: "album-1".to_string(),
                        label: "Music Has the Right to Children (1998)".to_string(),
                        kind: CollectionNodeKind::Album,
                        expanded: false,
                        children: Vec::new(),
                    },
                    CollectionNode {
                        id: "album-2".to_string(),
                        label: "Geogaddi (2002)".to_string(),
                        kind: CollectionNodeKind::Album,
                        expanded: false,
                        children: Vec::new(),
                    },
                ],
            },
            CollectionNode {
                id: "artist-2".to_string(),
                label: "Aphex Twin".to_string(),
                kind: CollectionNodeKind::Artist,
                expanded: true,
                children: vec![CollectionNode {
                    id: "album-3".to_string(),
                    label: "Selected Ambient Works 85-92".to_string(),
                    kind: CollectionNodeKind::Album,
                    expanded: false,
                    children: Vec::new(),
                }],
            },
        ];
        state.playlist = vec![
            TrackEntry {
                id: "trk-1".to_string(),
                title: "Roygbiv".to_string(),
                artist: "Boards of Canada".to_string(),
                album: "Music Has the Right to Children".to_string(),
                duration_secs: 151,
                playing: false,
            },
            TrackEntry {
                id: "trk-2".to_string(),
                title: "Xtal".to_string(),
                artist: "Aphex Twin".to_string(),
                album: "Selected Ambient Works 85-92".to_string(),
                duration_secs: 225,
                playing: true,
            },
            TrackEntry {
                id: "trk-3".to_string(),
                title: "Dayvan Cowboy".to_string(),
                artist: "Boards of Canada".to_string(),
                album: "The Campfire Headphase".to_string(),
                duration_secs: 300,
                playing: false,
            },
        ];
        state.active_track_index = Some(1);
        state.plugin_panels = vec![
            AmarokPluginSlot::default_lyrics_story(),
            AmarokPluginSlot::default_auto_playlist_mood(),
        ];
        state
    }

    /// Creates a demo state using the default logical window dimensions (`1280x800`).
    pub fn with_default_demo(manifest: ThemeManifest, scale_factor: f32) -> Self {
        Self::with_demo_data(
            manifest,
            scale_factor,
            DEFAULT_LOGICAL_WIDTH,
            DEFAULT_LOGICAL_HEIGHT,
        )
    }

    /// Returns the active [`ThemeManifest`].
    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    /// Returns the active `scale_factor`.
    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    /// Replaces the active theme manifest and refreshes the vector renderer and text engine.
    pub fn set_theme(&mut self, manifest: ThemeManifest) {
        self.renderer = VectorThemeRenderer::new(manifest.clone());
        self.text_engine = TextEngine::from_manifest(&manifest);
        self.manifest = manifest;
    }

    /// Updates the physical `scale_factor`.
    pub fn set_scale_factor(&mut self, scale_factor: f32) {
        self.scale_factor = sanitize_scale(scale_factor);
    }

    /// Updates logical window dimensions.
    pub fn resize(&mut self, logical_width: u32, logical_height: u32) {
        self.logical_width = logical_width.max(320);
        self.logical_height = logical_height.max(240);
    }

    /// Registers a plugin panel if its slot is [`PluginSlot::AmarokPanel`].
    pub fn register_plugin_panel(&mut self, panel: AmarokPluginSlot) -> bool {
        if panel.slot != PluginSlot::AmarokPanel {
            return false;
        }
        if let Some(existing) = self
            .plugin_panels
            .iter_mut()
            .find(|p| p.plugin_id == panel.plugin_id)
        {
            *existing = panel;
        } else {
            self.plugin_panels.push(panel);
        }
        true
    }

    /// Computes the [`RenderContext`] for the current logical size and `scale_factor`.
    pub fn render_context(&self) -> RenderContext {
        let phys_w = ((self.logical_width as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let phys_h = ((self.logical_height as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        RenderContext::new(self.scale_factor, phys_w, phys_h)
    }

    /// Computes the classic 3-pane Amarok 1.4 layout in physical pixels.
    pub fn compute_layout(&self, ctx: &RenderContext) -> AmarokLayout {
        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let pad = metrics.padding.round().max(4.0) as u32;
        let total_w = ctx.physical_width;
        let total_h = ctx.physical_height;

        let total_bounds = RenderRect {
            x: 0,
            y: 0,
            width: total_w,
            height: total_h,
        };

        let scale = ctx.scale_factor.max(0.5);
        let logical_w = (total_w as f32 / scale).max(1.0);
        let logical_h = (total_h as f32 / scale).max(1.0);
        let pad_logical = pad as f32 / scale;
        let top_bar_h_logical = ctx
            .scale_px_rounded(54.0)
            .max(metrics.panel_height.round() as u32)
            .min(total_h / 3) as f32
            / scale;

        // Pure-Flexbox 3-pane shell layout powered by `wayflex` (zero manual pane math).
        use theme_engine::wayflex::prelude as wf;
        let amarok_tree: wf::Node = wf::col()
            .tw("w-full h-full overflow-hidden")
            .p(pad_logical)
            .gap(pad_logical)
            .children([
                wf::row()
                    .id("amarok.top_bar")
                    .tw("w-full shrink-0")
                    .h(wf::Dim::Px(top_bar_h_logical)),
                wf::row()
                    .tw("flex-1 min-h-0 w-full")
                    .gap(pad_logical)
                    .children([
                        wf::col()
                            .id("amarok.left_pane")
                            .tw("w-[360px] max-w-[42%] shrink-0 h-full")
                            .p(pad_logical)
                            .gap(pad_logical)
                            .children([
                                wf::col()
                                    .id("amarok.collection")
                                    .tw("w-full h-[40%] shrink-0"),
                                wf::col().id("amarok.context").tw("w-full flex-1 min-h-0"),
                            ]),
                        wf::col().id("amarok.playlist").tw("flex-1 min-w-0 h-full"),
                    ]),
            ]);

        let wf_layout = wf::compute_layout(&amarok_tree, logical_w, logical_h, scale);
        let rect_of = |id: &str| -> RenderRect {
            theme_engine::wayflex_ui::physical_to_render_rect(
                wf_layout
                    .physical_rect(wf_layout.find_by_id(id).expect("amarok wayflex pane").rect),
            )
        };

        let top_bar = rect_of("amarok.top_bar");
        let transport_controls = self.compute_transport_layout(ctx, &metrics, top_bar, pad);

        // Quick search occupies the right side of the top bar, leaving space for transport.
        let search_x = transport_controls.volume_bar.x
            + transport_controls.volume_bar.width as i32
            + pad as i32;
        let search_right = top_bar.x + top_bar.width as i32 - pad as i32;
        let quick_search = RenderRect {
            x: search_x,
            y: top_bar.y + pad as i32,
            width: (search_right - search_x).max(0) as u32,
            height: top_bar.height.saturating_sub(pad * 2),
        };

        let left_pane = rect_of("amarok.left_pane");
        let playlist_pane = rect_of("amarok.playlist");
        let collection_pane = rect_of("amarok.collection");
        let context_pane = rect_of("amarok.context");

        let (album_art_rect, track_info_rect, plugin_slots) =
            self.compute_context_layout(ctx, &metrics, context_pane, pad);

        let (playlist_header, playlist_rows) =
            self.compute_playlist_layout(ctx, &metrics, playlist_pane, pad);

        AmarokLayout {
            total_bounds,
            top_bar,
            quick_search,
            transport_controls,
            left_pane,
            collection_pane,
            context_pane,
            album_art_rect,
            track_info_rect,
            plugin_slots,
            playlist_pane,
            playlist_header,
            playlist_rows,
        }
    }

    fn compute_transport_layout(
        &self,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        top_bar: RenderRect,
        pad: u32,
    ) -> TransportLayout {
        let btn_size = top_bar
            .height
            .saturating_sub(pad * 2)
            .min(ctx.scale_px_rounded(36.0))
            .max(16);
        let btn_y = top_bar.y + ((top_bar.height as i32 - btn_size as i32) / 2);
        let gap = (pad / 2).max(2);

        let mut cursor_x = top_bar.x + pad as i32;
        let prev = RenderRect {
            x: cursor_x,
            y: btn_y,
            width: btn_size,
            height: btn_size,
        };
        cursor_x += btn_size as i32 + gap as i32;

        let play_pause = RenderRect {
            x: cursor_x,
            y: btn_y,
            width: btn_size,
            height: btn_size,
        };
        cursor_x += btn_size as i32 + gap as i32;

        let stop = RenderRect {
            x: cursor_x,
            y: btn_y,
            width: btn_size,
            height: btn_size,
        };
        cursor_x += btn_size as i32 + gap as i32;

        let next = RenderRect {
            x: cursor_x,
            y: btn_y,
            width: btn_size,
            height: btn_size,
        };
        cursor_x += btn_size as i32 + pad as i32;

        let bar_h = ctx
            .scale_px_rounded(14.0)
            .max((metrics.base_font_px * 0.9).round() as u32)
            .min(btn_size);
        let bar_y = top_bar.y + ((top_bar.height as i32 - bar_h as i32) / 2);

        let seek_w = ctx.scale_px_rounded(220.0).min(top_bar.width / 4);
        let seek_bar = RenderRect {
            x: cursor_x,
            y: bar_y,
            width: seek_w,
            height: bar_h,
        };
        cursor_x += seek_w as i32 + gap as i32;

        let time_w = ctx.scale_px_rounded(96.0);
        let time_label = RenderRect {
            x: cursor_x,
            y: btn_y,
            width: time_w,
            height: btn_size,
        };
        cursor_x += time_w as i32 + pad as i32;

        let vol_w = ctx.scale_px_rounded(90.0);
        let volume_bar = RenderRect {
            x: cursor_x,
            y: bar_y,
            width: vol_w,
            height: bar_h,
        };

        TransportLayout {
            prev,
            play_pause,
            stop,
            next,
            seek_bar,
            time_label,
            volume_bar,
        }
    }

    fn compute_context_layout(
        &self,
        ctx: &RenderContext,
        metrics: &ScaledMetrics,
        context_pane: RenderRect,
        pad: u32,
    ) -> (RenderRect, RenderRect, Vec<PluginSlotLayout>) {
        let header_h = (metrics.base_font_px * 1.6).round().max(18.0) as u32;
        let content_top = context_pane.y + pad as i32 + header_h as i32 + (pad / 2) as i32;

        let art_size = ctx
            .scale_px_rounded(76.0)
            .min(context_pane.width / 3)
            .min(context_pane.height / 3);
        let album_art_rect = RenderRect {
            x: context_pane.x + pad as i32,
            y: content_top,
            width: art_size,
            height: art_size,
        };

        let info_x = album_art_rect.x + album_art_rect.width as i32 + pad as i32;
        let info_w =
            (context_pane.x + context_pane.width as i32 - pad as i32 - info_x).max(0) as u32;
        let track_info_rect = RenderRect {
            x: info_x,
            y: content_top,
            width: info_w,
            height: art_size,
        };

        let mut plugin_slots = Vec::new();
        let slots_top = album_art_rect.y + album_art_rect.height as i32 + pad as i32;
        let available_h =
            (context_pane.y + context_pane.height as i32 - pad as i32 - slots_top).max(0) as u32;

        if !self.plugin_panels.is_empty() && available_h > 0 {
            let count = self.plugin_panels.len() as u32;
            let total_gaps = pad * count.saturating_sub(1);
            let slot_h = available_h.saturating_sub(total_gaps) / count;
            let slot_w = context_pane.width.saturating_sub(pad * 2);
            let slot_header_h = (metrics.base_font_px * 1.4).round().max(16.0) as u32;

            for (idx, panel) in self.plugin_panels.iter().enumerate() {
                let y = slots_top + (idx as i32) * (slot_h as i32 + pad as i32);
                let card_rect = RenderRect {
                    x: context_pane.x + pad as i32,
                    y,
                    width: slot_w,
                    height: slot_h,
                };
                let header_rect = RenderRect {
                    x: card_rect.x + (pad / 2) as i32,
                    y: card_rect.y + (pad / 2) as i32,
                    width: card_rect.width.saturating_sub(pad),
                    height: slot_header_h.min(card_rect.height),
                };
                let content_y = header_rect.y + header_rect.height as i32 + (pad / 2) as i32;
                let content_h =
                    (card_rect.y + card_rect.height as i32 - (pad / 2) as i32 - content_y).max(0)
                        as u32;
                let content_rect = RenderRect {
                    x: card_rect.x + (pad / 2) as i32,
                    y: content_y,
                    width: card_rect.width.saturating_sub(pad),
                    height: content_h,
                };
                plugin_slots.push(PluginSlotLayout {
                    plugin_id: panel.plugin_id.clone(),
                    card_rect,
                    header_rect,
                    content_rect,
                });
            }
        }

        (album_art_rect, track_info_rect, plugin_slots)
    }

    fn compute_playlist_layout(
        &self,
        _ctx: &RenderContext,
        metrics: &ScaledMetrics,
        playlist_pane: RenderRect,
        pad: u32,
    ) -> (RenderRect, Vec<RenderRect>) {
        let header_h = (metrics.base_font_px * 1.9).round().max(24.0) as u32;
        let playlist_header = RenderRect {
            x: playlist_pane.x + pad as i32,
            y: playlist_pane.y + pad as i32,
            width: playlist_pane.width.saturating_sub(pad * 2),
            height: header_h.min(playlist_pane.height),
        };

        let row_h = (metrics.base_font_px * 1.8).round().max(22.0) as u32;
        let row_gap = (pad / 3).max(2);
        let mut cursor_y = playlist_header.y + playlist_header.height as i32 + row_gap as i32;
        let bottom_limit = playlist_pane.y + playlist_pane.height as i32 - pad as i32;

        let mut playlist_rows = Vec::with_capacity(self.playlist.len());
        for _ in &self.playlist {
            if cursor_y + row_h as i32 > bottom_limit {
                break;
            }
            playlist_rows.push(RenderRect {
                x: playlist_header.x,
                y: cursor_y,
                width: playlist_header.width,
                height: row_h,
            });
            cursor_y += row_h as i32 + row_gap as i32;
        }

        (playlist_header, playlist_rows)
    }

    /// Renders the complete 3-pane Amarok UI into an offscreen physical-pixel `Pixmap`.
    pub fn render_offscreen(&mut self) -> Result<Pixmap> {
        let ctx = self.render_context();
        let layout = self.compute_layout(&ctx);
        let metrics = self.renderer.scaled_metrics(&ctx);
        let text_rgba = parse_hex_rgba(&self.manifest.colors.text)?;
        let panel_rgba = parse_hex_rgba(&self.manifest.colors.panel)?;
        let muted_rgba = blend_rgba(text_rgba, panel_rgba, 0.35);

        let mut canvas = self
            .renderer
            .render_surface_to_pixmap(
                &ctx,
                SemanticSurface::WindowFrame { active: true },
                layout.total_bounds,
            )
            .context("failed to render Amarok window frame")?;

        self.render_top_bar(&mut canvas, &ctx, &layout, &metrics, text_rgba, muted_rgba)?;
        self.render_left_pane(&mut canvas, &ctx, &layout, &metrics, text_rgba, muted_rgba)?;
        self.render_playlist_pane(&mut canvas, &ctx, &layout, &metrics, text_rgba, muted_rgba)?;
        self.render_eq_visualizer_strip(&mut canvas, &ctx, &layout)?;

        Ok(canvas)
    }

    /// Draws a sleek 10-band PipeWire LED equalizer deck along the bottom of the playlist pane.
    fn render_eq_visualizer_strip(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &AmarokLayout,
    ) -> Result<()> {
        let pane = layout.playlist_pane;
        let eq_h = ctx.scale_px_rounded(124.0);
        if pane.width < ctx.scale_px_rounded(220.0)
            || pane.height < eq_h + ctx.scale_px_rounded(80.0)
        {
            return Ok(());
        }
        let pad = ctx.scale_px_rounded(12.0) as f32;
        let x = pane.x as f32 + pad;
        let y = (pane.y + pane.height as i32) as f32 - eq_h as f32 - pad;
        let w = (pane.width as f32 - pad * 2.0).max(40.0);
        let h = eq_h as f32;
        let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
        let r = if is_metro {
            0.0
        } else {
            10.0 * ctx.scale_factor
        };

        if is_metro {
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                dst,
                x,
                y,
                w,
                h,
                0.0,
                tiny_skia::Color::from_rgba8(20, 24, 32, 248),
                tiny_skia::Color::from_rgba8(14, 18, 24, 248),
                Some((tiny_skia::Color::from_rgba8(56, 68, 86, 255), 1.0)),
            );
        } else {
            theme_engine::aero_kit::draw_aero_frame(
                dst,
                x,
                y,
                w,
                h,
                r,
                tiny_skia::Color::from_rgba8(20, 52, 86, 236),
                tiny_skia::Color::from_rgba8(10, 26, 46, 246),
                ctx.scale_factor,
                52,
            );
        }

        let title = self.text_engine.rasterize_text(
            "PipeWire 10-Band Equalizer",
            ctx.scale_factor * 0.9,
            self.manifest.text.hinting_mode,
            [214, 238, 255, 240],
        );
        composite_left_aligned_text(
            dst,
            &title,
            RenderRect {
                x: (x + 12.0 * ctx.scale_factor) as i32,
                y: (y + 6.0 * ctx.scale_factor) as i32,
                width: (w - 24.0 * ctx.scale_factor).max(1.0) as u32,
                height: ctx.scale_px_rounded(22.0),
            },
            0,
        );

        let levels = [
            0.46_f32, 0.74, 0.88, 0.62, 0.78, 0.92, 0.56, 0.84, 0.68, 0.50,
        ];
        let bar_area_y = y + 32.0 * ctx.scale_factor;
        let bar_area_h = (h - 44.0 * ctx.scale_factor).max(16.0);
        let gap = 10.0 * ctx.scale_factor;
        let bar_w = ((w - 28.0 * ctx.scale_factor - gap * 9.0) / 10.0).max(8.0);
        let segs = 10usize;
        let seg_gap = 2.0 * ctx.scale_factor;
        let seg_h = ((bar_area_h - seg_gap * (segs as f32 - 1.0)) / segs as f32).max(2.0);

        for (i, lvl) in levels.iter().enumerate() {
            let bx = x + 14.0 * ctx.scale_factor + (i as f32) * (bar_w + gap);
            let lit = ((*lvl) * (segs as f32)).round() as usize;
            for s in 0..segs {
                let sy = bar_area_y + bar_area_h - ((s + 1) as f32) * seg_h - (s as f32) * seg_gap;
                let color = if s < lit {
                    if s >= 7 {
                        tiny_skia::Color::from_rgba8(163, 230, 53, 250)
                    } else if s >= 4 {
                        tiny_skia::Color::from_rgba8(52, 211, 153, 245)
                    } else {
                        tiny_skia::Color::from_rgba8(56, 189, 248, 245)
                    }
                } else {
                    tiny_skia::Color::from_rgba8(255, 255, 255, 24)
                };
                theme_engine::aero_kit::fill_vertical_gradient_rect(
                    dst,
                    bx,
                    sy,
                    bar_w,
                    seg_h,
                    if is_metro {
                        0.0
                    } else {
                        1.5 * ctx.scale_factor
                    },
                    color,
                    color,
                    None,
                );
            }
        }
        Ok(())
    }

    fn render_top_bar(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &AmarokLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
        muted_rgba: [u8; 4],
    ) -> Result<()> {
        let bar_bg = self
            .renderer
            .render_surface_to_pixmap(ctx, SemanticSurface::Panel, layout.top_bar)
            .context("failed to render top bar")?;
        composite_pixmap(dst, &bar_bg, layout.top_bar.x, layout.top_bar.y);

        let tc = &layout.transport_controls;
        let play_label = match self.transport.playback {
            PlaybackState::Playing => "||",
            PlaybackState::Paused | PlaybackState::Stopped => ">",
        };
        let buttons = [
            ("<<", tc.prev, false),
            (
                play_label,
                tc.play_pause,
                self.transport.playback == PlaybackState::Playing,
            ),
            (
                "[]",
                tc.stop,
                self.transport.playback == PlaybackState::Stopped,
            ),
            (">>", tc.next, false),
        ];
        for (label, rect, active) in buttons {
            if rect.width == 0 || rect.height == 0 {
                continue;
            }
            let btn = self
                .renderer
                .render_widget_to_pixmap(
                    ctx,
                    SemanticWidget::Button {
                        label: label.to_string(),
                        pressed: active,
                        hovered: false,
                        focused: active,
                    },
                    rect,
                )
                .context("failed to render transport button")?;
            composite_pixmap(dst, &btn, rect.x, rect.y);

            let raster = self.text_engine.rasterize_text(
                label,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_centered_text(dst, &raster, rect);
        }

        if tc.seek_bar.width > 0 && tc.seek_bar.height > 0 {
            let is_metro = self.manifest.preset.eq_ignore_ascii_case("metro");
            let progress = self.transport.seek_progress();
            let sb = tc.seek_bar;
            // KDS Waveform Seek Bar
            theme_engine::aero_kit::fill_vertical_gradient_rect(
                dst,
                sb.x as f32,
                sb.y as f32,
                sb.width as f32,
                sb.height as f32,
                if is_metro {
                    0.0
                } else {
                    (sb.height as f32) * 0.45
                },
                Color::from_rgba8(14, 34, 58, 220),
                Color::from_rgba8(8, 20, 38, 235),
                Some((Color::from_rgba8(90, 178, 240, 150), 1.0)),
            );
            let bar_count = (sb.width / ctx.scale_px_rounded(5.0).max(3)).clamp(12, 48);
            let step = (sb.width as f32 - 8.0) / bar_count as f32;
            let bar_w = (step * 0.58).max(2.0);
            for i in 0..bar_count {
                let t = (i as f32 + 0.5) / bar_count as f32;
                let amp = (0.35
                    + 0.58
                        * ((i as f32 * 0.73).sin().abs() * 0.7
                            + (i as f32 * 1.41).cos().abs() * 0.3))
                    .clamp(0.25, 0.92);
                let bh = ((sb.height as f32 - 4.0) * amp).max(3.0);
                let bx = sb.x as f32 + 4.0 + i as f32 * step;
                let by = sb.y as f32 + (sb.height as f32 - bh) * 0.5;
                let col = if t <= progress {
                    Color::from_rgba8(56, 189, 248, 250)
                } else {
                    Color::from_rgba8(160, 210, 245, 95)
                };
                theme_engine::aero_kit::fill_vertical_gradient_rect(
                    dst,
                    bx,
                    by,
                    bar_w,
                    bh,
                    if is_metro { 0.0 } else { 1.0 },
                    col,
                    col,
                    None,
                );
            }
        }

        if tc.time_label.width > 0 && tc.time_label.height > 0 {
            let mono_style = TextStyle::from_manifest(&self.manifest).with_monospace(true);
            let time_text = self.transport.formatted_time();
            let raster = self.text_engine.rasterize_text_with_style(
                &time_text,
                &mono_style,
                ctx.scale_factor,
                text_rgba,
            );
            composite_centered_text(dst, &raster, tc.time_label);
        }

        if tc.volume_bar.width > 0 && tc.volume_bar.height > 0 {
            let vol_pix = self
                .renderer
                .render_widget_to_pixmap(
                    ctx,
                    SemanticWidget::ProgressBar {
                        progress: self.transport.volume.clamp(0.0, 1.0),
                    },
                    tc.volume_bar,
                )
                .context("failed to render volume bar")?;
            composite_pixmap(dst, &vol_pix, tc.volume_bar.x, tc.volume_bar.y);
        }

        if layout.quick_search.width > 0 && layout.quick_search.height > 0 {
            let search_bg = self
                .renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Card, layout.quick_search)
                .context("failed to render quick search box")?;
            composite_pixmap(
                dst,
                &search_bg,
                layout.quick_search.x,
                layout.quick_search.y,
            );

            let (query_text, color) = if self.transport.search_query.is_empty() {
                ("Quick Search...", muted_rgba)
            } else {
                (self.transport.search_query.as_str(), text_rgba)
            };
            let raster = self.text_engine.rasterize_text(
                query_text,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                color,
            );
            let pad_x = metrics.padding.round().max(4.0) as i32;
            composite_left_aligned_text(dst, &raster, layout.quick_search, pad_x);
        }

        Ok(())
    }

    fn render_left_pane(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &AmarokLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
        muted_rgba: [u8; 4],
    ) -> Result<()> {
        let left_bg = self
            .renderer
            .render_surface_to_pixmap(ctx, SemanticSurface::Panel, layout.left_pane)
            .context("failed to render left pane")?;
        composite_pixmap(dst, &left_bg, layout.left_pane.x, layout.left_pane.y);

        // Collection tree card
        if layout.collection_pane.width > 0 && layout.collection_pane.height > 0 {
            let col_bg = self
                .renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Card, layout.collection_pane)
                .context("failed to render collection pane")?;
            composite_pixmap(
                dst,
                &col_bg,
                layout.collection_pane.x,
                layout.collection_pane.y,
            );

            self.render_collection_tree(
                dst,
                ctx,
                layout.collection_pane,
                metrics,
                text_rgba,
                muted_rgba,
            )?;
        }

        // Context panel card
        if layout.context_pane.width > 0 && layout.context_pane.height > 0 {
            let ctx_bg = self
                .renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Card, layout.context_pane)
                .context("failed to render context pane")?;
            composite_pixmap(dst, &ctx_bg, layout.context_pane.x, layout.context_pane.y);

            self.render_context_panel(dst, ctx, layout, metrics, text_rgba, muted_rgba)?;
        }

        Ok(())
    }

    fn render_collection_tree(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        bounds: RenderRect,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
        muted_rgba: [u8; 4],
    ) -> Result<()> {
        let pad = metrics.padding.round().max(4.0) as i32;
        let line_h = (metrics.base_font_px * 1.5).round().max(18.0) as i32;
        let mut cursor_y = bounds.y + pad;
        let limit_y = bounds.y + bounds.height as i32 - pad;

        let header_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.1);
        let header_raster = self.text_engine.rasterize_text_with_style(
            "Collection",
            &header_style,
            ctx.scale_factor,
            text_rgba,
        );
        let header_rect = RenderRect {
            x: bounds.x + pad,
            y: cursor_y,
            width: bounds.width.saturating_sub((pad * 2) as u32),
            height: line_h as u32,
        };
        composite_left_aligned_text(dst, &header_raster, header_rect, 0);
        cursor_y += line_h + 2;

        let mut flat_items: Vec<(usize, String, bool)> = Vec::new();
        for node in &self.collection {
            collect_tree_lines(node, 0, &mut flat_items);
        }

        for (depth, label, is_leaf) in flat_items {
            if cursor_y + line_h > limit_y {
                break;
            }
            let indent = (depth as i32) * (metrics.padding.round().max(6.0) as i32 * 2);
            let row_rect = RenderRect {
                x: bounds.x + pad + indent,
                y: cursor_y,
                width: bounds
                    .width
                    .saturating_sub((pad * 2 + indent).max(0) as u32),
                height: line_h as u32,
            };
            let color = if is_leaf { muted_rgba } else { text_rgba };
            let raster = self.text_engine.rasterize_text(
                &label,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                color,
            );
            composite_left_aligned_text(dst, &raster, row_rect, 0);
            cursor_y += line_h;
        }

        Ok(())
    }

    fn render_context_panel(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &AmarokLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
        muted_rgba: [u8; 4],
    ) -> Result<()> {
        let pad = metrics.padding.round().max(4.0) as i32;
        let line_h = (metrics.base_font_px * 1.5).round().max(18.0) as u32;

        let header_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.1);
        let header_raster = self.text_engine.rasterize_text_with_style(
            "Context",
            &header_style,
            ctx.scale_factor,
            text_rgba,
        );
        let header_rect = RenderRect {
            x: layout.context_pane.x + pad,
            y: layout.context_pane.y + pad,
            width: layout.context_pane.width.saturating_sub((pad * 2) as u32),
            height: line_h,
        };
        composite_left_aligned_text(dst, &header_raster, header_rect, 0);

        // Album art box
        if layout.album_art_rect.width > 0 && layout.album_art_rect.height > 0 {
            let art_bg = self
                .renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Panel, layout.album_art_rect)
                .context("failed to render album art frame")?;
            composite_pixmap(
                dst,
                &art_bg,
                layout.album_art_rect.x,
                layout.album_art_rect.y,
            );

            let icon_logical = (layout.album_art_rect.width as f32 / ctx.scale_factor * 0.6)
                .round()
                .max(16.0) as u32;
            if let Ok(mut cache) = self.renderer.icon_cache().lock()
                && let Ok(icon_pix) =
                    cache.get_or_load_icon("media-optical", icon_logical, ctx.scale_factor)
            {
                let ix = layout.album_art_rect.x
                    + ((layout.album_art_rect.width as i32 - icon_pix.width() as i32) / 2);
                let iy = layout.album_art_rect.y
                    + ((layout.album_art_rect.height as i32 - icon_pix.height() as i32) / 2);
                composite_pixmap(dst, &icon_pix, ix, iy);
            }
        }

        // Active track metadata next to album art
        if layout.track_info_rect.width > 0 && layout.track_info_rect.height > 0 {
            let (title, artist, album) = match self
                .active_track_index
                .and_then(|idx| self.playlist.get(idx))
            {
                Some(t) => (t.title.as_str(), t.artist.as_str(), t.album.as_str()),
                None => ("No Track Playing", "Select a track", ""),
            };
            let row_h = (layout.track_info_rect.height / 3).max(12);
            let lines = [
                (title, text_rgba),
                (artist, muted_rgba),
                (album, muted_rgba),
            ];
            for (idx, (text, color)) in lines.iter().enumerate() {
                if text.is_empty() {
                    continue;
                }
                let row_rect = RenderRect {
                    x: layout.track_info_rect.x,
                    y: layout.track_info_rect.y + (idx as i32) * (row_h as i32),
                    width: layout.track_info_rect.width,
                    height: row_h,
                };
                let raster = self.text_engine.rasterize_text(
                    text,
                    ctx.scale_factor,
                    self.manifest.text.hinting_mode,
                    *color,
                );
                composite_left_aligned_text(dst, &raster, row_rect, 0);
            }
        }

        // Render PluginSlot::AmarokPanel slots via WidgetBridge
        let bridge = WidgetBridge::new(&self.manifest, *ctx);
        for (slot_layout, panel) in layout.plugin_slots.iter().zip(self.plugin_panels.iter()) {
            if slot_layout.card_rect.width == 0 || slot_layout.card_rect.height == 0 {
                continue;
            }
            let slot_bg = self
                .renderer
                .render_surface_to_pixmap(ctx, SemanticSurface::Panel, slot_layout.card_rect)
                .context("failed to render plugin slot card")?;
            composite_pixmap(
                dst,
                &slot_bg,
                slot_layout.card_rect.x,
                slot_layout.card_rect.y,
            );

            let title_raster = self.text_engine.rasterize_text(
                &panel.title,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                text_rgba,
            );
            composite_left_aligned_text(dst, &title_raster, slot_layout.header_rect, 0);

            if slot_layout.content_rect.width > 0 && slot_layout.content_rect.height > 0 {
                let bridged = bridge.layout(&panel.content, slot_layout.content_rect);
                for node in bridged {
                    if node.bounds.width == 0 || node.bounds.height == 0 {
                        continue;
                    }
                    match node.kind {
                        BridgedWidgetKind::Semantic(widget) => {
                            let w_pix = self
                                .renderer
                                .render_widget_to_pixmap(ctx, widget, node.bounds)
                                .context("failed to render bridged plugin widget")?;
                            composite_pixmap(dst, &w_pix, node.bounds.x, node.bounds.y);
                        }
                        BridgedWidgetKind::Icon { name, size_px } => {
                            let logical_sz =
                                ((size_px as f32) / ctx.scale_factor).round().max(12.0) as u32;
                            if let Ok(mut cache) = self.renderer.icon_cache().lock()
                                && let Ok(icon_pix) =
                                    cache.get_or_load_icon(&name, logical_sz, ctx.scale_factor)
                            {
                                composite_pixmap(dst, &icon_pix, node.bounds.x, node.bounds.y);
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn render_playlist_pane(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        layout: &AmarokLayout,
        metrics: &ScaledMetrics,
        text_rgba: [u8; 4],
        muted_rgba: [u8; 4],
    ) -> Result<()> {
        if layout.playlist_pane.width == 0 || layout.playlist_pane.height == 0 {
            return Ok(());
        }

        let pane_bg = self
            .renderer
            .render_surface_to_pixmap(ctx, SemanticSurface::Card, layout.playlist_pane)
            .context("failed to render playlist pane")?;
        composite_pixmap(
            dst,
            &pane_bg,
            layout.playlist_pane.x,
            layout.playlist_pane.y,
        );

        if layout.playlist_header.width > 0 && layout.playlist_header.height > 0 {
            self.render_playlist_columns(
                dst,
                ctx,
                layout.playlist_header,
                ("#", "Track", "Artist", "Album", "Length"),
                text_rgba,
                metrics,
            );
            let sep_h = metrics.border_width.round().max(1.0) as u32;
            let sep_rect = RenderRect {
                x: layout.playlist_header.x,
                y: layout.playlist_header.y + layout.playlist_header.height as i32,
                width: layout.playlist_header.width,
                height: sep_h,
            };
            let sep_pix = self
                .renderer
                .render_widget_to_pixmap(ctx, SemanticWidget::Separator, sep_rect)
                .context("failed to render playlist header separator")?;
            composite_pixmap(dst, &sep_pix, sep_rect.x, sep_rect.y);
        }

        let selection_color = parse_hex_color(&self.manifest.colors.accent)
            .context("invalid manifest accent color")?;

        if self.playlist.is_empty() {
            let header_bottom = layout.playlist_header.y + layout.playlist_header.height as i32;
            let body_y = header_bottom.max(layout.playlist_pane.y);
            let eq_reserve = ctx.scale_px_rounded(140.0) as i32;
            let body_h =
                (layout.playlist_pane.y + layout.playlist_pane.height as i32 - eq_reserve - body_y)
                    .max(40) as u32;
            let empty_bounds = RenderRect {
                x: layout.playlist_pane.x,
                y: body_y,
                width: layout.playlist_pane.width,
                height: body_h,
            };
            render_empty_playlist_state(
                &self.renderer,
                &mut self.text_engine,
                dst,
                ctx,
                empty_bounds,
                metrics,
                !self.transport.search_query.trim().is_empty(),
            )?;
            return Ok(());
        }

        for (idx, row_rect) in layout.playlist_rows.iter().enumerate() {
            if row_rect.width == 0 || row_rect.height == 0 {
                continue;
            }
            let Some(track) = self.playlist.get(idx).cloned() else {
                break;
            };
            let is_active = self.active_track_index == Some(idx) || track.playing;
            if is_active {
                fill_tinted_rect(dst, *row_rect, selection_color, 0.35);
            }
            let idx_label = if is_active {
                format!("> {}", idx + 1)
            } else {
                format!("{}", idx + 1)
            };
            let duration_str = track.formatted_duration();
            let row_color = if is_active { text_rgba } else { muted_rgba };
            self.render_playlist_columns(
                dst,
                ctx,
                *row_rect,
                (
                    &idx_label,
                    &track.title,
                    &track.artist,
                    &track.album,
                    &duration_str,
                ),
                row_color,
                metrics,
            );
        }

        Ok(())
    }

    fn render_playlist_columns(
        &mut self,
        dst: &mut Pixmap,
        ctx: &RenderContext,
        row_rect: RenderRect,
        cols: (&str, &str, &str, &str, &str),
        color: [u8; 4],
        metrics: &ScaledMetrics,
    ) {
        let pad_x = (metrics.padding.round() as i32 / 2).max(2);
        let w = row_rect.width;
        let col_widths = [
            (w * 7) / 100,
            (w * 33) / 100,
            (w * 25) / 100,
            (w * 25) / 100,
            w.saturating_sub(((w * 7) / 100) + ((w * 33) / 100) + ((w * 25) / 100) * 2),
        ];
        let values = [cols.0, cols.1, cols.2, cols.3, cols.4];
        let mut x = row_rect.x;
        for (val, cw) in values.iter().zip(col_widths.iter()) {
            if *cw == 0 {
                continue;
            }
            let cell = RenderRect {
                x,
                y: row_rect.y,
                width: *cw,
                height: row_rect.height,
            };
            let max_chars = ((*cw as f32 - pad_x as f32 * 2.0) / (7.2 * ctx.scale_factor.max(0.5)))
                .floor()
                .max(3.0) as usize;
            let display_val: String = if val.chars().count() <= max_chars {
                (*val).to_string()
            } else {
                let mut s: String = val.chars().take(max_chars.saturating_sub(1)).collect();
                s.push('…');
                s
            };
            let raster = self.text_engine.rasterize_text(
                &display_val,
                ctx.scale_factor,
                self.manifest.text.hinting_mode,
                color,
            );
            composite_left_aligned_text(dst, &raster, cell, pad_x);
            x += *cw as i32;
        }
    }
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

/// Renders an illustrated empty-playlist / empty-search state (Crystal SVG `audio` icon +
/// helpful prompt) centered inside `bounds`.
pub fn render_empty_playlist_state(
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    dst: &mut Pixmap,
    ctx: &RenderContext,
    bounds: RenderRect,
    metrics: &ScaledMetrics,
    has_search_query: bool,
) -> Result<()> {
    if bounds.width == 0 || bounds.height == 0 {
        return Ok(());
    }

    let manifest = renderer.manifest();
    let text_rgba = parse_hex_rgba(&manifest.colors.text)?;
    let surface_rgba = parse_hex_rgba(&manifest.colors.surface)?;
    let muted_rgba = blend_rgba(text_rgba, surface_rgba, 0.35);
    let hinting = manifest.text.hinting_mode;

    let icon_logical = manifest.metrics.icon_sizes.large.round().max(32.0) as u32;
    let icon_pix = if let Ok(mut cache) = renderer.icon_cache().lock() {
        cache
            .get_or_load_icon("audio", icon_logical, ctx.scale_factor)
            .ok()
    } else {
        None
    };

    let (title, prompt) = if has_search_query {
        (
            "No matching tracks found",
            "Try clearing or adjusting your search filter.",
        )
    } else {
        (
            "Playlist is empty",
            "Select a track from your Collection to start listening.",
        )
    };

    let title_raster = text_engine.rasterize_text(title, ctx.scale_factor, hinting, text_rgba);
    let prompt_raster = text_engine.rasterize_text(prompt, ctx.scale_factor, hinting, muted_rgba);

    let pad = metrics.padding.round().max(6.0) as i32;
    let icon_h = icon_pix.as_ref().map(|p| p.height() as i32).unwrap_or(0);
    let total_h =
        icon_h + pad + title_raster.height as i32 + (pad / 2).max(2) + prompt_raster.height as i32;
    let mut cursor_y = bounds.y + ((bounds.height as i32 - total_h) / 2).max(0);

    if let Some(icon) = icon_pix {
        let icon_x = bounds.x + ((bounds.width as i32 - icon.width() as i32) / 2).max(0);
        composite_pixmap(dst, &icon, icon_x, cursor_y);
        cursor_y += icon.height() as i32 + pad;
    }

    let title_rect = RenderRect {
        x: bounds.x + pad,
        y: cursor_y,
        width: bounds.width.saturating_sub((pad * 2).max(0) as u32).max(1),
        height: title_raster.height.max(1),
    };
    composite_centered_text(dst, &title_raster, title_rect);
    cursor_y += title_raster.height as i32 + (pad / 2).max(2);

    let prompt_rect = RenderRect {
        x: bounds.x + pad,
        y: cursor_y,
        width: bounds.width.saturating_sub((pad * 2).max(0) as u32).max(1),
        height: prompt_raster.height.max(1),
    };
    composite_centered_text(dst, &prompt_raster, prompt_rect);

    Ok(())
}

fn format_duration(secs: u32) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins}:{rem:02}")
}

fn collect_tree_lines(node: &CollectionNode, depth: usize, out: &mut Vec<(usize, String, bool)>) {
    let prefix = if node.children.is_empty() {
        "-"
    } else if node.expanded {
        "v"
    } else {
        ">"
    };
    out.push((
        depth,
        format!("{prefix} {}", node.label),
        node.children.is_empty(),
    ));
    if node.expanded {
        for child in &node.children {
            collect_tree_lines(child, depth + 1, out);
        }
    }
}

fn parse_hex_rgba(hex: &str) -> Result<[u8; 4]> {
    let color = parse_hex_color(hex).with_context(|| format!("invalid manifest color '{hex}'"))?;
    let c8 = color.to_color_u8();
    Ok([c8.red(), c8.green(), c8.blue(), c8.alpha()])
}

fn blend_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    [
        (a[0] as f32 * inv + b[0] as f32 * t).round() as u8,
        (a[1] as f32 * inv + b[1] as f32 * t).round() as u8,
        (a[2] as f32 * inv + b[2] as f32 * t).round() as u8,
        a[3],
    ]
}

fn fill_tinted_rect(dst: &mut Pixmap, rect: RenderRect, color: Color, alpha_scale: f32) {
    if let Some(skia_rect) = Rect::from_xywh(
        rect.x as f32,
        rect.y as f32,
        rect.width as f32,
        rect.height as f32,
    ) {
        let mut paint = Paint::default();
        paint.set_color(
            Color::from_rgba(
                color.red(),
                color.green(),
                color.blue(),
                (color.alpha() * alpha_scale).clamp(0.0, 1.0),
            )
            .unwrap_or(color),
        );
        dst.fill_rect(skia_rect, &paint, Transform::identity(), None);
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

fn composite_centered_text(dst: &mut Pixmap, raster: &RasterizedText, bounds: RenderRect) {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return;
    }
    let Some(text_pixmap) = raster_to_pixmap(raster) else {
        return;
    };
    let offset_x = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

fn composite_left_aligned_text(
    dst: &mut Pixmap,
    raster: &RasterizedText,
    bounds: RenderRect,
    pad_x: i32,
) {
    if raster.width == 0 || raster.height == 0 || raster.pixels.is_empty() {
        return;
    }
    let Some(text_pixmap) = raster_to_pixmap(raster) else {
        return;
    };
    let offset_x = bounds.x + pad_x;
    let offset_y = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    composite_pixmap(dst, &text_pixmap, offset_x, offset_y);
}

fn raster_to_pixmap(raster: &RasterizedText) -> Option<Pixmap> {
    let mut text_pixmap = Pixmap::new(raster.width, raster.height)?;
    for (dst_px, src_px) in text_pixmap
        .pixels_mut()
        .iter_mut()
        .zip(raster.pixels.as_chunks::<4>().0)
    {
        if let Some(premul) =
            PremultipliedColorU8::from_rgba(src_px[0], src_px[1], src_px[2], src_px[3])
        {
            *dst_px = premul;
        }
    }
    Some(text_pixmap)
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

    fn workspace_plugins_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("plugins")
    }

    fn rect_contains(outer: RenderRect, inner: RenderRect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width as i32 <= outer.x + outer.width as i32
            && inner.y + inner.height as i32 <= outer.y + outer.height as i32
    }

    fn rects_overlap(a: RenderRect, b: RenderRect) -> bool {
        let a_right = a.x + a.width as i32;
        let a_bottom = a.y + a.height as i32;
        let b_right = b.x + b.width as i32;
        let b_bottom = b.y + b.height as i32;
        a.x < b_right && a_right > b.x && a.y < b_bottom && a_bottom > b.y
    }

    #[test]
    fn layout_3pane_geometry_1x_and_15x() {
        let manifest = ThemeManifest::plastik_2026();
        let ui_1x = AmarokUiState::with_default_demo(manifest.clone(), 1.0);
        let ctx_1x = ui_1x.render_context();
        let l1 = ui_1x.compute_layout(&ctx_1x);

        assert_eq!(l1.total_bounds.width, 1280);
        assert_eq!(l1.total_bounds.height, 800);

        // Verify 3-pane non-overlap and containment
        assert!(rect_contains(l1.total_bounds, l1.top_bar));
        assert!(rect_contains(l1.total_bounds, l1.left_pane));
        assert!(rect_contains(l1.total_bounds, l1.playlist_pane));
        assert!(rect_contains(l1.left_pane, l1.collection_pane));
        assert!(rect_contains(l1.left_pane, l1.context_pane));
        assert!(rect_contains(l1.context_pane, l1.album_art_rect));
        assert!(rect_contains(l1.context_pane, l1.track_info_rect));

        assert!(!rects_overlap(l1.top_bar, l1.left_pane));
        assert!(!rects_overlap(l1.top_bar, l1.playlist_pane));
        assert!(!rects_overlap(l1.left_pane, l1.playlist_pane));
        assert!(!rects_overlap(l1.collection_pane, l1.context_pane));
        assert!(!rects_overlap(l1.album_art_rect, l1.track_info_rect));

        // 1.5x HiDPI scaling
        let ui_15x = AmarokUiState::with_default_demo(manifest, 1.5);
        let ctx_15x = ui_15x.render_context();
        let l15 = ui_15x.compute_layout(&ctx_15x);

        assert_eq!(l15.total_bounds.width, 1920);
        assert_eq!(l15.total_bounds.height, 1200);
        assert!(rect_contains(l15.total_bounds, l15.top_bar));
        assert!(rect_contains(l15.total_bounds, l15.left_pane));
        assert!(rect_contains(l15.total_bounds, l15.playlist_pane));
        assert!(!rects_overlap(l15.left_pane, l15.playlist_pane));
        assert!(!rects_overlap(l15.collection_pane, l15.context_pane));

        let ratio_w = l15.left_pane.width as f32 / l1.left_pane.width as f32;
        assert!(
            (ratio_w - 1.5).abs() < 0.05,
            "left_pane width ratio={ratio_w}"
        );
        let ratio_top = l15.top_bar.height as f32 / l1.top_bar.height as f32;
        assert!(
            (ratio_top - 1.5).abs() < 0.05,
            "top_bar height ratio={ratio_top}"
        );
    }

    #[test]
    fn plugin_context_slot_rendering() {
        let plugins_dir = workspace_plugins_dir();
        let lyrics_toml = std::fs::read_to_string(plugins_dir.join("lyrics-story/plugin.toml"))
            .expect("read lyrics-story/plugin.toml");
        let mood_toml = std::fs::read_to_string(plugins_dir.join("auto-playlist-mood/plugin.toml"))
            .expect("read auto-playlist-mood/plugin.toml");

        let lyrics_manifest =
            PluginManifest::from_toml_str(&lyrics_toml).expect("parse lyrics-story");
        let mood_manifest =
            PluginManifest::from_toml_str(&mood_toml).expect("parse auto-playlist-mood");

        let mut ui = AmarokUiState::new(ThemeManifest::plastik_2026(), 1.0, 1280, 800);
        let lyrics_slot = AmarokPluginSlot::from_manifest(
            &lyrics_manifest,
            AmarokPluginSlot::default_lyrics_story().content,
        )
        .expect("lyrics-story is AmarokPanel");
        let mood_slot = AmarokPluginSlot::from_manifest(
            &mood_manifest,
            AmarokPluginSlot::default_auto_playlist_mood().content,
        )
        .expect("auto-playlist-mood is AmarokPanel");

        assert!(ui.register_plugin_panel(lyrics_slot));
        assert!(ui.register_plugin_panel(mood_slot));

        // Non-AmarokPanel slot must be rejected.
        let rejected = ui.register_plugin_panel(AmarokPluginSlot {
            plugin_id: "org.krystal.wrong-slot".to_string(),
            title: "Wrong".to_string(),
            slot: PluginSlot::KickerApplet,
            icon: "system-run".to_string(),
            content: WidgetNode::Spacer { flex: 1 },
        });
        assert!(!rejected);
        assert_eq!(ui.plugin_panels.len(), 2);

        let ctx = ui.render_context();
        let layout = ui.compute_layout(&ctx);
        assert_eq!(layout.plugin_slots.len(), 2);
        for slot in &layout.plugin_slots {
            assert!(rect_contains(layout.context_pane, slot.card_rect));
            assert!(slot.card_rect.width > 0 && slot.card_rect.height > 0);
        }

        let pixmap = ui.render_offscreen().expect("render with plugin slots");
        assert!(pixmap.pixels().iter().any(|px| px.alpha() > 0));
    }

    #[test]
    fn offscreen_render_all_four_theme_presets() {
        let presets = [
            "plastik.toml",
            "aqua-fruit-2000.toml",
            "frutiger-aero.toml",
            "liquid-glass.toml",
        ];
        let themes_dir = workspace_themes_dir();
        let mut rendered_buffers: Vec<Vec<u8>> = Vec::new();

        for file in presets {
            let toml_str = std::fs::read_to_string(themes_dir.join(file))
                .unwrap_or_else(|e| panic!("failed to read {file}: {e}"));
            let manifest = ThemeManifest::from_toml_str(&toml_str)
                .unwrap_or_else(|e| panic!("failed to parse {file}: {e}"));

            let mut ui_1x = AmarokUiState::with_default_demo(manifest.clone(), 1.0);
            let pix_1x = ui_1x.render_offscreen().expect("render 1.0x");
            assert_eq!(pix_1x.width(), 1280);
            assert_eq!(pix_1x.height(), 800);
            assert!(pix_1x.pixels().iter().any(|px| px.alpha() > 0));
            rendered_buffers.push(pix_1x.data().to_vec());

            let mut ui_15x = AmarokUiState::with_default_demo(manifest, 1.5);
            let pix_15x = ui_15x.render_offscreen().expect("render 1.5x");
            assert_eq!(pix_15x.width(), 1920);
            assert_eq!(pix_15x.height(), 1200);
            assert!(pix_15x.pixels().iter().any(|px| px.alpha() > 0));
        }

        // Verify distinct themes produce distinct rendered output.
        for i in 0..rendered_buffers.len() {
            for j in (i + 1)..rendered_buffers.len() {
                assert_ne!(
                    rendered_buffers[i], rendered_buffers[j],
                    "theme presets {i} and {j} produced identical pixmaps"
                );
            }
        }
    }

    #[test]
    fn empty_playlist_and_search_render_illustrated_state() {
        let manifest = ThemeManifest::plastik_2026();
        let mut ui = AmarokUiState::with_default_demo(manifest.clone(), 1.0);
        ui.playlist.clear();
        ui.active_track_index = None;

        let pix_empty = ui.render_offscreen().expect("render empty playlist");
        assert!(pix_empty.pixels().iter().any(|px| px.alpha() > 0));

        ui.transport.search_query = "nonexistent-track".to_string();
        let pix_search = ui.render_offscreen().expect("render empty search results");
        assert!(pix_search.pixels().iter().any(|px| px.alpha() > 0));
        assert_ne!(pix_empty.data(), pix_search.data());

        // Direct helper check at 1.5x
        let ctx_15x = RenderContext::new(1.5, 800, 500);
        let metrics_15x = ScaledMetrics::from_manifest(&manifest, &ctx_15x);
        let mut standalone = Pixmap::new(800, 500).expect("allocate pixmap");
        render_empty_playlist_state(
            &ui.renderer,
            &mut ui.text_engine,
            &mut standalone,
            &ctx_15x,
            RenderRect {
                x: 0,
                y: 0,
                width: 800,
                height: 500,
            },
            &metrics_15x,
            false,
        )
        .expect("render_empty_playlist_state should succeed");
        assert!(standalone.data().iter().any(|&b| b != 0));
    }
}
