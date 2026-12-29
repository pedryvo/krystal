//! Audio playback engine, queue management, and MPRIS2/protocol synchronization
//! for `app-amarok`.

use std::fs::File;
use std::io::BufReader;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use krystal_protocol::{PlaybackState, PlaybackStateChangedSignal, TrackInfo};
use rodio::{Decoder, OutputStream, OutputStreamHandle, Sink};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors returned by [`AudioEngine`] and [`PlayQueue`] operations.
#[derive(Debug, Error)]
pub enum AudioError {
    #[error("playback queue is empty")]
    EmptyQueue,

    #[error("queue index {index} out of bounds (len {len})")]
    IndexOutOfBounds { index: usize, len: usize },

    #[error("failed to open audio file '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to decode audio file '{path}': {message}")]
    Decode { path: String, message: String },

    #[error("audio sink error: {0}")]
    Sink(String),
}

/// Repeat mode for [`PlayQueue`], aligned with MPRIS2 `LoopStatus`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    One,
    All,
}

/// Playback queue with repeat and shuffle support.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlayQueue {
    tracks: Vec<TrackInfo>,
    current_index: Option<usize>,
    repeat: RepeatMode,
    shuffle: bool,
    shuffle_order: Vec<usize>,
    shuffle_pos: Option<usize>,
}

impl PlayQueue {
    /// Creates an empty playback queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a playback queue pre-populated with `tracks`.
    ///
    /// If `tracks` is non-empty, `current_index` is initialized to `Some(0)`.
    #[must_use]
    pub fn with_tracks(tracks: Vec<TrackInfo>) -> Self {
        let current_index = if tracks.is_empty() { None } else { Some(0) };
        let mut queue = Self {
            tracks,
            current_index,
            repeat: RepeatMode::Off,
            shuffle: false,
            shuffle_order: Vec::new(),
            shuffle_pos: None,
        };
        queue.rebuild_shuffle_order(default_seed());
        queue
    }

    /// Appends a track to the end of the queue.
    pub fn push(&mut self, track: TrackInfo) {
        let new_idx = self.tracks.len();
        self.tracks.push(track);
        if self.current_index.is_none() {
            self.current_index = Some(0);
        }
        if self.shuffle {
            self.shuffle_order.push(new_idx);
            if self.shuffle_pos.is_none() {
                self.shuffle_pos = Some(0);
            }
        }
    }

    /// Appends multiple tracks to the queue.
    pub fn extend<I>(&mut self, tracks: I)
    where
        I: IntoIterator<Item = TrackInfo>,
    {
        for track in tracks {
            self.push(track);
        }
    }

    /// Clears all tracks from the queue.
    pub fn clear(&mut self) {
        self.tracks.clear();
        self.current_index = None;
        self.shuffle_order.clear();
        self.shuffle_pos = None;
    }

    /// Removes the track at `index` and adjusts `current_index` if needed.
    pub fn remove(&mut self, index: usize) -> Option<TrackInfo> {
        if index >= self.tracks.len() {
            return None;
        }
        let removed = self.tracks.remove(index);
        if self.tracks.is_empty() {
            self.current_index = None;
            self.shuffle_order.clear();
            self.shuffle_pos = None;
            return Some(removed);
        }

        if let Some(cur) = self.current_index {
            if index < cur {
                self.current_index = Some(cur - 1);
            } else if index == cur && cur >= self.tracks.len() {
                self.current_index = Some(self.tracks.len() - 1);
            }
        }

        if self.shuffle {
            self.rebuild_shuffle_order(default_seed());
        }

        Some(removed)
    }

    /// Returns the number of tracks in the queue.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    /// Returns `true` if the queue contains no tracks.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    /// Returns a slice of all queued tracks.
    #[must_use]
    pub fn tracks(&self) -> &[TrackInfo] {
        &self.tracks
    }

    /// Returns the currently selected track index.
    #[must_use]
    pub const fn current_index(&self) -> Option<usize> {
        self.current_index
    }

