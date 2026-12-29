use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context, Result};
use krystal_protocol::dbus::PlaybackStateChangedSignal;
use krystal_protocol::domain::{PlaybackState, TrackInfo};
use krystal_protocol::ipc::{IpcError, IpcRequest, IpcResponse, error_codes};
use plugin_host::{PluginRegistry, ProcessPluginHost, SemanticSpacing, WidgetNode};
use serde::Deserialize;
use serde_json::{Value, json};
use theme_engine::{
    RenderContext, RenderRect, ThemeError, ThemeManifest, WindowApp, WindowKeyEvent,
    WindowKeyState, WindowPointerButton, WindowPointerEvent, WindowPointerKind,
};
use tiny_skia::Pixmap;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, broadcast, watch};
use tracing::{debug, info, warn};

use crate::audio::{AudioEngine, AudioError, MprisStateSnapshot, PlayQueue};
use crate::db::{MusicLibrary, Track};
use crate::ui::{
    AmarokPluginSlot, AmarokUiState, CollectionNode, CollectionNodeKind,
    PlaybackState as UiPlaybackState, TrackEntry,
};

pub const LYRICS_STORY_PLUGIN_ID: &str = "org.krystal.lyrics-story";
pub const AUTO_PLAYLIST_MOOD_PLUGIN_ID: &str = "org.krystal.auto-playlist-mood";

const MAX_SIGNAL_LOG: usize = 256;

/// Outcome of a pointer click on the Amarok 3-pane UI.
#[derive(Debug, Clone, PartialEq)]
pub enum ClickAction {
    None,
    QuickSearchFocused,
    PlaylistRowPlayed {
        row: usize,
        signal: PlaybackStateChangedSignal,
    },
    TransportTriggered {
        control: &'static str,
        signal: PlaybackStateChangedSignal,
    },
}

/// Live Amarok application controller unifying UI state, SQLite library,
/// `rodio` audio engine, and isolated `plugin-host` context panels.
pub struct LiveAmarokApp {
    pub ui: AmarokUiState,
    pub library: MusicLibrary,
    pub audio: AudioEngine,
    pub plugin_host: ProcessPluginHost,
    pub registry: PluginRegistry,
    playlist_tracks: Vec<TrackInfo>,
    signal_log: Vec<PlaybackStateChangedSignal>,
    signal_tx: broadcast::Sender<PlaybackStateChangedSignal>,
    current_mood: String,
    search_focused: bool,
}

impl LiveAmarokApp {
    /// Creates a live [`LiveAmarokApp`] using `AudioEngine::new()` (falling back to
    /// headless audio if no hardware device is available) and optionally loads
    /// `lyrics-story` and `auto-playlist-mood` from `plugins_dir`.
    pub fn new(
        library: MusicLibrary,
        manifest: ThemeManifest,
        scale_factor: f32,
        plugins_dir: Option<&Path>,
    ) -> Self {
        let mut app = Self::build_base(library, AudioEngine::new(), manifest, scale_factor);
        if let Some(dir) = plugins_dir
            && let Err(err) = app.init_plugins(dir)
        {
            warn!(error = %err, dir = %dir.display(), "failed to initialize amarok plugins");
        }
        app
    }

    /// Creates a headless [`LiveAmarokApp`] with no audio hardware backend.
    pub fn new_headless(library: MusicLibrary, manifest: ThemeManifest, scale_factor: f32) -> Self {
        Self::build_base(library, AudioEngine::new_headless(), manifest, scale_factor)
    }

    fn build_base(
        library: MusicLibrary,
        audio: AudioEngine,
        manifest: ThemeManifest,
        scale_factor: f32,
    ) -> Self {
        let mut ui = AmarokUiState::new(manifest, scale_factor, 1280, 800);
        ui.register_plugin_panel(AmarokPluginSlot::default_lyrics_story());
        ui.register_plugin_panel(AmarokPluginSlot::default_auto_playlist_mood());

        let (signal_tx, _) = broadcast::channel(64);
        let mut app = Self {
            ui,
            library,
            audio,
            plugin_host: ProcessPluginHost::new(),
            registry: PluginRegistry::new(),
            playlist_tracks: Vec::new(),
            signal_log: Vec::new(),
            signal_tx,
            current_mood: "chill".to_string(),
            search_focused: false,
        };

        if let Err(err) = app.reload_library_into_ui() {
            warn!(error = %err, "failed to load initial tracks from SQLite library");
        }

        app
    }

    /// Scans `plugins_dir` and spawns `lyrics-story` and `auto-playlist-mood` if present.
    pub fn init_plugins(&mut self, plugins_dir: &Path) -> Result<usize> {
        let registry = PluginRegistry::load_from_dir(plugins_dir)
            .with_context(|| format!("load plugins from {}", plugins_dir.display()))?;
        let mut spawned = 0usize;

        for plugin_id in [LYRICS_STORY_PLUGIN_ID, AUTO_PLAYLIST_MOOD_PLUGIN_ID] {
            if let Some(plugin) = registry.get(plugin_id)
                && plugin.enabled
            {
                match self.plugin_host.spawn(plugin) {
                    Ok(()) => {
                        spawned += 1;
                        debug!(plugin_id = %plugin_id, "spawned amarok context plugin");
                    }
                    Err(err) => {
                        warn!(plugin_id = %plugin_id, error = %err, "could not spawn amarok plugin");
                    }
                }
            }
        }

        self.registry = registry;
        Ok(spawned)
    }

    /// Reloads all tracks from `MusicLibrary` into the Collection tree, center playlist,
    /// and playback queue (if the queue is currently empty).
    pub fn reload_library_into_ui(&mut self) -> Result<()> {
        let tracks = self.library.search_tracks("")?;
        self.ui.collection = rebuild_collection_from_tracks(&tracks);
        let infos: Vec<TrackInfo> = tracks.iter().map(track_to_info).collect();
        self.set_playlist_tracks(&infos);
        if self.audio.queue().is_empty() && !infos.is_empty() {
            self.audio.set_queue(PlayQueue::with_tracks(infos));
        }
        self.sync_ui_from_audio();
        Ok(())
    }

    /// Handles quick-search input by querying `MusicLibrary::search_tracks` (< 20ms)
    /// and updating the center playlist table.
    pub fn on_quick_search(&mut self, query: &str) -> Result<Vec<TrackInfo>> {
        self.ui.transport.search_query = query.to_string();
        let tracks = self.library.search_tracks(query)?;
        let infos: Vec<TrackInfo> = tracks.iter().map(track_to_info).collect();
        self.set_playlist_tracks(&infos);
        if self.audio.state() == PlaybackState::Stopped {
            self.audio.set_queue(PlayQueue::with_tracks(infos.clone()));
        }
        self.sync_ui_from_audio();
        Ok(infos)
    }

    /// Handles a pointer click at physical pixel coordinates `(phys_x, phys_y)`.
    pub async fn on_pointer_click(&mut self, phys_x: f32, phys_y: f32) -> Result<ClickAction> {
        let ctx = self.ui.render_context();
        let layout = self.ui.compute_layout(&ctx);

        if rect_contains(&layout.quick_search, phys_x, phys_y) {
            return Ok(ClickAction::QuickSearchFocused);
        }

        let transport = layout.transport_controls;
        if rect_contains(&transport.play_pause, phys_x, phys_y) {
            let signal = self.on_transport_toggle().await?;
            return Ok(ClickAction::TransportTriggered {
                control: "play_pause",
                signal,
            });
        }
        if rect_contains(&transport.stop, phys_x, phys_y) {
            let signal = self.on_transport_stop();
            return Ok(ClickAction::TransportTriggered {
                control: "stop",
                signal,
            });
        }
        if rect_contains(&transport.prev, phys_x, phys_y) {
            let signal = self.on_transport_prev().await?;
            return Ok(ClickAction::TransportTriggered {
                control: "prev",
                signal,
            });
        }
        if rect_contains(&transport.next, phys_x, phys_y) {
            let signal = self.on_transport_next().await?;
            return Ok(ClickAction::TransportTriggered {
                control: "next",
                signal,
            });
        }
        if rect_contains(&transport.seek_bar, phys_x, phys_y) {
            let frac = normalized_x(&transport.seek_bar, phys_x);
            let duration_secs = self
                .audio
                .current_track()
                .map_or(0.0, |t| t.duration_ms as f64 / 1_000.0);
            let signal = self.on_seek_secs(f64::from(frac) * duration_secs)?;
            return Ok(ClickAction::TransportTriggered {
                control: "seek_bar",
                signal,
            });
        }
        if rect_contains(&transport.volume_bar, phys_x, phys_y) {
            let frac = normalized_x(&transport.volume_bar, phys_x);
            let signal = self.on_set_volume(frac);
            return Ok(ClickAction::TransportTriggered {
                control: "volume_bar",
                signal,
            });
        }

        for (row, rect) in layout.playlist_rows.iter().enumerate() {
            if rect_contains(rect, phys_x, phys_y) {
                let signal = self.on_playlist_row_click(row).await?;
                return Ok(ClickAction::PlaylistRowPlayed { row, signal });
            }
        }

        Ok(ClickAction::None)
    }

    /// Starts playback of the playlist row at `row_index` via `AudioEngine::play_index`
    /// and refreshes `AmarokPluginSlot` context panels (`lyrics-story`).
    pub async fn on_playlist_row_click(
        &mut self,
        row_index: usize,
    ) -> Result<PlaybackStateChangedSignal> {
        if row_index >= self.playlist_tracks.len() {
            anyhow::bail!("playlist row index {row_index} out of bounds");
        }

        // Ensure the audio queue matches the visible playlist when selecting a row.
        if self.audio.queue().tracks() != self.playlist_tracks.as_slice() {
            self.audio
                .set_queue(PlayQueue::with_tracks(self.playlist_tracks.clone()));
        }

        self.audio
            .play_index(row_index)
            .map_err(|err| anyhow::anyhow!("play_index({row_index}) failed: {err}"))?;
        self.sync_ui_from_audio();
        self.refresh_context_panels().await;
        Ok(self.emit_playback_signal())
    }

    /// Starts or resumes playback via `AudioEngine::play` and refreshes context panels.
    pub async fn on_transport_play(&mut self) -> Result<PlaybackStateChangedSignal> {
        if self.audio.queue().is_empty() && !self.playlist_tracks.is_empty() {
            self.audio
                .set_queue(PlayQueue::with_tracks(self.playlist_tracks.clone()));
        }
        self.audio
            .play()
            .map_err(|err| anyhow::anyhow!("play failed: {err}"))?;
        self.sync_ui_from_audio();
        self.refresh_context_panels().await;
        Ok(self.emit_playback_signal())
    }

    /// Pauses playback via `AudioEngine::pause` and emits `PlaybackStateChangedSignal`.
    pub fn on_transport_pause(&mut self) -> PlaybackStateChangedSignal {
        self.audio.pause();
        self.sync_ui_from_audio();
        self.emit_playback_signal()
    }

    /// Stops playback via `AudioEngine::stop` and emits `PlaybackStateChangedSignal`.
    pub fn on_transport_stop(&mut self) -> PlaybackStateChangedSignal {
        self.audio.stop();
        self.sync_ui_from_audio();
        self.emit_playback_signal()
    }

    /// Toggles Play/Pause via `AudioEngine::toggle` and emits `PlaybackStateChangedSignal`.
    pub async fn on_transport_toggle(&mut self) -> Result<PlaybackStateChangedSignal> {
        if self.audio.queue().is_empty() && !self.playlist_tracks.is_empty() {
            self.audio
                .set_queue(PlayQueue::with_tracks(self.playlist_tracks.clone()));
        }
        let prev_track_id = self.audio.current_track().map(|t| t.id.clone());
        self.audio
            .toggle()
            .map_err(|err| anyhow::anyhow!("toggle failed: {err}"))?;
        self.sync_ui_from_audio();
        let new_track_id = self.audio.current_track().map(|t| t.id.clone());
        if self.audio.state() == PlaybackState::Playing || prev_track_id != new_track_id {
            self.refresh_context_panels().await;
        }
        Ok(self.emit_playback_signal())
    }