    /// Returns a reference to the currently selected track, if any.
    #[must_use]
    pub fn current_track(&self) -> Option<&TrackInfo> {
        self.current_index.and_then(|idx| self.tracks.get(idx))
    }

    /// Sets the current track index, validating bounds.
    pub fn set_current_index(&mut self, index: usize) -> Result<(), AudioError> {
        if index >= self.tracks.len() {
            return Err(AudioError::IndexOutOfBounds {
                index,
                len: self.tracks.len(),
            });
        }
        self.current_index = Some(index);
        if self.shuffle {
            self.shuffle_pos = self.shuffle_order.iter().position(|&i| i == index);
        }
        Ok(())
    }

    /// Returns the active [`RepeatMode`].
    #[must_use]
    pub const fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    /// Sets the active [`RepeatMode`].
    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    /// Returns whether shuffle mode is enabled.
    #[must_use]
    pub const fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Enables or disables shuffle mode using a time-based seed.
    pub fn set_shuffle(&mut self, enabled: bool) {
        self.set_shuffle_with_seed(enabled, default_seed());
    }

    /// Enables or disables shuffle mode using an explicit deterministic seed.
    pub fn set_shuffle_with_seed(&mut self, enabled: bool, seed: u64) {
        self.shuffle = enabled;
        if enabled {
            self.rebuild_shuffle_order(seed);
        } else {
            self.shuffle_order.clear();
            self.shuffle_pos = None;
        }
    }

    /// Returns the current shuffle traversal order (indices into `tracks`).
    #[must_use]
    pub fn shuffle_order(&self) -> &[usize] {
        &self.shuffle_order
    }

    /// Advances to the next track according to `repeat` and `shuffle` settings.
    ///
    /// Returns `Some(track_index)` if a next track is selected, or `None` if
    /// the queue is empty or reached the end with [`RepeatMode::Off`].
    pub fn advance_next(&mut self) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.repeat == RepeatMode::One {
            let idx = self.current_index.unwrap_or(0);
            self.current_index = Some(idx);
            return Some(idx);
        }

        if self.shuffle {
            if self.shuffle_order.len() != self.tracks.len() {
                self.rebuild_shuffle_order(default_seed());
            }
            let pos = match self.shuffle_pos {
                Some(p) if p + 1 < self.shuffle_order.len() => Some(p + 1),
                Some(_) if self.repeat == RepeatMode::All => Some(0),
                Some(_) => None,
                None => Some(0),
            };
            return match pos {
                Some(p) => {
                    self.shuffle_pos = Some(p);
                    let idx = self.shuffle_order[p];
                    self.current_index = Some(idx);
                    Some(idx)
                }
                None => None,
            };
        }