    /// Advances to the next track via `AudioEngine::next` and refreshes context panels.
    pub async fn on_transport_next(&mut self) -> Result<PlaybackStateChangedSignal> {
        self.audio
            .next()
            .map_err(|err| anyhow::anyhow!("next failed: {err}"))?;
        self.sync_ui_from_audio();
        self.refresh_context_panels().await;
        Ok(self.emit_playback_signal())
    }

    /// Steps to the previous track via `AudioEngine::prev` and refreshes context panels.
    pub async fn on_transport_prev(&mut self) -> Result<PlaybackStateChangedSignal> {
        self.audio
            .prev()
            .map_err(|err| anyhow::anyhow!("prev failed: {err}"))?;
        self.sync_ui_from_audio();
        self.refresh_context_panels().await;
        Ok(self.emit_playback_signal())
    }

    /// Seeks within the current track via `AudioEngine::seek` and emits `PlaybackStateChangedSignal`.
    pub fn on_seek_secs(&mut self, secs: f64) -> Result<PlaybackStateChangedSignal> {
        match self.audio.seek(secs) {
            Ok(_) => {}
            Err(AudioError::EmptyQueue) => return Err(anyhow::anyhow!("cannot seek: empty queue")),
            Err(err) => return Err(anyhow::anyhow!("seek failed: {err}")),
        }
        self.sync_ui_from_audio();
        Ok(self.emit_playback_signal())
    }

    /// Updates playback volume via `AudioEngine::set_volume` and emits `PlaybackStateChangedSignal`.
    pub fn on_set_volume(&mut self, volume: f32) -> PlaybackStateChangedSignal {
        self.audio.set_volume(volume);
        self.sync_ui_from_audio();
        self.emit_playback_signal()
    }

    /// Refreshes `AmarokPluginSlot` context panels (`lyrics-story` and `auto-playlist-mood`).
    pub async fn refresh_context_panels(&mut self) {
        let current_track = self.audio.current_track().cloned();
        let track_param = current_track.as_ref().map_or(Value::Null, |t| {
            json!({
                "id": t.id,
                "title": t.title,
                "artist": t.artist,
                "album": t.album,
                "duration_ms": t.duration_ms,
                "path": t.path,
            })
        });

        let lyrics_widget = if self.plugin_host.pid(LYRICS_STORY_PLUGIN_ID).is_some() {
            match self
                .plugin_host
                .call(
                    LYRICS_STORY_PLUGIN_ID,
                    "amarok.panel.render",
                    json!({ "track": track_param }),
                )
                .await
            {
                Ok(resp) => resp
                    .result
                    .and_then(|v| v.get("widget").cloned())
                    .and_then(|w| serde_json::from_value::<WidgetNode>(w).ok()),
                Err(err) => {
                    warn!(plugin_id = LYRICS_STORY_PLUGIN_ID, error = %err, "lyrics-story RPC failed");
                    None
                }
            }
        } else {
            None
        };

        let resolved_lyrics =
            lyrics_widget.unwrap_or_else(|| fallback_lyrics_widget(current_track.as_ref()));
        self.update_plugin_panel_content(LYRICS_STORY_PLUGIN_ID, resolved_lyrics);

        if self.plugin_host.pid(AUTO_PLAYLIST_MOOD_PLUGIN_ID).is_some() {
            match self
                .plugin_host
                .call(
                    AUTO_PLAYLIST_MOOD_PLUGIN_ID,
                    "amarok.panel.render",
                    json!({ "mood": self.current_mood }),
                )
                .await
            {
                Ok(resp) => {
                    if let Some(widget) = resp
                        .result
                        .and_then(|v| v.get("widget").cloned())
                        .and_then(|w| serde_json::from_value::<WidgetNode>(w).ok())
                    {
                        self.update_plugin_panel_content(AUTO_PLAYLIST_MOOD_PLUGIN_ID, widget);
                    }
                }
                Err(err) => {
                    warn!(plugin_id = AUTO_PLAYLIST_MOOD_PLUGIN_ID, error = %err, "auto-playlist-mood RPC failed");
                }
            }
        }
    }

    /// Returns all emitted [`PlaybackStateChangedSignal`] events recorded by this controller.
    #[must_use]
    pub fn emitted_signals(&self) -> &[PlaybackStateChangedSignal] {
        &self.signal_log
    }

    /// Subscribes to live [`PlaybackStateChangedSignal`] broadcasts.
    #[must_use]
    pub fn subscribe_signals(&self) -> broadcast::Receiver<PlaybackStateChangedSignal> {
        self.signal_tx.subscribe()
    }

    /// Returns the current synchronized [`MprisStateSnapshot`].
    #[must_use]
    pub fn mpris_snapshot(&self) -> MprisStateSnapshot {
        self.audio.mpris_snapshot()
    }