        let next = match self.current_index {
            Some(i) if i + 1 < self.tracks.len() => Some(i + 1),
            Some(_) if self.repeat == RepeatMode::All => Some(0),
            Some(_) => None,
            None => Some(0),
        };
        if let Some(idx) = next {
            self.current_index = Some(idx);
        }
        next
    }

    /// Moves to the previous track according to `repeat` and `shuffle` settings.
    ///
    /// Returns `Some(track_index)` if a previous track is selected, or `None` if
    /// the queue is empty or at the beginning with [`RepeatMode::Off`].
    pub fn step_prev(&mut self) -> Option<usize> {
        if self.tracks.is_empty() {
            return None;
        }

        if self.repeat == RepeatMode::One {
            let idx = self.current_index.unwrap_or(0);
            self.current_index = Some(idx);
            return Some(idx);
        }

        if self.shuffle {
            if self.shuffle_order.len() != self.tracks.len() {
                self.rebuild_shuffle_order(default_seed());
            }
            let pos = match self.shuffle_pos {
                Some(p) if p > 0 => Some(p - 1),
                Some(_) if self.repeat == RepeatMode::All => Some(self.shuffle_order.len() - 1),
                Some(_) => None,
                None => Some(0),
            };
            return match pos {
                Some(p) => {
                    self.shuffle_pos = Some(p);
                    let idx = self.shuffle_order[p];
                    self.current_index = Some(idx);
                    Some(idx)
                }
                None => None,
            };
        }

        let prev = match self.current_index {
            Some(i) if i > 0 => Some(i - 1),
            Some(_) if self.repeat == RepeatMode::All => Some(self.tracks.len() - 1),
            Some(_) => None,
            None => Some(0),
        };
        if let Some(idx) = prev {
            self.current_index = Some(idx);
        }
        prev
    }

    /// Returns `true` if `advance_next` would yield a track without mutating state.
    #[must_use]
    pub fn can_go_next(&self) -> bool {
        if self.tracks.is_empty() {
            return false;
        }
        if self.repeat != RepeatMode::Off {
            return true;
        }
        if self.shuffle {
            match self.shuffle_pos {
                Some(p) => p + 1 < self.shuffle_order.len(),
                None => true,
            }
        } else {
            match self.current_index {
                Some(i) => i + 1 < self.tracks.len(),
                None => true,
            }
        }
    }

    /// Returns `true` if `step_prev` would yield a track without mutating state.
    #[must_use]
    pub fn can_go_prev(&self) -> bool {
        if self.tracks.is_empty() {
            return false;
        }
        if self.repeat != RepeatMode::Off {
            return true;
        }
        if self.shuffle {
            match self.shuffle_pos {
                Some(p) => p > 0,
                None => true,
            }
        } else {
            match self.current_index {
                Some(i) => i > 0,
                None => true,
            }
        }
    }

    fn rebuild_shuffle_order(&mut self, seed: u64) {
        let len = self.tracks.len();
        if len == 0 {
            self.shuffle_order.clear();
            self.shuffle_pos = None;
            return;
        }

        let mut order: Vec<usize> = (0..len).collect();
        let mut state = if seed == 0 {
            0x9e37_79b9_7f4a_7c15
        } else {
            seed
        };
        for i in (1..len).rev() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let j = (state as usize) % (i + 1);
            order.swap(i, j);
        }

        // Keep the currently selected track at position 0 when shuffling mid-playback.
        if let Some(cur) = self.current_index
            && let Some(pos) = order.iter().position(|&idx| idx == cur)
        {
            order.swap(0, pos);
            self.shuffle_pos = Some(0);
        } else {
            self.shuffle_pos = Some(0);
        }

        self.shuffle_order = order;
    }
}

fn default_seed() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517c_c1b7_2722_0a95)
}

/// MPRIS2 `LoopStatus` representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MprisLoopStatus {
    None,
    Track,
    Playlist,
}

impl From<RepeatMode> for MprisLoopStatus {
    fn from(mode: RepeatMode) -> Self {
        match mode {
            RepeatMode::Off => Self::None,
            RepeatMode::One => Self::Track,
            RepeatMode::All => Self::Playlist,
        }
    }
}

impl From<MprisLoopStatus> for RepeatMode {
    fn from(status: MprisLoopStatus) -> Self {
        match status {
            MprisLoopStatus::None => Self::Off,
            MprisLoopStatus::Track => Self::One,
            MprisLoopStatus::Playlist => Self::All,
        }
    }
}

/// MPRIS2 `PlaybackStatus` string values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MprisPlaybackStatus {
    Playing,
    Paused,
    Stopped,
}

impl From<PlaybackState> for MprisPlaybackStatus {
    fn from(state: PlaybackState) -> Self {
        match state {
            PlaybackState::Playing => Self::Playing,
            PlaybackState::Paused => Self::Paused,
            PlaybackState::Stopped => Self::Stopped,
        }
    }
}

impl MprisPlaybackStatus {
    /// Returns the canonical MPRIS2 string (`"Playing"`, `"Paused"`, or `"Stopped"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Stopped => "Stopped",
        }
    }
}