    /// Handles a JSON-RPC 2.0 [`IpcRequest`] for `app_amarok.*` (and `amarok.*` aliases).
    pub async fn handle_ipc_request(&mut self, req: &IpcRequest) -> IpcResponse {
        match req.method.as_str() {
            "app_amarok.playback.control" | "amarok.playback.control" => {
                self.ipc_playback_control(req).await
            }
            "app_amarok.playback.play" | "amarok.playback.play" => self.ipc_play(req).await,
            "app_amarok.playback.pause" | "amarok.playback.pause" => self.ipc_pause(req),
            "app_amarok.playback.stop" | "amarok.playback.stop" => self.ipc_stop(req),
            "app_amarok.playback.next" | "amarok.playback.next" => self.ipc_next(req).await,
            "app_amarok.playback.prev"
            | "app_amarok.playback.previous"
            | "amarok.playback.prev"
            | "amarok.playback.previous" => self.ipc_prev(req).await,
            "app_amarok.playback.seek" | "amarok.playback.seek" => self.ipc_seek(req),
            "app_amarok.playback.volume" | "amarok.playback.volume" => self.ipc_volume(req),
            "app_amarok.playback.status"
            | "app_amarok.playback.state"
            | "amarok.playback.status"
            | "amarok.playback.state" => {
                let snap = self.audio.mpris_snapshot();
                match serde_json::to_value(snap) {
                    Ok(val) => IpcResponse::ok(req.id.clone(), val),
                    Err(err) => IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
                    ),
                }
            }
            "app_amarok.library.search" | "amarok.library.search" => self.ipc_library_search(req),
            "app_amarok.playlist.queue_mood" | "amarok.playlist.queue_mood" => {
                self.ipc_queue_mood(req).await
            }
            _ => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(
                    error_codes::METHOD_NOT_FOUND,
                    format!("method not found: {}", req.method),
                ),
            ),
        }
    }

    async fn ipc_playback_control(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            action: String,
            track_id: Option<String>,
            position_ms: Option<u64>,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("invalid params: {err}"),
                    ),
                );
            }
        };

        match params.action.as_str() {
            "play" => {
                self.ipc_play_with_track_id(req, params.track_id.as_deref())
                    .await
            }
            "pause" => self.ipc_pause(req),
            "stop" => self.ipc_stop(req),
            "next" => self.ipc_next(req).await,
            "prev" | "previous" => self.ipc_prev(req).await,
            "seek" => {
                let Some(pos_ms) = params.position_ms else {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(
                            error_codes::INVALID_PARAMS,
                            "position_ms is required for action 'seek'",
                        ),
                    );
                };
                self.ipc_seek_ms(req, pos_ms)
            }
            other => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(
                    error_codes::INVALID_PARAMS,
                    format!("unsupported playback action: {other}"),
                ),
            ),
        }
    }

    async fn ipc_play(&mut self, req: &IpcRequest) -> IpcResponse {
        let track_id = req.params.get("track_id").and_then(|v| v.as_str());
        self.ipc_play_with_track_id(req, track_id).await
    }

    async fn ipc_play_with_track_id(
        &mut self,
        req: &IpcRequest,
        track_id: Option<&str>,
    ) -> IpcResponse {
        if let Some(id) = track_id {
            if let Some(idx) = self.playlist_tracks.iter().position(|t| t.id == id) {
                if let Err(err) = self.on_playlist_row_click(idx).await {
                    return IpcResponse::err(
                        Some(req.id.clone()),
                        IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
                    );
                }
            } else {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(error_codes::NOT_FOUND, format!("track not found: {id}")),
                );
            }
        } else if let Err(err) = self.on_transport_play().await {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
            );
        }

        IpcResponse::ok(
            req.id.clone(),
            json!({
                "state": self.audio.state(),
                "track": self.audio.current_track(),
                "signal": self.audio.playback_signal(),
            }),
        )
    }

    fn ipc_pause(&mut self, req: &IpcRequest) -> IpcResponse {
        let signal = self.on_transport_pause();
        IpcResponse::ok(
            req.id.clone(),
            json!({
                "state": self.audio.state(),
                "signal": signal,
            }),
        )
    }

    fn ipc_stop(&mut self, req: &IpcRequest) -> IpcResponse {
        let signal = self.on_transport_stop();
        IpcResponse::ok(
            req.id.clone(),
            json!({
                "state": self.audio.state(),
                "signal": signal,
            }),
        )
    }

    async fn ipc_next(&mut self, req: &IpcRequest) -> IpcResponse {
        match self.on_transport_next().await {
            Ok(signal) => IpcResponse::ok(
                req.id.clone(),
                json!({
                    "state": self.audio.state(),
                    "track": self.audio.current_track(),
                    "signal": signal,
                }),
            ),
            Err(err) => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
            ),
        }
    }

    async fn ipc_prev(&mut self, req: &IpcRequest) -> IpcResponse {
        match self.on_transport_prev().await {
            Ok(signal) => IpcResponse::ok(
                req.id.clone(),
                json!({
                    "state": self.audio.state(),
                    "track": self.audio.current_track(),
                    "signal": signal,
                }),
            ),
            Err(err) => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
            ),
        }
    }

    fn ipc_seek(&mut self, req: &IpcRequest) -> IpcResponse {
        if let Some(pos_ms) = req.params.get("position_ms").and_then(|v| v.as_u64()) {
            return self.ipc_seek_ms(req, pos_ms);
        }
        if let Some(secs) = req.params.get("secs").and_then(|v| v.as_f64()) {
            return match self.on_seek_secs(secs) {
                Ok(signal) => IpcResponse::ok(
                    req.id.clone(),
                    json!({
                        "position_ms": self.audio.position_ms(),
                        "signal": signal,
                    }),
                ),
                Err(err) => IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
                ),
            };
        }

        IpcResponse::err(
            Some(req.id.clone()),
            IpcError::new(
                error_codes::INVALID_PARAMS,
                "position_ms or secs is required",
            ),
        )
    }

    fn ipc_seek_ms(&mut self, req: &IpcRequest, pos_ms: u64) -> IpcResponse {
        match self.on_seek_secs(pos_ms as f64 / 1_000.0) {
            Ok(signal) => IpcResponse::ok(
                req.id.clone(),
                json!({
                    "position_ms": self.audio.position_ms(),
                    "signal": signal,
                }),
            ),
            Err(err) => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
            ),
        }
    }

    fn ipc_volume(&mut self, req: &IpcRequest) -> IpcResponse {
        let Some(vol) = req.params.get("volume").and_then(|v| v.as_f64()) else {
            return IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INVALID_PARAMS, "volume is required"),
            );
        };
        let signal = self.on_set_volume(vol as f32);
        IpcResponse::ok(
            req.id.clone(),
            json!({
                "volume": self.audio.volume(),
                "signal": signal,
            }),
        )
    }

    fn ipc_library_search(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            query: String,
            limit: Option<usize>,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("invalid params: {err}"),
                    ),
                );
            }
        };

        let limit = params.limit.unwrap_or(25).clamp(1, 200);
        match self.on_quick_search(&params.query) {
            Ok(mut tracks) => {
                tracks.truncate(limit);
                IpcResponse::ok(req.id.clone(), json!({ "tracks": tracks }))
            }
            Err(err) => IpcResponse::err(
                Some(req.id.clone()),
                IpcError::new(error_codes::INTERNAL_ERROR, err.to_string()),
            ),
        }
    }

    async fn ipc_queue_mood(&mut self, req: &IpcRequest) -> IpcResponse {
        #[derive(Deserialize)]
        struct Params {
            mood: String,
            max_tracks: Option<usize>,
            replace_queue: Option<bool>,
        }

        let params: Params = match serde_json::from_value(req.params.clone()) {
            Ok(p) => p,
            Err(err) => {
                return IpcResponse::err(
                    Some(req.id.clone()),
                    IpcError::new(
                        error_codes::INVALID_PARAMS,
                        format!("invalid params: {err}"),
                    ),
                );
            }
        };

        let max_tracks = params.max_tracks.unwrap_or(20).clamp(1, 100);
        let replace_queue = params.replace_queue.unwrap_or(false);
        self.current_mood = params.mood.trim().to_lowercase();

        let queries = self
            .resolve_mood_queries(&params.mood, max_tracks, replace_queue)
            .await;

        let mut seen_paths = HashSet::new();
        let mut matched = Vec::new();
        for q in queries {
            if let Ok(found) = self.library.search_tracks(&q) {
                for track in found {
                    if seen_paths.insert(track.path.clone()) {
                        matched.push(track_to_info(&track));
                        if matched.len() >= max_tracks {
                            break;
                        }
                    }
                }
            }
            if matched.len() >= max_tracks {
                break;
            }
        }

        // Fallback to general tracks if mood keywords matched nothing in a small library.
        if matched.is_empty()
            && let Ok(all) = self.library.search_tracks("")
        {
            matched = all.iter().take(max_tracks).map(track_to_info).collect();
        }

        if replace_queue {
            self.audio
                .set_queue(PlayQueue::with_tracks(matched.clone()));
            self.set_playlist_tracks(&matched);
        } else {
            self.audio.queue_mut().extend(matched.clone());
            let mut combined = self.playlist_tracks.clone();
            combined.extend(matched.clone());
            self.set_playlist_tracks(&combined);
        }
        self.sync_ui_from_audio();
        self.refresh_context_panels().await;

        IpcResponse::ok(
            req.id.clone(),
            json!({
                "queued_count": matched.len(),
                "tracks": matched,
            }),
        )
    }

    async fn resolve_mood_queries(
        &mut self,
        mood: &str,
        max_tracks: usize,
        replace_queue: bool,
    ) -> Vec<String> {
        if self.plugin_host.pid(AUTO_PLAYLIST_MOOD_PLUGIN_ID).is_some()
            && let Ok(resp) = self
                .plugin_host
                .call(
                    AUTO_PLAYLIST_MOOD_PLUGIN_ID,
                    "amarok.playlist.propose_mood",
                    json!({
                        "mood": mood,
                        "max_tracks": max_tracks,
                        "replace_queue": replace_queue,
                    }),
                )
                .await
            && let Some(queries) = resp
                .result
                .as_ref()
                .and_then(|r| r.get("library_queries"))
                .and_then(|v| v.as_array())
        {
            let extracted: Vec<String> = queries
                .iter()
                .filter_map(|item| {
                    item.get("params")
                        .and_then(|p| p.get("query"))
                        .and_then(|q| q.as_str())
                        .map(str::to_owned)
                })
                .collect();
            if !extracted.is_empty() {
                return extracted;
            }
        }

        default_mood_queries(mood)
    }

    fn set_playlist_tracks(&mut self, infos: &[TrackInfo]) {
        self.playlist_tracks = infos.to_vec();
        let active_id = self.audio.current_track().map(|t| t.id.as_str());
        self.ui.playlist = infos
            .iter()
            .map(|info| info_to_entry(info, active_id == Some(info.id.as_str())))
            .collect();
    }

    fn sync_ui_from_audio(&mut self) {
        self.ui.transport.playback = match self.audio.state() {
            PlaybackState::Playing => UiPlaybackState::Playing,
            PlaybackState::Paused => UiPlaybackState::Paused,
            PlaybackState::Stopped => UiPlaybackState::Stopped,
        };
        self.ui.transport.volume = self.audio.volume();
        self.ui.transport.position_secs = (self.audio.position_ms() / 1_000) as u32;
        self.ui.transport.duration_secs = self
            .audio
            .current_track()
            .map_or(0, |t| (t.duration_ms / 1_000) as u32);

        let active_id = self.audio.current_track().map(|t| t.id.as_str());
        self.ui.active_track_index =
            active_id.and_then(|id| self.ui.playlist.iter().position(|entry| entry.id == id));

        for (idx, entry) in self.ui.playlist.iter_mut().enumerate() {
            entry.playing = self.ui.active_track_index == Some(idx);
        }
    }

    fn update_plugin_panel_content(&mut self, plugin_id: &str, content: WidgetNode) {
        if let Some(panel) = self
            .ui
            .plugin_panels
            .iter_mut()
            .find(|p| p.plugin_id == plugin_id)
        {
            panel.content = content;
        }
    }

    fn emit_playback_signal(&mut self) -> PlaybackStateChangedSignal {
        let signal = self.audio.playback_signal();
        if self.signal_log.len() >= MAX_SIGNAL_LOG {
            self.signal_log.remove(0);
        }
        self.signal_log.push(signal.clone());
        let _ = self.signal_tx.send(signal.clone());
        signal
    }
}