/// MPRIS2 track metadata dictionary projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MprisMetadata {
    pub track_id: String,
    pub title: String,
    pub artist: Vec<String>,
    pub album: String,
    pub length_us: u64,
    pub url: String,
}

impl From<&TrackInfo> for MprisMetadata {
    fn from(track: &TrackInfo) -> Self {
        Self {
            track_id: format!("/org/krystal/Amarok/Track/{}", track.id),
            title: track.title.clone(),
            artist: vec![track.artist.clone()],
            album: track.album.clone(),
            length_us: track.duration_ms.saturating_mul(1_000),
            url: format!("file://{}", track.path),
        }
    }
}

/// Synchronized MPRIS2 + `krystal-protocol` state snapshot for `media-mini-control` and `ai-hub`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MprisStateSnapshot {
    pub playback_state: PlaybackState,
    pub playback_status: MprisPlaybackStatus,
    pub loop_status: MprisLoopStatus,
    pub shuffle: bool,
    pub volume: f64,
    pub position_us: u64,
    pub can_go_next: bool,
    pub can_go_previous: bool,
    pub can_play: bool,
    pub can_pause: bool,
    pub can_seek: bool,
    pub can_control: bool,
    pub metadata: Option<MprisMetadata>,
    pub signal: PlaybackStateChangedSignal,
}

/// Commands accepted by [`AudioEngine::apply_mpris_command`] from MPRIS2 / `media-mini-control` / `ai-hub`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum MprisCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    SeekSecs { secs: f64 },
    SetVolume { volume: f32 },
    SetLoopStatus { loop_status: MprisLoopStatus },
    SetShuffle { shuffle: bool },
}

struct AudioOutput {
    _stream: OutputStream,
    _handle: OutputStreamHandle,
    sink: Sink,
}

/// Core audio playback engine wrapping `rodio` with headless fallback.
pub struct AudioEngine {
    output: Option<AudioOutput>,
    queue: PlayQueue,
    state: PlaybackState,
    volume: f32,
    position_ms: u64,
}

impl AudioEngine {
    /// Creates a new [`AudioEngine`], attempting to initialize `rodio` audio output.
    ///
    /// If no ALSA/Pulse/PipeWire audio device is available (e.g. headless CI/sandbox),
    /// the engine gracefully falls back to headless mode.
    #[must_use]
    pub fn new() -> Self {
        let output = OutputStream::try_default()
            .ok()
            .and_then(|(stream, handle)| {
                Sink::try_new(&handle).ok().map(|sink| AudioOutput {
                    _stream: stream,
                    _handle: handle,
                    sink,
                })
            });

        Self {
            output,
            queue: PlayQueue::new(),
            state: PlaybackState::Stopped,
            volume: 1.0,
            position_ms: 0,
        }
    }

    /// Creates an explicitly headless [`AudioEngine`] with no audio hardware backend.
    #[must_use]
    pub fn new_headless() -> Self {
        Self {
            output: None,
            queue: PlayQueue::new(),
            state: PlaybackState::Stopped,
            volume: 1.0,
            position_ms: 0,
        }
    }

    /// Returns `true` if running in headless fallback mode without an audio device.
    #[must_use]
    pub fn is_headless(&self) -> bool {
        self.output.is_none()
    }

    /// Returns an immutable reference to the playback queue.
    #[must_use]
    pub const fn queue(&self) -> &PlayQueue {
        &self.queue
    }

    /// Returns a mutable reference to the playback queue.
    pub fn queue_mut(&mut self) -> &mut PlayQueue {
        &mut self.queue
    }

    /// Replaces the playback queue and resets playback to [`PlaybackState::Stopped`].
    pub fn set_queue(&mut self, queue: PlayQueue) {
        self.stop();
        self.queue = queue;
    }

    /// Returns the current [`PlaybackState`].
    #[must_use]
    pub const fn state(&self) -> PlaybackState {
        self.state
    }

    /// Returns the current normalized volume in `0.0..=1.0`.
    #[must_use]
    pub const fn volume(&self) -> f32 {
        self.volume
    }

    /// Returns the current playback position in milliseconds.
    #[must_use]
    pub fn position_ms(&self) -> u64 {
        if let Some(output) = &self.output
            && self.state == PlaybackState::Playing
        {
            return output.sink.get_pos().as_millis() as u64;
        }
        self.position_ms
    }

    /// Returns the currently selected [`TrackInfo`], if any.
    #[must_use]
    pub fn current_track(&self) -> Option<&TrackInfo> {
        self.queue.current_track()
    }

    /// Starts or resumes playback of the current track.
    pub fn play(&mut self) -> Result<(), AudioError> {
        if self.queue.is_empty() {
            return Err(AudioError::EmptyQueue);
        }

        if self.queue.current_index().is_none() {
            self.queue.set_current_index(0)?;
        }

        if self.state == PlaybackState::Paused {
            if let Some(output) = &self.output {
                output.sink.play();
            }
            self.state = PlaybackState::Playing;
            return Ok(());
        }

        self.load_and_play_current()
    }

    /// Selects and plays the track at `index`.
    pub fn play_index(&mut self, index: usize) -> Result<(), AudioError> {
        self.queue.set_current_index(index)?;
        self.position_ms = 0;
        self.load_and_play_current()
    }

    /// Pauses playback if currently playing.
    pub fn pause(&mut self) {
        if self.state == PlaybackState::Playing {
            if let Some(output) = &self.output {
                self.position_ms = output.sink.get_pos().as_millis() as u64;
                output.sink.pause();
            }
            self.state = PlaybackState::Paused;
        }
    }

    /// Stops playback and resets the position to `0`.
    pub fn stop(&mut self) {
        if let Some(output) = &self.output {
            output.sink.stop();
        }
        self.state = PlaybackState::Stopped;
        self.position_ms = 0;
    }

    /// Toggles between [`PlaybackState::Playing`] and [`PlaybackState::Paused`].
    pub fn toggle(&mut self) -> Result<PlaybackState, AudioError> {
        match self.state {
            PlaybackState::Playing => {
                self.pause();
                Ok(self.state)
            }
            PlaybackState::Paused | PlaybackState::Stopped => {
                self.play()?;
                Ok(self.state)
            }
        }
    }