fn block_on_local<F: std::future::Future>(fut: F) -> Result<F::Output> {
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return Ok(tokio::task::block_in_place(|| handle.block_on(fut)));
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok(rt.block_on(fut))
}

impl WindowApp for LiveAmarokApp {
    fn title(&self) -> &str {
        "Kadenza"
    }

    fn initial_size(&self) -> (u32, u32) {
        let ctx = self.ui.render_context();
        let scale = self.ui.scale_factor();
        let w = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        let h = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;
        (w, h)
    }

    fn render(&mut self, ctx: &RenderContext) -> std::result::Result<Pixmap, ThemeError> {
        let scale = if ctx.scale_factor.is_finite() && ctx.scale_factor > 0.0 {
            ctx.scale_factor
        } else {
            1.0
        };
        let logical_w = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        let logical_h = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;
        self.ui.set_scale_factor(scale);
        self.ui.resize(logical_w, logical_h);
        self.ui
            .render_offscreen()
            .map_err(|err| ThemeError::Render(err.to_string()))
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let WindowPointerKind::Press {
            button: WindowPointerButton::Left,
        } = event.kind
        else {
            return false;
        };

        let scale = f64::from(self.ui.scale_factor());
        let phys_x = (event.x * scale) as f32;
        let phys_y = (event.y * scale) as f32;
        match block_on_local(self.on_pointer_click(phys_x, phys_y)) {
            Ok(Ok(ClickAction::QuickSearchFocused)) => {
                self.search_focused = true;
                true
            }
            Ok(Ok(
                ClickAction::PlaylistRowPlayed { .. } | ClickAction::TransportTriggered { .. },
            )) => {
                self.search_focused = false;
                true
            }
            Ok(Ok(ClickAction::None)) | Ok(Err(_)) | Err(_) => {
                self.search_focused = false;
                false
            }
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }

        if self.search_focused {
            match event.keysym {
                0xff1b | 0xff0d => {
                    self.search_focused = false;
                    return true;
                }
                0xff08 => {
                    let mut next = self.ui.transport.search_query.clone();
                    next.pop();
                    return self.on_quick_search(&next).is_ok();
                }
                _ => {
                    if !event.modifiers.ctrl
                        && !event.modifiers.alt
                        && let Some(text) = event.utf8.as_deref()
                        && !text.is_empty()
                    {
                        let mut next = self.ui.transport.search_query.clone();
                        next.push_str(text);
                        return self.on_quick_search(&next).is_ok();
                    }
                    return false;
                }
            }
        }

        match event.keysym {
            0x002f => {
                self.search_focused = true;
                true
            }
            0x0066 | 0x0046 if event.modifiers.ctrl => {
                self.search_focused = true;
                true
            }
            0x0020 if !event.modifiers.ctrl && !event.modifiers.alt => {
                matches!(block_on_local(self.on_transport_toggle()), Ok(Ok(_)))
            }
            0xff1b if !self.ui.transport.search_query.is_empty() => {
                self.on_quick_search("").is_ok()
            }
            _ => false,
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.ui.resize(width, height);
        self.ui.set_scale_factor(scale_factor);
    }

    fn tick(&mut self, _dt: f32) -> bool {
        if let Some(next_track) = self.audio.poll_auto_advance() {
            self.sync_ui_from_audio();
            let _ = next_track;
            return true;
        }
        false
    }
}

/// Resolves the canonical `app-amarok` Unix socket path (`$XDG_RUNTIME_DIR/krystal/app-amarok.sock`).
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir)
            .join("krystal")
            .join("app-amarok.sock")
    } else {
        PathBuf::from("/tmp/krystal-app-amarok.sock")
    }
}