    /// Advances to the next track in the queue and starts playback if available.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<TrackInfo>, AudioError> {
        if self.queue.is_empty() {
            return Err(AudioError::EmptyQueue);
        }
        match self.queue.advance_next() {
            Some(_) => {
                self.position_ms = 0;
                self.load_and_play_current()?;
                Ok(self.queue.current_track().cloned())
            }
            None => {
                self.stop();
                Ok(None)
            }
        }
    }

    /// Checks whether the active audio sink has drained (track finished) and
    /// automatically advances to the next track in the queue.
    pub fn poll_auto_advance(&mut self) -> Option<TrackInfo> {
        if self.state != PlaybackState::Playing {
            return None;
        }
        let finished = self.output.as_ref().is_some_and(|out| out.sink.empty());
        if !finished {
            return None;
        }
        self.next().ok().flatten()
    }

    /// Moves to the previous track in the queue and starts playback if available.
    pub fn prev(&mut self) -> Result<Option<TrackInfo>, AudioError> {
        if self.queue.is_empty() {
            return Err(AudioError::EmptyQueue);
        }
        match self.queue.step_prev() {
            Some(_) => {
                self.position_ms = 0;
                self.load_and_play_current()?;
                Ok(self.queue.current_track().cloned())
            }
            None => {
                self.stop();
                Ok(None)
            }
        }
    }

    /// Seeks to `secs` within the current track, clamping to `0.0..=duration`.
    ///
    /// Returns the resulting position in milliseconds.
    pub fn seek(&mut self, secs: f64) -> Result<u64, AudioError> {
        let track = self.queue.current_track().ok_or(AudioError::EmptyQueue)?;
        let sanitized_secs = if secs.is_nan() { 0.0 } else { secs.max(0.0) };
        let requested_ms = (sanitized_secs * 1_000.0).round() as u64;
        let clamped_ms = if track.duration_ms > 0 {
            requested_ms.min(track.duration_ms)
        } else {
            requested_ms
        };

        if let Some(output) = &self.output {
            output
                .sink
                .try_seek(Duration::from_millis(clamped_ms))
                .map_err(|e| AudioError::Sink(e.to_string()))?;
        }

        self.position_ms = clamped_ms;
        Ok(clamped_ms)
    }

    /// Sets playback volume, clamping to `0.0..=1.0`, and returns the clamped value.
    pub fn set_volume(&mut self, volume: f32) -> f32 {
        let clamped = if volume.is_nan() {
            0.0
        } else {
            volume.clamp(0.0, 1.0)
        };
        self.volume = clamped;
        if let Some(output) = &self.output {
            output.sink.set_volume(clamped);
        }
        clamped
    }

    /// Generates a [`PlaybackStateChangedSignal`] for `krystal-protocol` D-Bus/IPC consumers.
    #[must_use]
    pub fn playback_signal(&self) -> PlaybackStateChangedSignal {
        let track = self.current_track();
        PlaybackStateChangedSignal {
            state: self.state,
            track_id: track.map(|t| t.id.clone()),
            title: track.map(|t| t.title.clone()),
            artist: track.map(|t| t.artist.clone()),
            position_ms: self.position_ms(),
            duration_ms: track.map_or(0, |t| t.duration_ms),
        }
    }

    /// Generates a synchronized [`MprisStateSnapshot`] for `media-mini-control` and `ai-hub`.
    #[must_use]
    pub fn mpris_snapshot(&self) -> MprisStateSnapshot {
        let track = self.current_track();
        let has_track = track.is_some();
        let position_ms = self.position_ms();

        MprisStateSnapshot {
            playback_state: self.state,
            playback_status: self.state.into(),
            loop_status: self.queue.repeat().into(),
            shuffle: self.queue.shuffle(),
            volume: f64::from(self.volume),
            position_us: position_ms.saturating_mul(1_000),
            can_go_next: self.queue.can_go_next(),
            can_go_previous: self.queue.can_go_prev(),
            can_play: has_track,
            can_pause: has_track && self.state == PlaybackState::Playing,
            can_seek: has_track,
            can_control: true,
            metadata: track.map(MprisMetadata::from),
            signal: self.playback_signal(),
        }
    }

    /// Dispatches an [`MprisCommand`] and returns the updated [`MprisStateSnapshot`].
    pub fn apply_mpris_command(
        &mut self,
        command: MprisCommand,
    ) -> Result<MprisStateSnapshot, AudioError> {
        match command {
            MprisCommand::Play => self.play()?,
            MprisCommand::Pause => self.pause(),
            MprisCommand::PlayPause => {
                self.toggle()?;
            }
            MprisCommand::Stop => self.stop(),
            MprisCommand::Next => {
                self.next()?;
            }
            MprisCommand::Previous => {
                self.prev()?;
            }
            MprisCommand::SeekSecs { secs } => {
                self.seek(secs)?;
            }
            MprisCommand::SetVolume { volume } => {
                self.set_volume(volume);
            }
            MprisCommand::SetLoopStatus { loop_status } => {
                self.queue.set_repeat(loop_status.into());
            }
            MprisCommand::SetShuffle { shuffle } => {
                self.queue.set_shuffle(shuffle);
            }
        }
        Ok(self.mpris_snapshot())
    }

    fn load_and_play_current(&mut self) -> Result<(), AudioError> {
        let track = self
            .queue
            .current_track()
            .ok_or(AudioError::EmptyQueue)?
            .clone();

        if let Some(output) = &self.output {
            let file = File::open(&track.path).map_err(|source| AudioError::Io {
                path: track.path.clone(),
                source,
            })?;
            let decoder = Decoder::new(BufReader::new(file)).map_err(|e| AudioError::Decode {
                path: track.path.clone(),
                message: e.to_string(),
            })?;
            output.sink.stop();
            output.sink.set_volume(self.volume);
            output.sink.append(decoder);
            output.sink.play();
        }

        self.state = PlaybackState::Playing;
        self.position_ms = 0;
        Ok(())
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_tracks(count: usize) -> Vec<TrackInfo> {
        (0..count)
            .map(|i| TrackInfo {
                id: format!("trk-{i}"),
                title: format!("Track {i}"),
                artist: format!("Artist {i}"),
                album: "Album".to_owned(),
                duration_ms: 180_000,
                path: format!("/music/track_{i}.flac"),
            })
            .collect()
    }

    #[test]
    fn queue_navigation_repeat_off() {
        let mut queue = PlayQueue::with_tracks(sample_tracks(3));
        assert_eq!(queue.current_index(), Some(0));
        assert!(!queue.can_go_prev());
        assert!(queue.can_go_next());

        assert_eq!(queue.step_prev(), None);
        assert_eq!(queue.advance_next(), Some(1));
        assert_eq!(queue.advance_next(), Some(2));
        assert!(!queue.can_go_next());
        assert_eq!(queue.advance_next(), None);
        assert_eq!(queue.current_index(), Some(2));

        assert_eq!(queue.step_prev(), Some(1));
        assert_eq!(queue.step_prev(), Some(0));
    }

    #[test]
    fn queue_navigation_repeat_all_and_one() {
        let mut queue = PlayQueue::with_tracks(sample_tracks(3));
        queue.set_repeat(RepeatMode::All);

        assert_eq!(queue.step_prev(), Some(2));
        assert_eq!(queue.advance_next(), Some(0));
        assert_eq!(queue.advance_next(), Some(1));
        assert_eq!(queue.advance_next(), Some(2));
        assert_eq!(queue.advance_next(), Some(0));

        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.advance_next(), Some(0));
        assert_eq!(queue.step_prev(), Some(0));
    }

    #[test]
    fn queue_shuffle_deterministic_traversal() {
        let mut queue = PlayQueue::with_tracks(sample_tracks(5));
        queue.set_current_index(2).unwrap();
        queue.set_shuffle_with_seed(true, 42);

        // Current track stays at position 0 of shuffle order.
        assert_eq!(queue.shuffle_order().first().copied(), Some(2));

        let mut visited = vec![queue.current_index().unwrap()];
        while let Some(idx) = queue.advance_next() {
            visited.push(idx);
        }
        assert_eq!(visited.len(), 5);
        let mut sorted = visited.clone();
        sorted.sort_unstable();
        assert_eq!(sorted, vec![0, 1, 2, 3, 4]);

        // Stepping back walks the shuffle order in reverse.
        let mut reversed = vec![queue.current_index().unwrap()];
        while let Some(idx) = queue.step_prev() {
            reversed.push(idx);
        }
        reversed.reverse();
        assert_eq!(reversed, visited);
    }

    #[test]
    fn engine_headless_playback_and_toggle() {
        let mut engine = AudioEngine::new_headless();
        assert!(engine.is_headless());
        assert_eq!(engine.state(), PlaybackState::Stopped);
        assert!(matches!(engine.play(), Err(AudioError::EmptyQueue)));

        engine.set_queue(PlayQueue::with_tracks(sample_tracks(2)));
        assert_eq!(engine.toggle().unwrap(), PlaybackState::Playing);
        assert_eq!(engine.toggle().unwrap(), PlaybackState::Paused);
        assert_eq!(engine.toggle().unwrap(), PlaybackState::Playing);

        let next_track = engine.next().unwrap();
        assert_eq!(next_track.as_ref().map(|t| t.id.as_str()), Some("trk-1"));
        assert_eq!(engine.next().unwrap(), None);
        assert_eq!(engine.state(), PlaybackState::Stopped);

        let prev_track = engine.prev().unwrap();
        assert_eq!(prev_track.as_ref().map(|t| t.id.as_str()), Some("trk-0"));
        assert_eq!(engine.state(), PlaybackState::Playing);
    }

    #[test]
    fn volume_clamping_bounds() {
        let mut engine = AudioEngine::new_headless();
        assert_eq!(engine.volume(), 1.0);

        assert_eq!(engine.set_volume(1.5), 1.0);
        assert_eq!(engine.volume(), 1.0);

        assert_eq!(engine.set_volume(-0.25), 0.0);
        assert_eq!(engine.volume(), 0.0);

        assert_eq!(engine.set_volume(f32::NAN), 0.0);
        assert_eq!(engine.volume(), 0.0);

        assert!((engine.set_volume(0.42) - 0.42).abs() < f32::EPSILON);
        assert!((engine.volume() - 0.42).abs() < f32::EPSILON);
    }

    #[test]
    fn seek_clamps_to_track_bounds() {
        let mut engine = AudioEngine::new_headless();
        assert!(matches!(engine.seek(10.0), Err(AudioError::EmptyQueue)));

        engine.set_queue(PlayQueue::with_tracks(sample_tracks(1)));
        engine.play().unwrap();

        assert_eq!(engine.seek(-5.0).unwrap(), 0);
        assert_eq!(engine.position_ms(), 0);

        assert_eq!(engine.seek(45.5).unwrap(), 45_500);
        assert_eq!(engine.position_ms(), 45_500);

        // Track duration is 180_000 ms (180s).
        assert_eq!(engine.seek(999.0).unwrap(), 180_000);
        assert_eq!(engine.position_ms(), 180_000);

        assert_eq!(engine.seek(f64::NAN).unwrap(), 0);
    }

    #[test]
    fn mpris_snapshot_and_command_sync() {
        let mut engine = AudioEngine::new_headless();
        engine.set_queue(PlayQueue::with_tracks(sample_tracks(2)));

        let snap = engine
            .apply_mpris_command(MprisCommand::Play)
            .expect("play command succeeds");
        assert_eq!(snap.playback_state, PlaybackState::Playing);
        assert_eq!(snap.playback_status, MprisPlaybackStatus::Playing);
        assert_eq!(snap.playback_status.as_str(), "Playing");
        assert_eq!(snap.loop_status, MprisLoopStatus::None);
        assert!(!snap.shuffle);
        assert!(snap.can_play);
        assert!(snap.can_pause);
        assert!(snap.can_go_next);
        assert!(!snap.can_go_previous);
        assert_eq!(
            snap.metadata.as_ref().map(|m| m.title.as_str()),
            Some("Track 0")
        );
        assert_eq!(
            snap.metadata.as_ref().map(|m| m.length_us),
            Some(180_000_000)
        );
        assert_eq!(snap.signal.state, PlaybackState::Playing);
        assert_eq!(snap.signal.track_id.as_deref(), Some("trk-0"));

        let snap = engine
            .apply_mpris_command(MprisCommand::SeekSecs { secs: 12.5 })
            .unwrap();
        assert_eq!(snap.position_us, 12_500_000);
        assert_eq!(snap.signal.position_ms, 12_500);

        let snap = engine
            .apply_mpris_command(MprisCommand::SetLoopStatus {
                loop_status: MprisLoopStatus::Playlist,
            })
            .unwrap();
        assert_eq!(snap.loop_status, MprisLoopStatus::Playlist);
        assert_eq!(engine.queue().repeat(), RepeatMode::All);

        let snap = engine
            .apply_mpris_command(MprisCommand::SetVolume { volume: 0.75 })
            .unwrap();
        assert!((snap.volume - 0.75).abs() < 1e-6);
    }
}