/// Serves NDJSON JSON-RPC 2.0 requests on `socket_path` until `shutdown` becomes `true`.
pub async fn serve_ipc_socket(
    app: Rc<Mutex<LiveAmarokApp>>,
    socket_path: &Path,
    mut shutdown: watch::Receiver<bool>,
) -> Result<()> {
    if let Some(parent) = socket_path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("create socket parent dir {}", parent.display()))?;
    }
    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }

    let listener = UnixListener::bind(socket_path)
        .with_context(|| format!("bind app-amarok IPC socket at {}", socket_path.display()))?;
    info!(socket = %socket_path.display(), "listening on app-amarok Unix IPC socket");

    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            accept_res = listener.accept() => {
                match accept_res {
                    Ok((stream, _addr)) => {
                        let app_ref = Rc::clone(&app);
                        tokio::task::spawn_local(async move {
                            if let Err(err) = handle_ipc_connection(app_ref, stream).await {
                                warn!(error = %err, "app-amarok IPC client connection failed");
                            }
                        });
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to accept app-amarok IPC connection");
                    }
                }
            }
        }
    }

    if socket_path.exists() {
        let _ = std::fs::remove_file(socket_path);
    }
    Ok(())
}

async fn handle_ipc_connection(app: Rc<Mutex<LiveAmarokApp>>, stream: UnixStream) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<IpcRequest>(trimmed) {
            Ok(req) => {
                if let Err(err) = req.validate() {
                    IpcResponse::err(
                        Some(req.id),
                        IpcError::new(error_codes::INVALID_REQUEST, err.to_string()),
                    )
                } else {
                    let mut guard = app.lock().await;
                    guard.handle_ipc_request(&req).await
                }
            }
            Err(err) => IpcResponse::err(
                None,
                IpcError::new(error_codes::PARSE_ERROR, format!("parse error: {err}")),
            ),
        };

        let mut payload = serde_json::to_string(&response)?;
        payload.push('\n');
        writer.write_all(payload.as_bytes()).await?;
        writer.flush().await?;
    }

    Ok(())
}

fn track_to_info(track: &Track) -> TrackInfo {
    TrackInfo {
        id: track
            .id
            .map_or_else(|| track.path.clone(), |id| id.to_string()),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_secs.saturating_mul(1_000),
        path: track.path.clone(),
    }
}

fn info_to_entry(info: &TrackInfo, playing: bool) -> TrackEntry {
    TrackEntry {
        id: info.id.clone(),
        title: info.title.clone(),
        artist: info.artist.clone(),
        album: info.album.clone(),
        duration_secs: (info.duration_ms / 1_000) as u32,
        playing,
    }
}

fn rebuild_collection_from_tracks(tracks: &[Track]) -> Vec<CollectionNode> {
    let mut by_artist: BTreeMap<String, BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for track in tracks {
        let artist = if track.artist.is_empty() {
            "Unknown Artist".to_string()
        } else {
            track.artist.clone()
        };
        let album = if track.album.is_empty() {
            "Unknown Album".to_string()
        } else {
            track.album.clone()
        };
        by_artist
            .entry(artist)
            .or_default()
            .entry(album)
            .or_default()
            .push(track.title.clone());
    }

    by_artist
        .into_iter()
        .enumerate()
        .map(|(a_idx, (artist, albums))| CollectionNode {
            id: format!("artist-{a_idx}"),
            label: artist,
            kind: CollectionNodeKind::Artist,
            expanded: a_idx == 0,
            children: albums
                .into_iter()
                .enumerate()
                .map(|(b_idx, (album, _titles))| CollectionNode {
                    id: format!("album-{a_idx}-{b_idx}"),
                    label: album,
                    kind: CollectionNodeKind::Album,
                    expanded: false,
                    children: Vec::new(),
                })
                .collect(),
        })
        .collect()
}

fn fallback_lyrics_widget(track: Option<&TrackInfo>) -> WidgetNode {
    let Some(track) = track else {
        return AmarokPluginSlot::default_lyrics_story().content;
    };

    WidgetNode::Column {
        spacing: SemanticSpacing::Compact,
        children: vec![
            WidgetNode::Label {
                text: format!("{} — {}", track.title, track.artist),
                muted: false,
                monospace: false,
            },
            WidgetNode::Label {
                text: format!("Album: {}", track.album),
                muted: true,
                monospace: false,
            },
        ],
    }
}

fn default_mood_queries(mood: &str) -> Vec<String> {
    match mood.trim().to_lowercase().as_str() {
        "chill" => vec!["ambient", "lo-fi", "downtempo", "acoustic"],
        "focus" => vec!["instrumental", "soundtrack", "piano", "minimal"],
        "energetic" => vec!["synthwave", "electronic", "rock", "dance"],
        "melancholy" => vec!["shoegaze", "acoustic", "indie"],
        "late-night" => vec!["jazz", "trip-hop", "nocturne"],
        other => return vec![other.to_string()],
    }
    .into_iter()
    .map(str::to_string)
    .collect()
}

fn rect_contains(rect: &RenderRect, x: f32, y: f32) -> bool {
    let rx = rect.x as f32;
    let ry = rect.y as f32;
    let rw = rect.width as f32;
    let rh = rect.height as f32;
    x >= rx && x <= rx + rw && y >= ry && y <= ry + rh
}

fn normalized_x(rect: &RenderRect, x: f32) -> f32 {
    if rect.width == 0 {
        return 0.0;
    }
    ((x - rect.x as f32) / rect.width as f32).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::MprisPlaybackStatus;
    use krystal_protocol::ipc::RequestId;

    fn sample_library() -> MusicLibrary {
        let mut lib = MusicLibrary::open_in_memory().expect("open in-memory db");
        let tracks = vec![
            Track {
                id: None,
                path: "/music/synth/neon_horizon.flac".to_string(),
                title: "Neon Horizon".to_string(),
                artist: "Crystal Waves".to_string(),
                album: "Synthwave Nights".to_string(),
                genre: "Synthwave".to_string(),
                year: Some(2025),
                track_number: Some(1),
                duration_secs: 215,
                cover_art_hash: None,
            },
            Track {
                id: None,
                path: "/music/ambient/glass_rain.mp3".to_string(),
                title: "Glass Rain".to_string(),
                artist: "Plastik Echo".to_string(),
                album: "Ambient Aero".to_string(),
                genre: "Ambient".to_string(),
                year: Some(2026),
                track_number: Some(2),
                duration_secs: 184,
                cover_art_hash: None,
            },
            Track {
                id: None,
                path: "/music/synth/midnight_bus.ogg".to_string(),
                title: "Midnight Bus".to_string(),
                artist: "Crystal Waves".to_string(),
                album: "Synthwave Nights".to_string(),
                genre: "Electronic".to_string(),
                year: Some(2025),
                track_number: Some(3),
                duration_secs: 240,
                cover_art_hash: None,
            },
        ];
        lib.upsert_tracks_batch(&tracks)
            .expect("insert sample tracks");
        lib
    }

    #[tokio::test]
    async fn quick_search_updates_ui_playlist_from_sqlite() {
        let lib = sample_library();
        let mut app = LiveAmarokApp::new_headless(lib, ThemeManifest::plastik_2026(), 1.0);
        assert_eq!(app.ui.playlist.len(), 3);

        let started = std::time::Instant::now();
        let results = app.on_quick_search("Crystal").expect("quick search");
        assert!(started.elapsed().as_millis() < 20);
        assert_eq!(results.len(), 2);
        assert_eq!(app.ui.transport.search_query, "Crystal");
        assert_eq!(app.ui.playlist.len(), 2);
        assert_eq!(app.ui.playlist[0].title, "Neon Horizon");
        assert_eq!(app.ui.playlist[1].title, "Midnight Bus");
    }

    #[tokio::test]
    async fn clicking_playlist_row_and_transport_buttons_drives_audio_and_mpris() {
        let lib = sample_library();
        let mut app = LiveAmarokApp::new_headless(lib, ThemeManifest::plastik_2026(), 1.0);
        let ctx = app.ui.render_context();
        let layout = app.ui.compute_layout(&ctx);

        // Click second playlist row (sorted by artist, album, track_number, title -> Midnight Bus)
        let expected_row1 = app.ui.playlist[1].title.clone();
        let expected_row2 = app.ui.playlist[2].title.clone();
        let row1 = layout.playlist_rows[1];
        let action = app
            .on_pointer_click(row1.x as f32 + 8.0, row1.y as f32 + 4.0)
            .await
            .expect("click playlist row 1");
        assert!(matches!(
            action,
            ClickAction::PlaylistRowPlayed { row: 1, .. }
        ));
        assert_eq!(app.audio.state(), PlaybackState::Playing);
        assert_eq!(app.ui.transport.playback, UiPlaybackState::Playing);
        assert_eq!(app.ui.active_track_index, Some(1));
        assert!(app.ui.playlist[1].playing);

        let snap = app.mpris_snapshot();
        assert_eq!(snap.playback_status, MprisPlaybackStatus::Playing);
        assert_eq!(
            snap.metadata.as_ref().map(|m| m.title.as_str()),
            Some(expected_row1.as_str())
        );

        // Verify lyrics-story context panel refreshed to current track
        let lyrics_panel = app
            .ui
            .plugin_panels
            .iter()
            .find(|p| p.plugin_id == LYRICS_STORY_PLUGIN_ID)
            .expect("lyrics-story panel");
        let panel_json = serde_json::to_string(&lyrics_panel.content).unwrap();
        assert!(panel_json.contains(&expected_row1));

        // Click Play/Pause button -> pauses
        let pp = layout.transport_controls.play_pause;
        app.on_pointer_click(pp.x as f32 + 4.0, pp.y as f32 + 4.0)
            .await
            .expect("click play/pause");
        assert_eq!(app.audio.state(), PlaybackState::Paused);
        assert_eq!(
            app.mpris_snapshot().playback_status,
            MprisPlaybackStatus::Paused
        );

        // Click Next button -> advances to row 2
        let next_btn = layout.transport_controls.next;
        app.on_pointer_click(next_btn.x as f32 + 4.0, next_btn.y as f32 + 4.0)
            .await
            .expect("click next");
        assert_eq!(app.audio.state(), PlaybackState::Playing);
        assert_eq!(app.ui.active_track_index, Some(2));
        assert_eq!(
            app.mpris_snapshot()
                .metadata
                .as_ref()
                .map(|m| m.title.as_str()),
            Some(expected_row2.as_str())
        );

        // Click Stop button -> stops
        let stop_btn = layout.transport_controls.stop;
        app.on_pointer_click(stop_btn.x as f32 + 4.0, stop_btn.y as f32 + 4.0)
            .await
            .expect("click stop");
        assert_eq!(app.audio.state(), PlaybackState::Stopped);
        assert_eq!(
            app.mpris_snapshot().playback_status,
            MprisPlaybackStatus::Stopped
        );
        assert!(app.emitted_signals().len() >= 4);
    }

    #[tokio::test]
    async fn ipc_socket_library_search_and_playback_roundtrip() {
        let lib = sample_library();
        let app = Rc::new(Mutex::new(LiveAmarokApp::new_headless(
            lib,
            ThemeManifest::plastik_2026(),
            1.0,
        )));

        let sock_path = std::env::temp_dir().join(format!(
            "krystal-amarok-test-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let server_app = Rc::clone(&app);
        let server_path = sock_path.clone();
        let local = tokio::task::LocalSet::new();
        local
            .run_until(async move {
                let server_task = tokio::task::spawn_local(async move {
                    serve_ipc_socket(server_app, &server_path, shutdown_rx)
                        .await
                        .expect("serve ipc socket");
                });

                // Wait briefly for socket to bind
                for _ in 0..40 {
                    if sock_path.exists() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }

                let stream = UnixStream::connect(&sock_path)
                    .await
                    .expect("connect to app-amarok.sock");
                let (reader, mut writer) = stream.into_split();
                let mut lines = BufReader::new(reader).lines();

                // 1. app_amarok.library.search
                let search_req = IpcRequest::new(
                    RequestId::Number(1),
                    "app_amarok.library.search",
                    json!({ "query": "Glass", "limit": 10 }),
                );
                let mut payload = serde_json::to_string(&search_req).unwrap();
                payload.push('\n');
                writer.write_all(payload.as_bytes()).await.unwrap();
                writer.flush().await.unwrap();

                let resp_line = lines.next_line().await.unwrap().unwrap();
                let resp: IpcResponse = serde_json::from_str(&resp_line).unwrap();
                assert!(resp.error.is_none());
                let tracks = resp.result.unwrap()["tracks"].as_array().unwrap().clone();
                assert_eq!(tracks.len(), 1);
                assert_eq!(tracks[0]["title"], "Glass Rain");

                // 2. app_amarok.playlist.queue_mood
                let mood_req = IpcRequest::new(
                    RequestId::Number(2),
                    "app_amarok.playlist.queue_mood",
                    json!({ "mood": "energetic", "max_tracks": 5, "replace_queue": true }),
                );
                let mut mood_payload = serde_json::to_string(&mood_req).unwrap();
                mood_payload.push('\n');
                writer.write_all(mood_payload.as_bytes()).await.unwrap();
                writer.flush().await.unwrap();

                let mood_line = lines.next_line().await.unwrap().unwrap();
                let mood_resp: IpcResponse = serde_json::from_str(&mood_line).unwrap();
                assert!(mood_resp.error.is_none());
                assert!(mood_resp.result.unwrap()["queued_count"].as_u64().unwrap() >= 1);

                // 3. app_amarok.playback.play
                let play_req =
                    IpcRequest::new(RequestId::Number(3), "app_amarok.playback.play", json!({}));
                let mut play_payload = serde_json::to_string(&play_req).unwrap();
                play_payload.push('\n');
                writer.write_all(play_payload.as_bytes()).await.unwrap();
                writer.flush().await.unwrap();

                let play_line = lines.next_line().await.unwrap().unwrap();
                let play_resp: IpcResponse = serde_json::from_str(&play_line).unwrap();
                assert!(play_resp.error.is_none());
                assert_eq!(play_resp.result.unwrap()["state"], "playing");

                let _ = shutdown_tx.send(true);
                let _ = server_task.await;
            })
            .await;
    }

    #[test]
    fn window_host_render_once_headless_at_1x_and_1_5x() {
        let lib = MusicLibrary::open_in_memory().expect("in-memory db");
        let mut app = LiveAmarokApp::new_headless(lib, ThemeManifest::plastik_2026(), 1.0);

        let px_1x = theme_engine::WindowHost::render_once_headless(&mut app, 1280, 800, 1.0)
            .expect("render 1.0x");
        assert_eq!(px_1x.width(), 1280);
        assert_eq!(px_1x.height(), 800);
        assert!(px_1x.data().chunks_exact(4).any(|rgba| rgba[3] > 0));

        let px_15x = theme_engine::WindowHost::render_once_headless(&mut app, 1280, 800, 1.5)
            .expect("render 1.5x");
        assert_eq!(px_15x.width(), 1920);
        assert_eq!(px_15x.height(), 1200);
        assert!(px_15x.data().chunks_exact(4).any(|rgba| rgba[3] > 0));
    }
}
