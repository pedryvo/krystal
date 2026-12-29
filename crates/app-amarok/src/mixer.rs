//! PipeWire / WirePlumber audio mixer and 10-band graphic equalizer for `krystal`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use theme_engine::{
    RenderContext, RenderRect, ScaledMetrics, SemanticSurface, TextEngine, TextStyle, ThemeError,
    ThemeManifest, VectorThemeRenderer, WindowApp, WindowKeyEvent, WindowKeyState,
    WindowPointerButton, WindowPointerEvent, WindowPointerKind, draw_aero_double_rim,
    draw_aqua_pill, draw_plastik_bevel,
};
use tiny_skia::{
    Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};

/// Standard 10-band graphic equalizer center frequencies in Hz.
pub const EQ_BAND_FREQS: [u32; 10] = [31, 62, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];

/// Minimum EQ band gain in decibels.
pub const EQ_MIN_DB: f32 = -12.0;

/// Maximum EQ band gain in decibels.
pub const EQ_MAX_DB: f32 = 12.0;

/// Minimum device volume ratio (`0%`).
pub const VOLUME_MIN: f32 = 0.0;

/// Maximum device volume ratio (`150%` over-amplification).
pub const VOLUME_MAX: f32 = 1.5;

/// Audio device direction/role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioDeviceKind {
    OutputSink,
    InputSource,
}

/// PipeWire / WirePlumber audio endpoint (sink or source).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioDevice {
    pub id: u32,
    pub name: String,
    pub description: String,
    pub kind: AudioDeviceKind,
    pub volume: f32,
    pub muted: bool,
    pub is_default: bool,
}

/// Active per-application playback stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioStream {
    pub id: u32,
    pub app_name: String,
    pub media_name: String,
    pub volume: f32,
    pub muted: bool,
    pub sink_id: Option<u32>,
}

/// Abstract audio mixer backend (PipeWire/WirePlumber in production, mock in tests).
pub trait AudioControlBackend {
    fn list_sinks(&self) -> Result<Vec<AudioDevice>>;
    fn list_sources(&self) -> Result<Vec<AudioDevice>>;
    fn set_default_sink(&mut self, id: u32) -> Result<()>;
    fn set_default_source(&mut self, id: u32) -> Result<()>;
    fn set_volume(&mut self, id: u32, volume: f32) -> Result<()>;
    fn set_mute(&mut self, id: u32, muted: bool) -> Result<()>;
    fn list_streams(&self) -> Result<Vec<AudioStream>>;
}

/// Production PipeWire / WirePlumber backend using `wpctl`, `pw-dump`, and `pactl`.
#[derive(Debug, Default, Clone)]
pub struct PipeWireBackend;

impl PipeWireBackend {
    pub fn new() -> Self {
        Self
    }

    fn run_cmd(program: &str, args: &[&str]) -> Result<String> {
        let output = Command::new(program)
            .args(args)
            .output()
            .with_context(|| format!("failed to execute {program}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            anyhow::bail!("{program} {:?} failed: {}", args, stderr.trim());
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn default_node_id(target: &str) -> Option<u32> {
        let out = Self::run_cmd("wpctl", &["inspect", target]).ok()?;
        let first_line = out.lines().next()?;
        let after_id = first_line.strip_prefix("id ")?;
        let id_str = after_id.split(',').next()?.trim();
        id_str.parse::<u32>().ok()
    }

    fn query_wpctl_volume(id: u32) -> (f32, bool) {
        let id_str = id.to_string();
        if let Ok(out) = Self::run_cmd("wpctl", &["get-volume", &id_str]) {
            return parse_wpctl_volume(&out).unwrap_or((1.0, false));
        }
        (1.0, false)
    }
}

impl AudioControlBackend for PipeWireBackend {
    fn list_sinks(&self) -> Result<Vec<AudioDevice>> {
        let default_id = Self::default_node_id("@DEFAULT_AUDIO_SINK@");
        if let Ok(dump) = Self::run_cmd("pw-dump", &[]) {
            let mut devices =
                parse_pw_dump_devices(&dump, AudioDeviceKind::OutputSink, default_id)?;
            for dev in &mut devices {
                let (vol, muted) = Self::query_wpctl_volume(dev.id);
                dev.volume = vol;
                dev.muted = muted;
            }
            return Ok(devices);
        }
        let status = Self::run_cmd("wpctl", &["status"])?;
        Ok(parse_wpctl_status_devices(
            &status,
            AudioDeviceKind::OutputSink,
        ))
    }

    fn list_sources(&self) -> Result<Vec<AudioDevice>> {
        let default_id = Self::default_node_id("@DEFAULT_AUDIO_SOURCE@");
        if let Ok(dump) = Self::run_cmd("pw-dump", &[]) {
            let mut devices =
                parse_pw_dump_devices(&dump, AudioDeviceKind::InputSource, default_id)?;
            for dev in &mut devices {
                let (vol, muted) = Self::query_wpctl_volume(dev.id);
                dev.volume = vol;
                dev.muted = muted;
            }
            return Ok(devices);
        }
        let status = Self::run_cmd("wpctl", &["status"])?;
        Ok(parse_wpctl_status_devices(
            &status,
            AudioDeviceKind::InputSource,
        ))
    }

    fn set_default_sink(&mut self, id: u32) -> Result<()> {
        let id_str = id.to_string();
        Self::run_cmd("wpctl", &["set-default", &id_str])?;
        Ok(())
    }

    fn set_default_source(&mut self, id: u32) -> Result<()> {
        let id_str = id.to_string();
        Self::run_cmd("wpctl", &["set-default", &id_str])?;
        Ok(())
    }

    fn set_volume(&mut self, id: u32, volume: f32) -> Result<()> {
        let clamped = clamp_volume(volume);
        let id_str = id.to_string();
        let vol_str = format!("{clamped:.2}");
        Self::run_cmd("wpctl", &["set-volume", &id_str, &vol_str])?;
        Ok(())
    }

    fn set_mute(&mut self, id: u32, muted: bool) -> Result<()> {
        let id_str = id.to_string();
        let flag = if muted { "1" } else { "0" };
        Self::run_cmd("wpctl", &["set-mute", &id_str, flag])?;
        Ok(())
    }

    fn list_streams(&self) -> Result<Vec<AudioStream>> {
        if let Ok(dump) = Self::run_cmd("pw-dump", &[]) {
            return parse_pw_dump_streams(&dump);
        }
        if let Ok(pactl_out) = Self::run_cmd("pactl", &["list", "sink-inputs"]) {
            return Ok(parse_pactl_sink_inputs(&pactl_out));
        }
        Ok(Vec::new())
    }
}

/// Clamps volume into `0.0..=1.5`.
pub fn clamp_volume(volume: f32) -> f32 {
    if !volume.is_finite() {
        return 1.0;
    }
    volume.clamp(VOLUME_MIN, VOLUME_MAX)
}

/// Parses `wpctl get-volume <target>` output such as `"Volume: 0.72"` or `"Volume: 0.45 [MUTED]"`.
pub fn parse_wpctl_volume(output: &str) -> Option<(f32, bool)> {
    let line = output.lines().find(|l| l.contains("Volume:"))?;
    let muted = line.contains("[MUTED]");
    let after = line.split("Volume:").nth(1)?.trim();
    let num_token = after.split_whitespace().next()?;
    let vol = num_token.parse::<f32>().ok()?;
    Some((clamp_volume(vol), muted))
}

/// Parses `pw-dump` JSON array into [`AudioDevice`] entries for `kind`.
pub fn parse_pw_dump_devices(
    json_str: &str,
    kind: AudioDeviceKind,
    default_id: Option<u32>,
) -> Result<Vec<AudioDevice>> {
    let nodes: Vec<serde_json::Value> =
        serde_json::from_str(json_str).context("failed to parse pw-dump JSON")?;
    let target_class = match kind {
        AudioDeviceKind::OutputSink => "Audio/Sink",
        AudioDeviceKind::InputSource => "Audio/Source",
    };

    let mut devices = Vec::new();
    for node in nodes {
        if node.get("type").and_then(|v| v.as_str()) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(id) = node.get("id").and_then(|v| v.as_u64()).map(|v| v as u32) else {
            continue;
        };
        let props = node.pointer("/info/props").and_then(|v| v.as_object());
        let Some(props) = props else {
            continue;
        };
        let media_class = props
            .get("media.class")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if media_class != target_class {
            continue;
        }

        let name = props
            .get("node.name")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let description = props
            .get("node.description")
            .or_else(|| props.get("node.nick"))
            .and_then(|v| v.as_str())
            .unwrap_or(&name)
            .to_string();

        devices.push(AudioDevice {
            id,
            name,
            description,
            kind,
            volume: 1.0,
            muted: false,
            is_default: default_id == Some(id),
        });
    }

    Ok(devices)
}

/// Parses `pw-dump` JSON array into active [`AudioStream`] playback entries.
pub fn parse_pw_dump_streams(json_str: &str) -> Result<Vec<AudioStream>> {
    let nodes: Vec<serde_json::Value> =
        serde_json::from_str(json_str).context("failed to parse pw-dump JSON for streams")?;
    let mut streams = Vec::new();
    for node in nodes {
        if node.get("type").and_then(|v| v.as_str()) != Some("PipeWire:Interface:Node") {
            continue;
        }
        let Some(id) = node.get("id").and_then(|v| v.as_u64()).map(|v| v as u32) else {
            continue;
        };
        let Some(props) = node.pointer("/info/props").and_then(|v| v.as_object()) else {
            continue;
        };
        let media_class = props
            .get("media.class")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if media_class != "Stream/Output/Audio" {
            continue;
        }

        let app_name = props
            .get("application.name")
            .or_else(|| props.get("node.name"))
            .and_then(|v| v.as_str())
            .unwrap_or("Audio Stream")
            .to_string();
        let media_name = props
            .get("media.name")
            .and_then(|v| v.as_str())
            .unwrap_or("Playback")
            .to_string();

        streams.push(AudioStream {
            id,
            app_name,
            media_name,
            volume: 1.0,
            muted: false,
            sink_id: None,
        });
    }
    Ok(streams)
}

fn parse_wpctl_status_devices(status: &str, kind: AudioDeviceKind) -> Vec<AudioDevice> {
    let target_header = match kind {
        AudioDeviceKind::OutputSink => "Sinks:",
        AudioDeviceKind::InputSource => "Sources:",
    };
    let mut in_audio = false;
    let mut in_section = false;
    let mut devices = Vec::new();

    for line in status.lines() {
        let trimmed = line.trim();
        if trimmed == "Audio" {
            in_audio = true;
            continue;
        }
        if in_audio && (trimmed == "Video" || trimmed == "Settings") {
            break;
        }
        if !in_audio {
            continue;
        }
        if trimmed.ends_with(target_header) {
            in_section = true;
            continue;
        }
        if in_section {
            if trimmed.is_empty()
                || trimmed.ends_with("Sinks:")
                || trimmed.ends_with("Sources:")
                || trimmed.ends_with("Streams:")
                || trimmed.ends_with("Filters:")
                || trimmed.ends_with("Devices:")
            {
                if trimmed == "│" || trimmed.is_empty() {
                    in_section = false;
                    continue;
                }
                if !trimmed.ends_with(target_header) {
                    in_section = false;
                    continue;
                }
            }
            let cleaned = trimmed.trim_start_matches(['│', '├', '└', '─', ' ']);
            let is_default = cleaned.starts_with('*');
            let body = cleaned.trim_start_matches('*').trim();
            if let Some((id_part, rest)) = body.split_once('.')
                && let Ok(id) = id_part.trim().parse::<u32>()
            {
                let desc = rest
                    .split("[vol:")
                    .next()
                    .unwrap_or(rest)
                    .trim()
                    .to_string();
                let (vol, muted) = if let Some(vol_part) = rest.split("[vol:").nth(1) {
                    let muted = vol_part.contains("MUTED");
                    let num = vol_part
                        .split(|c: char| !c.is_ascii_digit() && c != '.')
                        .next()
                        .and_then(|s| s.parse::<f32>().ok())
                        .unwrap_or(1.0);
                    (clamp_volume(num), muted)
                } else {
                    (1.0, false)
                };
                devices.push(AudioDevice {
                    id,
                    name: format!("node-{id}"),
                    description: desc,
                    kind,
                    volume: vol,
                    muted,
                    is_default,
                });
            }
        }
    }
    devices
}

fn parse_pactl_sink_inputs(output: &str) -> Vec<AudioStream> {
    let mut streams = Vec::new();
    let mut current_id: Option<u32> = None;
    let mut app_name = String::new();
    let mut media_name = String::new();
    let mut muted = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Sink Input #") {
            if let Some(id) = current_id.take() {
                streams.push(AudioStream {
                    id,
                    app_name: if app_name.is_empty() {
                        format!("Stream #{id}")
                    } else {
                        std::mem::take(&mut app_name)
                    },
                    media_name: if media_name.is_empty() {
                        "Playback".to_string()
                    } else {
                        std::mem::take(&mut media_name)
                    },
                    volume: 1.0,
                    muted,
                    sink_id: None,
                });
            }
            current_id = rest.trim().parse::<u32>().ok();
            muted = false;
            app_name.clear();
            media_name.clear();
        } else if let Some(val) = trimmed.strip_prefix("Mute:") {
            muted = val.trim().eq_ignore_ascii_case("yes");
        } else if let Some(val) = trimmed.strip_prefix("application.name = ") {
            app_name = val.trim().trim_matches('"').to_string();
        } else if let Some(val) = trimmed.strip_prefix("media.name = ") {
            media_name = val.trim().trim_matches('"').to_string();
        }
    }

    if let Some(id) = current_id {
        streams.push(AudioStream {
            id,
            app_name: if app_name.is_empty() {
                format!("Stream #{id}")
            } else {
                app_name
            },
            media_name: if media_name.is_empty() {
                "Playback".to_string()
            } else {
                media_name
            },
            volume: 1.0,
            muted,
            sink_id: None,
        });
    }

    streams
}

/// Deterministic in-memory [`AudioControlBackend`] for unit tests and `--mock` mode.
#[derive(Debug, Clone)]
pub struct MockAudioBackend {
    sinks: Vec<AudioDevice>,
    sources: Vec<AudioDevice>,
    streams: Vec<AudioStream>,
}

impl Default for MockAudioBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MockAudioBackend {
    pub fn new() -> Self {
        Self {
            sinks: vec![
                AudioDevice {
                    id: 42,
                    name: "alsa_output.pci-0000_00_1f.3.analog-stereo".to_string(),
                    description: "Built-in Audio Analog Stereo".to_string(),
                    kind: AudioDeviceKind::OutputSink,
                    volume: 0.78,
                    muted: false,
                    is_default: true,
                },
                AudioDevice {
                    id: 43,
                    name: "alsa_output.usb-Headphones.analog-stereo".to_string(),
                    description: "USB Studio Headphones".to_string(),
                    kind: AudioDeviceKind::OutputSink,
                    volume: 0.65,
                    muted: false,
                    is_default: false,
                },
                AudioDevice {
                    id: 44,
                    name: "alsa_output.pci-0000_01_00.1.hdmi-stereo".to_string(),
                    description: "HDMI / DisplayPort Audio".to_string(),
                    kind: AudioDeviceKind::OutputSink,
                    volume: 0.50,
                    muted: true,
                    is_default: false,
                },
            ],
            sources: vec![
                AudioDevice {
                    id: 52,
                    name: "alsa_input.pci-0000_00_1f.3.analog-stereo".to_string(),
                    description: "Built-in Microphone".to_string(),
                    kind: AudioDeviceKind::InputSource,
                    volume: 0.85,
                    muted: false,
                    is_default: true,
                },
                AudioDevice {
                    id: 53,
                    name: "alsa_input.usb-Condenser.mono-fallback".to_string(),
                    description: "USB Condenser Microphone".to_string(),
                    kind: AudioDeviceKind::InputSource,
                    volume: 0.90,
                    muted: false,
                    is_default: false,
                },
            ],
            streams: vec![
                AudioStream {
                    id: 101,
                    app_name: "Amarok".to_string(),
                    media_name: "FLAC Playback".to_string(),
                    volume: 0.92,
                    muted: false,
                    sink_id: Some(42),
                },
                AudioStream {
                    id: 102,
                    app_name: "Firefox".to_string(),
                    media_name: "WebAudio".to_string(),
                    volume: 0.70,
                    muted: false,
                    sink_id: Some(42),
                },
            ],
        }
    }
}

impl AudioControlBackend for MockAudioBackend {
    fn list_sinks(&self) -> Result<Vec<AudioDevice>> {
        Ok(self.sinks.clone())
    }

    fn list_sources(&self) -> Result<Vec<AudioDevice>> {
        Ok(self.sources.clone())
    }

    fn set_default_sink(&mut self, id: u32) -> Result<()> {
        if !self.sinks.iter().any(|d| d.id == id) {
            anyhow::bail!("unknown sink id {id}");
        }
        for d in &mut self.sinks {
            d.is_default = d.id == id;
        }
        Ok(())
    }

    fn set_default_source(&mut self, id: u32) -> Result<()> {
        if !self.sources.iter().any(|d| d.id == id) {
            anyhow::bail!("unknown source id {id}");
        }
        for d in &mut self.sources {
            d.is_default = d.id == id;
        }
        Ok(())
    }

    fn set_volume(&mut self, id: u32, volume: f32) -> Result<()> {
        let clamped = clamp_volume(volume);
        if let Some(dev) = self.sinks.iter_mut().find(|d| d.id == id) {
            dev.volume = clamped;
            return Ok(());
        }
        if let Some(dev) = self.sources.iter_mut().find(|d| d.id == id) {
            dev.volume = clamped;
            return Ok(());
        }
        if let Some(stream) = self.streams.iter_mut().find(|s| s.id == id) {
            stream.volume = clamped;
            return Ok(());
        }
        anyhow::bail!("unknown audio node id {id}")
    }

    fn set_mute(&mut self, id: u32, muted: bool) -> Result<()> {
        if let Some(dev) = self.sinks.iter_mut().find(|d| d.id == id) {
            dev.muted = muted;
            return Ok(());
        }
        if let Some(dev) = self.sources.iter_mut().find(|d| d.id == id) {
            dev.muted = muted;
            return Ok(());
        }
        if let Some(stream) = self.streams.iter_mut().find(|s| s.id == id) {
            stream.muted = muted;
            return Ok(());
        }
        anyhow::bail!("unknown audio node id {id}")
    }

    fn list_streams(&self) -> Result<Vec<AudioStream>> {
        Ok(self.streams.clone())
    }
}

/// Built-in 10-band graphic equalizer presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqPreset {
    Flat,
    Rock,
    Jazz,
    Electronic,
    Vocal,
    BassBoost,
    Classical,
}

impl EqPreset {
    pub const ALL: [EqPreset; 7] = [
        Self::Flat,
        Self::Rock,
        Self::Jazz,
        Self::Electronic,
        Self::Vocal,
        Self::BassBoost,
        Self::Classical,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Rock => "Rock",
            Self::Jazz => "Jazz",
            Self::Electronic => "Electronic",
            Self::Vocal => "Vocal",
            Self::BassBoost => "BassBoost",
            Self::Classical => "Classical",
        }
    }

    pub fn bands_db(self) -> [f32; 10] {
        match self {
            Self::Flat => [0.0; 10],
            Self::Rock => [4.5, 3.5, 2.0, -1.0, -1.5, 0.5, 2.5, 4.0, 5.0, 5.0],
            Self::Jazz => [3.0, 2.0, 1.0, 2.0, -1.5, -1.5, 0.0, 1.5, 2.5, 3.0],
            Self::Electronic => [5.0, 4.0, 1.5, 0.0, -2.0, 1.0, 2.0, 4.0, 5.0, 5.5],
            Self::Vocal => [-2.0, -1.5, 0.0, 2.5, 4.5, 4.5, 3.0, 1.0, -0.5, -1.5],
            Self::BassBoost => [7.5, 6.5, 4.5, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0],
            Self::Classical => [3.5, 2.5, 1.5, 0.0, -0.5, -0.5, 0.0, 2.0, 3.5, 4.0],
        }
    }

    pub fn preamp_db(self) -> f32 {
        match self {
            Self::Flat => 0.0,
            Self::Rock => -2.0,
            Self::Jazz => -1.0,
            Self::Electronic => -2.5,
            Self::Vocal => -1.5,
            Self::BassBoost => -3.0,
            Self::Classical => -1.0,
        }
    }
}

/// 10-band graphic equalizer state (`-12.0..=+12.0 dB` per band + preamp + bypass).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqualizerState {
    pub bands_db: [f32; 10],
    pub preamp_db: f32,
    pub enabled: bool,
    pub preset: Option<EqPreset>,
}

impl Default for EqualizerState {
    fn default() -> Self {
        Self::new()
    }
}

impl EqualizerState {
    pub fn new() -> Self {
        Self::from_preset(EqPreset::Flat)
    }

    pub fn from_preset(preset: EqPreset) -> Self {
        Self {
            bands_db: preset.bands_db(),
            preamp_db: preset.preamp_db(),
            enabled: true,
            preset: Some(preset),
        }
    }

    pub fn apply_preset(&mut self, preset: EqPreset) {
        self.bands_db = preset.bands_db();
        self.preamp_db = preset.preamp_db();
        self.preset = Some(preset);
    }

    pub fn set_band_db(&mut self, index: usize, db: f32) {
        if index < self.bands_db.len() {
            self.bands_db[index] = clamp_eq_db(db);
            self.preset = None;
        }
    }

    pub fn set_preamp_db(&mut self, db: f32) {
        self.preamp_db = clamp_eq_db(db);
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn reset(&mut self) {
        self.apply_preset(EqPreset::Flat);
        self.enabled = true;
    }
}

/// Clamps an EQ gain in decibels into `-12.0..=+12.0`.
pub fn clamp_eq_db(db: f32) -> f32 {
    if !db.is_finite() {
        return 0.0;
    }
    db.clamp(EQ_MIN_DB, EQ_MAX_DB)
}

/// Formats an EQ frequency in Hz (`31Hz`..`16kHz`).
pub fn format_eq_freq(freq_hz: u32) -> String {
    if freq_hz >= 1000 {
        format!("{}kHz", freq_hz / 1000)
    } else {
        format!("{freq_hz}Hz")
    }
}

/// Returns the default user PipeWire drop-in path `~/.config/pipewire/pipewire.conf.d/99-krystal-eq.conf`.
pub fn default_pipewire_eq_conf_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    home.join(".config")
        .join("pipewire")
        .join("pipewire.conf.d")
        .join("99-krystal-eq.conf")
}

/// Generates a PipeWire `libpipewire-module-filter-chain` 10-band EQ configuration.
///
/// Band 0 (`31 Hz`) uses `bq_lowshelf`, bands 1..=8 (`62 Hz..8 kHz`) use `bq_peaking`,
/// and band 9 (`16 kHz`) uses `bq_highshelf`.
pub fn generate_pipewire_eq_config(state: &EqualizerState) -> String {
    let mut out = String::new();
    out.push_str("# Generated by krystal-audio (app-amarok)\n");
    out.push_str("context.modules = [\n");
    out.push_str("  { name = libpipewire-module-filter-chain\n");
    out.push_str("    args = {\n");
    out.push_str("      node.description = \"KDE 3.5 10-Band Equalizer Sink\"\n");
    out.push_str("      media.name       = \"KDE 3.5 10-Band Equalizer\"\n");
    out.push_str("      filter.graph = {\n");
    out.push_str("        nodes = [\n");

    let preamp = if state.enabled {
        clamp_eq_db(state.preamp_db)
    } else {
        0.0
    };

    for (idx, &freq) in EQ_BAND_FREQS.iter().enumerate() {
        let label = match idx {
            0 => "bq_lowshelf",
            9 => "bq_highshelf",
            _ => "bq_peaking",
        };
        let raw_gain = if state.enabled {
            clamp_eq_db(state.bands_db[idx])
        } else {
            0.0
        };
        // Fold preamp into the first band's gain when enabled so total headroom is preserved.
        let effective_gain = if idx == 0 && state.enabled {
            clamp_eq_db(raw_gain + preamp)
        } else {
            raw_gain
        };
        let q = if idx == 0 || idx == 9 { 0.707 } else { 1.41 };
        out.push_str(&format!(
            "          {{\n            type = builtin\n            name = eq_band_{idx}\n            label = {label}\n            control = {{ \"Freq\" = {freq}.0 \"Q\" = {q:.3} \"Gain\" = {effective_gain:.2} }}\n          }}\n"
        ));
    }

    out.push_str("        ]\n");
    out.push_str("        links = [\n");
    for idx in 0..(EQ_BAND_FREQS.len() - 1) {
        let next = idx + 1;
        out.push_str(&format!(
            "          {{ output = \"eq_band_{idx}:Out\" input = \"eq_band_{next}:In\" }}\n"
        ));
    }
    out.push_str("        ]\n");
    out.push_str("      }\n");
    out.push_str("      audio.channels = 2\n");
    out.push_str("      audio.position = [ FL FR ]\n");
    out.push_str("      capture.props = {\n");
    out.push_str("        node.name   = \"krystal_eq_input\"\n");
    out.push_str("        media.class = Audio/Sink\n");
    out.push_str("      }\n");
    out.push_str("      playback.props = {\n");
    out.push_str("        node.name    = \"krystal_eq_output\"\n");
    out.push_str("        node.passive = true\n");
    out.push_str("      }\n");
    out.push_str("    }\n");
    out.push_str("  }\n");
    out.push_str("]\n");
    out
}

/// Writes the PipeWire 10-band EQ `filter-chain` config to `path` (or `~/.config/pipewire/pipewire.conf.d/99-krystal-eq.conf`).
pub fn write_pipewire_eq_config(state: &EqualizerState, path: Option<&Path>) -> Result<PathBuf> {
    let target = path
        .map(Path::to_path_buf)
        .unwrap_or_else(default_pipewire_eq_conf_path);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!("failed to create PipeWire config dir {}", parent.display())
        })?;
    }
    let content = generate_pipewire_eq_config(state);
    std::fs::write(&target, content)
        .with_context(|| format!("failed to write PipeWire EQ config {}", target.display()))?;
    Ok(target)
}

/// Active device/stream list tab in [`AudioMixerWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerTab {
    Output,
    Input,
    Streams,
}

#[derive(Debug, Clone, Copy)]
struct LogicalRect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl LogicalRect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn to_physical(self, ctx: &RenderContext) -> RenderRect {
        RenderRect {
            x: ctx.scale_px(self.x).round() as i32,
            y: ctx.scale_px(self.y).round() as i32,
            width: ctx.scale_px_rounded(self.w).max(1),
            height: ctx.scale_px_rounded(self.h).max(1),
        }
    }
}

#[derive(Debug, Clone)]
struct HitLayout {
    tabs: [(MixerTab, LogicalRect); 3],
    device_default_btns: Vec<(u32, AudioDeviceKind, LogicalRect)>,
    device_sliders: Vec<(u32, LogicalRect)>,
    device_mute_btns: Vec<(u32, bool, LogicalRect)>,
    eq_bypass_btn: LogicalRect,
    eq_preset_btns: Vec<(EqPreset, LogicalRect)>,
    eq_faders: [LogicalRect; 10],
}

/// Interactive PipeWire Audio Mixer & 10-Band Graphic Equalizer window implementing [`WindowApp`].
pub struct AudioMixerWindow {
    manifest: ThemeManifest,
    renderer: VectorThemeRenderer,
    text_engine: TextEngine,
    backend: Box<dyn AudioControlBackend>,
    pub eq: EqualizerState,
    pub active_tab: MixerTab,
    sinks: Vec<AudioDevice>,
    sources: Vec<AudioDevice>,
    streams: Vec<AudioStream>,
    selected_band: usize,
    logical_width: u32,
    logical_height: u32,
    scale_factor: f32,
    dragging_eq_band: Option<usize>,
    dragging_device_id: Option<u32>,
    status_message: String,
    last_layout: Option<HitLayout>,
}

impl AudioMixerWindow {
    /// Creates a new [`AudioMixerWindow`] with the given [`ThemeManifest`] and backend.
    pub fn new(manifest: ThemeManifest, backend: Box<dyn AudioControlBackend>) -> Self {
        let renderer = VectorThemeRenderer::new(manifest.clone());
        let text_engine = TextEngine::from_manifest(&manifest);
        let mut window = Self {
            manifest,
            renderer,
            text_engine,
            backend,
            eq: EqualizerState::new(),
            active_tab: MixerTab::Output,
            sinks: Vec::new(),
            sources: Vec::new(),
            streams: Vec::new(),
            selected_band: 0,
            logical_width: 860,
            logical_height: 540,
            scale_factor: 1.0,
            dragging_eq_band: None,
            dragging_device_id: None,
            status_message: "PipeWire Mixer & 10-Band EQ Ready".to_string(),
            last_layout: None,
        };
        window.refresh_devices();
        window
    }

    /// Refreshes output sinks, input sources, and active streams from the backend.
    pub fn refresh_devices(&mut self) {
        if let Ok(sinks) = self.backend.list_sinks() {
            self.sinks = sinks;
        }
        if let Ok(sources) = self.backend.list_sources() {
            self.sources = sources;
        }
        if let Ok(streams) = self.backend.list_streams() {
            self.streams = streams;
        }
    }

    pub fn sinks(&self) -> &[AudioDevice] {
        &self.sinks
    }

    pub fn sources(&self) -> &[AudioDevice] {
        &self.sources
    }

    pub fn streams(&self) -> &[AudioStream] {
        &self.streams
    }

    pub fn manifest(&self) -> &ThemeManifest {
        &self.manifest
    }

    fn compute_layout(&self, w: f32, h: f32) -> HitLayout {
        let pad = self.manifest.metrics.padding.max(8.0);
        let title_h = self.manifest.metrics.titlebar_height.max(28.0);
        let content_top = title_h + pad;
        let content_h = (h - content_top - pad * 2.0 - 20.0).max(200.0);

        let left_w = ((w - pad * 3.0) * 0.44).max(260.0);
        let right_x = pad * 2.0 + left_w;
        let right_w = (w - right_x - pad).max(320.0);

        // Tabs at top of left panel
        let tab_y = content_top + pad;
        let tab_h = 26.0;
        let tab_gap = 6.0;
        let tab_w = ((left_w - pad * 2.0 - tab_gap * 2.0) / 3.0).max(60.0);
        let tabs = [
            (
                MixerTab::Output,
                LogicalRect {
                    x: pad + pad,
                    y: tab_y,
                    w: tab_w,
                    h: tab_h,
                },
            ),
            (
                MixerTab::Input,
                LogicalRect {
                    x: pad + pad + tab_w + tab_gap,
                    y: tab_y,
                    w: tab_w,
                    h: tab_h,
                },
            ),
            (
                MixerTab::Streams,
                LogicalRect {
                    x: pad + pad + (tab_w + tab_gap) * 2.0,
                    y: tab_y,
                    w: tab_w,
                    h: tab_h,
                },
            ),
        ];

        let mut device_default_btns = Vec::new();
        let mut device_sliders = Vec::new();
        let mut device_mute_btns = Vec::new();

        let list_top = tab_y + tab_h + pad;
        let row_h = 62.0;
        let row_gap = 8.0;
        let row_x = pad * 2.0;
        let row_w = (left_w - pad * 2.0).max(200.0);

        match self.active_tab {
            MixerTab::Output => {
                for (i, dev) in self.sinks.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    device_default_btns.push((
                        dev.id,
                        AudioDeviceKind::OutputSink,
                        LogicalRect {
                            x: row_x + 8.0,
                            y: y + 8.0,
                            w: 22.0,
                            h: 22.0,
                        },
                    ));
                    device_mute_btns.push((
                        dev.id,
                        dev.muted,
                        LogicalRect {
                            x: row_x + row_w - 64.0,
                            y: y + 32.0,
                            w: 56.0,
                            h: 22.0,
                        },
                    ));
                    device_sliders.push((
                        dev.id,
                        LogicalRect {
                            x: row_x + 10.0,
                            y: y + 36.0,
                            w: (row_w - 84.0).max(80.0),
                            h: 14.0,
                        },
                    ));
                }
            }
            MixerTab::Input => {
                for (i, dev) in self.sources.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    device_default_btns.push((
                        dev.id,
                        AudioDeviceKind::InputSource,
                        LogicalRect {
                            x: row_x + 8.0,
                            y: y + 8.0,
                            w: 22.0,
                            h: 22.0,
                        },
                    ));
                    device_mute_btns.push((
                        dev.id,
                        dev.muted,
                        LogicalRect {
                            x: row_x + row_w - 64.0,
                            y: y + 32.0,
                            w: 56.0,
                            h: 22.0,
                        },
                    ));
                    device_sliders.push((
                        dev.id,
                        LogicalRect {
                            x: row_x + 10.0,
                            y: y + 36.0,
                            w: (row_w - 84.0).max(80.0),
                            h: 14.0,
                        },
                    ));
                }
            }
            MixerTab::Streams => {
                for (i, st) in self.streams.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    device_mute_btns.push((
                        st.id,
                        st.muted,
                        LogicalRect {
                            x: row_x + row_w - 64.0,
                            y: y + 32.0,
                            w: 56.0,
                            h: 22.0,
                        },
                    ));
                    device_sliders.push((
                        st.id,
                        LogicalRect {
                            x: row_x + 10.0,
                            y: y + 36.0,
                            w: (row_w - 84.0).max(80.0),
                            h: 14.0,
                        },
                    ));
                }
            }
        }

        // Right panel: EQ header, bypass, presets, 10 vertical faders
        let eq_bypass_btn = LogicalRect {
            x: right_x + right_w - pad - 92.0,
            y: content_top + pad,
            w: 92.0,
            h: 24.0,
        };

        let preset_y = content_top + pad + 32.0;
        let preset_gap = 5.0;
        let preset_w = ((right_w - pad * 2.0 - preset_gap * 6.0) / 7.0).max(36.0);
        let mut eq_preset_btns = Vec::with_capacity(EqPreset::ALL.len());
        for (i, &preset) in EqPreset::ALL.iter().enumerate() {
            eq_preset_btns.push((
                preset,
                LogicalRect {
                    x: right_x + pad + (i as f32) * (preset_w + preset_gap),
                    y: preset_y,
                    w: preset_w,
                    h: 22.0,
                },
            ));
        }

        let fader_top = preset_y + 48.0;
        let fader_h = (content_top + content_h - fader_top - 36.0).max(120.0);
        let fader_area_w = (right_w - pad * 2.0).max(240.0);
        let col_w = fader_area_w / 10.0;
        let mut eq_faders = [LogicalRect {
            x: 0.0,
            y: 0.0,
            w: 20.0,
            h: fader_h,
        }; 10];
        for (i, slot) in eq_faders.iter_mut().enumerate() {
            *slot = LogicalRect {
                x: right_x + pad + (i as f32) * col_w + (col_w - 24.0).max(0.0) * 0.5,
                y: fader_top,
                w: 24.0_f32.min(col_w - 2.0).max(12.0),
                h: fader_h,
            };
        }

        HitLayout {
            tabs,
            device_default_btns,
            device_sliders,
            device_mute_btns,
            eq_bypass_btn,
            eq_preset_btns,
            eq_faders,
        }
    }

    fn apply_slider_x(&mut self, id: u32, rect: LogicalRect, x: f32) {
        let ratio = ((x - rect.x) / rect.w.max(1.0)).clamp(0.0, 1.0);
        let vol = clamp_volume(ratio * VOLUME_MAX);
        if self.backend.set_volume(id, vol).is_ok() {
            self.refresh_devices();
            self.status_message = format!("Node #{id} volume -> {}%", (vol * 100.0).round() as u32);
        }
    }

    fn apply_fader_y(&mut self, band_idx: usize, rect: LogicalRect, y: f32) {
        let norm = 1.0 - ((y - rect.y) / rect.h.max(1.0)).clamp(0.0, 1.0);
        let db = EQ_MIN_DB + norm * (EQ_MAX_DB - EQ_MIN_DB);
        self.eq.set_band_db(band_idx, (db * 2.0).round() / 2.0);
        self.selected_band = band_idx;
        let freq = format_eq_freq(EQ_BAND_FREQS[band_idx]);
        self.status_message = format!("{freq}: {:+.1} dB", self.eq.bands_db[band_idx]);
        self.persist_eq_config();
    }

    fn persist_eq_config(&self) {
        if let Err(err) = write_pipewire_eq_config(&self.eq, None) {
            tracing::debug!(error = %err, "failed to persist PipeWire EQ config");
        }
    }
}

impl WindowApp for AudioMixerWindow {
    fn title(&self) -> &str {
        "Krystal Audio Mixer & 10-Band EQ"
    }

    fn initial_size(&self) -> (u32, u32) {
        (self.logical_width, self.logical_height)
    }

    fn render(&mut self, ctx: &RenderContext) -> std::result::Result<Pixmap, ThemeError> {
        let scale = if ctx.scale_factor.is_finite() && ctx.scale_factor > 0.0 {
            ctx.scale_factor
        } else {
            1.0
        };
        self.scale_factor = scale;
        let logical_w = ((ctx.physical_width as f32) / scale).round().max(1.0) as u32;
        let logical_h = ((ctx.physical_height as f32) / scale).round().max(1.0) as u32;
        self.logical_width = logical_w;
        self.logical_height = logical_h;

        let mut pixmap = Pixmap::new(ctx.physical_width.max(1), ctx.physical_height.max(1))
            .ok_or_else(|| ThemeError::Render("failed to allocate mixer pixmap".to_string()))?;

        let metrics = ScaledMetrics::from_manifest(&self.manifest, ctx);
        let colors = parse_theme_colors(&self.manifest)?;

        // Window background fill from ThemeManifest
        pixmap.fill(colors.window_bg);

        // Titlebar surface
        let title_h = self.manifest.metrics.titlebar_height.max(28.0);
        let title_rect = LogicalRect {
            x: 0.0,
            y: 0.0,
            w: logical_w as f32,
            h: title_h,
        }
        .to_physical(ctx);
        let title_pix = self.renderer.render_surface_to_pixmap(
            ctx,
            SemanticSurface::Titlebar { active: true },
            title_rect,
        )?;
        pixmap.draw_pixmap(
            title_rect.x,
            title_rect.y,
            title_pix.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );

        let title_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(1.05);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            "KDE 3.5 Audio Mixer & 10-Band Equalizer",
            &title_style,
            ctx.scale_factor,
            colors.text_rgba,
            ctx.scale_px(12.0).round() as i32,
            ctx.scale_px(6.0).round() as i32,
        );

        let layout = self.compute_layout(logical_w as f32, logical_h as f32);
        let pad = self.manifest.metrics.padding.max(8.0);
        let content_top = title_h + pad;
        let content_h = (logical_h as f32 - content_top - pad * 2.0 - 20.0).max(200.0);
        let left_w = ((logical_w as f32 - pad * 3.0) * 0.44).max(260.0);
        let right_x = pad * 2.0 + left_w;
        let right_w = (logical_w as f32 - right_x - pad).max(320.0);

        // Left Card (Devices / Streams)
        let left_card = LogicalRect {
            x: pad,
            y: content_top,
            w: left_w,
            h: content_h,
        }
        .to_physical(ctx);
        draw_plastik_bevel(&mut pixmap, left_card, &self.manifest, ctx, false)?;
        draw_aero_double_rim(&mut pixmap, left_card, &self.manifest, ctx)?;

        // Right Card (10-Band EQ)
        let right_card = LogicalRect {
            x: right_x,
            y: content_top,
            w: right_w,
            h: content_h,
        }
        .to_physical(ctx);
        draw_plastik_bevel(&mut pixmap, right_card, &self.manifest, ctx, false)?;
        draw_aero_double_rim(&mut pixmap, right_card, &self.manifest, ctx)?;

        let base_style = TextStyle::from_manifest(&self.manifest);
        let small_style = TextStyle::from_manifest(&self.manifest).with_size_multiplier(0.85);
        let mono_style = TextStyle::from_manifest(&self.manifest)
            .with_monospace(true)
            .with_size_multiplier(0.82);

        // Render Tabs
        for (tab, rect) in layout.tabs {
            let active = self.active_tab == tab;
            let phys = rect.to_physical(ctx);
            if active {
                draw_aqua_pill(&mut pixmap, phys, &self.manifest, ctx, false, false)?;
            } else {
                draw_plastik_bevel(&mut pixmap, phys, &self.manifest, ctx, false)?;
            }
            let label = match tab {
                MixerTab::Output => "Outputs",
                MixerTab::Input => "Inputs",
                MixerTab::Streams => "Streams",
            };
            let text_col = if active {
                colors.highlight_rgba
            } else {
                colors.text_rgba
            };
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                label,
                &small_style,
                ctx.scale_factor,
                text_col,
                phys,
            );
        }

        // Render Device / Stream rows
        let row_x = pad * 2.0;
        let row_w = (left_w - pad * 2.0).max(200.0);
        let list_top = content_top + pad + 26.0 + pad;
        let row_h = 62.0;
        let row_gap = 8.0;

        match self.active_tab {
            MixerTab::Output => {
                for (i, dev) in self.sinks.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    render_device_row(
                        &self.manifest,
                        &self.renderer,
                        &mut self.text_engine,
                        &mut pixmap,
                        ctx,
                        &colors,
                        &base_style,
                        &small_style,
                        &mono_style,
                        LogicalRect {
                            x: row_x,
                            y,
                            w: row_w,
                            h: row_h,
                        },
                        &dev.description,
                        "audio-card",
                        dev.volume,
                        dev.muted,
                        Some(dev.is_default),
                    )?;
                }
            }
            MixerTab::Input => {
                for (i, dev) in self.sources.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    render_device_row(
                        &self.manifest,
                        &self.renderer,
                        &mut self.text_engine,
                        &mut pixmap,
                        ctx,
                        &colors,
                        &base_style,
                        &small_style,
                        &mono_style,
                        LogicalRect {
                            x: row_x,
                            y,
                            w: row_w,
                            h: row_h,
                        },
                        &dev.description,
                        "audio-input-microphone",
                        dev.volume,
                        dev.muted,
                        Some(dev.is_default),
                    )?;
                }
            }
            MixerTab::Streams => {
                for (i, st) in self.streams.iter().enumerate() {
                    let y = list_top + (i as f32) * (row_h + row_gap);
                    if y + row_h > content_top + content_h {
                        break;
                    }
                    let title = format!("{} — {}", st.app_name, st.media_name);
                    render_device_row(
                        &self.manifest,
                        &self.renderer,
                        &mut self.text_engine,
                        &mut pixmap,
                        ctx,
                        &colors,
                        &base_style,
                        &small_style,
                        &mono_style,
                        LogicalRect {
                            x: row_x,
                            y,
                            w: row_w,
                            h: row_h,
                        },
                        &title,
                        "audio-volume-high",
                        st.volume,
                        st.muted,
                        None,
                    )?;
                }
            }
        }

        // Render EQ Header + Bypass button
        let eq_title = format!("10-Band Equalizer (Preamp: {:+.1} dB)", self.eq.preamp_db);
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &eq_title,
            &base_style,
            ctx.scale_factor,
            colors.text_rgba,
            ctx.scale_px(right_x + pad).round() as i32,
            ctx.scale_px(content_top + pad + 4.0).round() as i32,
        );

        let bypass_phys = layout.eq_bypass_btn.to_physical(ctx);
        if self.eq.enabled {
            draw_aqua_pill(&mut pixmap, bypass_phys, &self.manifest, ctx, false, false)?;
        } else {
            draw_plastik_bevel(&mut pixmap, bypass_phys, &self.manifest, ctx, true)?;
        }
        draw_centered_text(
            &mut pixmap,
            &mut self.text_engine,
            if self.eq.enabled {
                "EQ: ON"
            } else {
                "BYPASSED"
            },
            &small_style,
            ctx.scale_factor,
            if self.eq.enabled {
                colors.highlight_rgba
            } else {
                colors.text_rgba
            },
            bypass_phys,
        );

        // Render Preset buttons
        for (preset, rect) in &layout.eq_preset_btns {
            let active = self.eq.preset == Some(*preset);
            let phys = rect.to_physical(ctx);
            if active {
                draw_aqua_pill(&mut pixmap, phys, &self.manifest, ctx, false, false)?;
            } else {
                draw_plastik_bevel(&mut pixmap, phys, &self.manifest, ctx, false)?;
            }
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                preset.label(),
                &small_style,
                ctx.scale_factor,
                if active {
                    colors.highlight_rgba
                } else {
                    colors.text_rgba
                },
                phys,
            );
        }

        // Render 10 EQ Vertical Faders
        for (i, rect) in layout.eq_faders.iter().enumerate() {
            let db = self.eq.bands_db[i];
            let db_label = format!("{db:+.1}");
            let db_rect = LogicalRect {
                x: rect.x - 10.0,
                y: rect.y - 18.0,
                w: rect.w + 20.0,
                h: 16.0,
            }
            .to_physical(ctx);
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                &db_label,
                &mono_style,
                ctx.scale_factor,
                colors.text_rgba,
                db_rect,
            );

            let track_phys = rect.to_physical(ctx);
            let groove_x = track_phys.x as f32 + track_phys.width as f32 * 0.5 - ctx.scale_px(2.5);
            let groove_w = ctx.scale_px(5.0).max(2.0);
            fill_rounded_rect(
                &mut pixmap,
                groove_x,
                track_phys.y as f32,
                groove_w,
                track_phys.height as f32,
                ctx.scale_px(2.0),
                colors.surface,
            );

            // 0 dB center line
            let mid_y = track_phys.y as f32 + track_phys.height as f32 * 0.5;
            stroke_line(
                &mut pixmap,
                track_phys.x as f32,
                mid_y,
                track_phys.x as f32 + track_phys.width as f32,
                mid_y,
                colors.border,
                ctx.scale_px(1.0).max(1.0),
            );

            // Active bar from 0 dB to current band dB
            let norm = (db - EQ_MIN_DB) / (EQ_MAX_DB - EQ_MIN_DB);
            let knob_y = track_phys.y as f32 + (1.0 - norm) * track_phys.height as f32;
            let bar_top = knob_y.min(mid_y);
            let bar_h = (knob_y - mid_y).abs().max(2.0);
            let bar_color = if self.eq.enabled {
                colors.accent
            } else {
                colors.border
            };
            fill_rounded_rect(
                &mut pixmap,
                groove_x,
                bar_top,
                groove_w,
                bar_h,
                ctx.scale_px(2.0),
                bar_color,
            );

            // Fader thumb
            let thumb_h = ctx.scale_px(12.0).round().max(8.0) as u32;
            let thumb_rect = RenderRect {
                x: track_phys.x,
                y: (knob_y - thumb_h as f32 * 0.5)
                    .clamp(
                        track_phys.y as f32,
                        (track_phys.y + track_phys.height as i32 - thumb_h as i32) as f32,
                    )
                    .round() as i32,
                width: track_phys.width,
                height: thumb_h,
            };
            draw_plastik_bevel(
                &mut pixmap,
                thumb_rect,
                &self.manifest,
                ctx,
                self.selected_band == i,
            )?;
            if self.selected_band == i {
                draw_aero_double_rim(&mut pixmap, thumb_rect, &self.manifest, ctx)?;
            }

            // Frequency label below
            let freq_label = format_eq_freq(EQ_BAND_FREQS[i]);
            let freq_rect = LogicalRect {
                x: rect.x - 10.0,
                y: rect.y + rect.h + 4.0,
                w: rect.w + 20.0,
                h: 16.0,
            }
            .to_physical(ctx);
            draw_centered_text(
                &mut pixmap,
                &mut self.text_engine,
                &freq_label,
                &mono_style,
                ctx.scale_factor,
                colors.text_rgba,
                freq_rect,
            );
        }

        // Status bar at bottom
        let status_y = ctx.scale_px(logical_h as f32 - 20.0).round() as i32;
        draw_text_at(
            &mut pixmap,
            &mut self.text_engine,
            &self.status_message,
            &small_style,
            ctx.scale_factor,
            colors.text_rgba,
            metrics.padding.round() as i32,
            status_y,
        );

        // Outer window Aero double rim
        let outer = RenderRect {
            x: 0,
            y: 0,
            width: ctx.physical_width.max(1),
            height: ctx.physical_height.max(1),
        };
        draw_aero_double_rim(&mut pixmap, outer, &self.manifest, ctx)?;

        self.last_layout = Some(layout);
        Ok(pixmap)
    }

    fn on_pointer_event(&mut self, event: WindowPointerEvent) -> bool {
        let px = event.x as f32;
        let py = event.y as f32;
        let layout = self.last_layout.clone().unwrap_or_else(|| {
            self.compute_layout(self.logical_width as f32, self.logical_height as f32)
        });

        match event.kind {
            WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            } => {
                for (tab, rect) in layout.tabs {
                    if rect.contains(px, py) {
                        self.active_tab = tab;
                        self.refresh_devices();
                        return true;
                    }
                }
                for (id, kind, rect) in &layout.device_default_btns {
                    if rect.contains(px, py) {
                        let res = match kind {
                            AudioDeviceKind::OutputSink => self.backend.set_default_sink(*id),
                            AudioDeviceKind::InputSource => self.backend.set_default_source(*id),
                        };
                        if res.is_ok() {
                            self.refresh_devices();
                            self.status_message = format!("Default device switched to #{id}");
                        }
                        return true;
                    }
                }
                for (id, muted, rect) in &layout.device_mute_btns {
                    if rect.contains(px, py) {
                        if self.backend.set_mute(*id, !muted).is_ok() {
                            self.refresh_devices();
                            self.status_message =
                                format!("Node #{id} {}", if !muted { "muted" } else { "unmuted" });
                        }
                        return true;
                    }
                }
                for (id, rect) in &layout.device_sliders {
                    if rect.contains(px, py) {
                        self.dragging_device_id = Some(*id);
                        self.apply_slider_x(*id, *rect, px);
                        return true;
                    }
                }
                if layout.eq_bypass_btn.contains(px, py) {
                    self.eq.set_enabled(!self.eq.enabled);
                    self.status_message = if self.eq.enabled {
                        "10-Band EQ enabled".to_string()
                    } else {
                        "10-Band EQ bypassed".to_string()
                    };
                    self.persist_eq_config();
                    return true;
                }
                for (preset, rect) in &layout.eq_preset_btns {
                    if rect.contains(px, py) {
                        self.eq.apply_preset(*preset);
                        self.status_message = format!("EQ preset: {}", preset.label());
                        self.persist_eq_config();
                        return true;
                    }
                }
                for (i, rect) in layout.eq_faders.iter().enumerate() {
                    if rect.contains(px, py) {
                        self.dragging_eq_band = Some(i);
                        self.apply_fader_y(i, *rect, py);
                        return true;
                    }
                }
                false
            }
            WindowPointerKind::Motion => {
                if let Some(band) = self.dragging_eq_band {
                    self.apply_fader_y(band, layout.eq_faders[band], py);
                    return true;
                }
                if let Some(id) = self.dragging_device_id
                    && let Some((_, rect)) =
                        layout.device_sliders.iter().find(|(did, _)| *did == id)
                {
                    self.apply_slider_x(id, *rect, px);
                    return true;
                }
                false
            }
            WindowPointerKind::Release {
                button: WindowPointerButton::Left,
            } => {
                let was_dragging =
                    self.dragging_eq_band.is_some() || self.dragging_device_id.is_some();
                self.dragging_eq_band = None;
                self.dragging_device_id = None;
                was_dragging
            }
            _ => false,
        }
    }

    fn on_key_event(&mut self, event: WindowKeyEvent) -> bool {
        if event.state != WindowKeyState::Pressed {
            return false;
        }
        match event.keysym {
            // Left / Right arrows select EQ band
            0xff51 => {
                self.selected_band = self.selected_band.saturating_sub(1);
                true
            }
            0xff53 => {
                self.selected_band = (self.selected_band + 1).min(9);
                true
            }
            // Up / Down arrows adjust selected EQ band by 0.5 dB
            0xff52 => {
                let next = self.eq.bands_db[self.selected_band] + 0.5;
                self.eq.set_band_db(self.selected_band, next);
                self.persist_eq_config();
                true
            }
            0xff54 => {
                let next = self.eq.bands_db[self.selected_band] - 0.5;
                self.eq.set_band_db(self.selected_band, next);
                self.persist_eq_config();
                true
            }
            // 'b' or Space toggles EQ bypass
            0x0062 | 0x0020 => {
                self.eq.set_enabled(!self.eq.enabled);
                self.persist_eq_config();
                true
            }
            // '1'..'7' selects EqPreset
            k @ 0x0031..=0x0037 => {
                let idx = (k - 0x0031) as usize;
                self.eq.apply_preset(EqPreset::ALL[idx]);
                self.persist_eq_config();
                true
            }
            _ => false,
        }
    }

    fn on_resize(&mut self, width: u32, height: u32, scale_factor: f32) {
        self.logical_width = width.max(1);
        self.logical_height = height.max(1);
        if scale_factor.is_finite() && scale_factor > 0.0 {
            self.scale_factor = scale_factor;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_device_row(
    manifest: &ThemeManifest,
    renderer: &VectorThemeRenderer,
    text_engine: &mut TextEngine,
    pixmap: &mut Pixmap,
    ctx: &RenderContext,
    colors: &ParsedThemeColors,
    base_style: &TextStyle,
    small_style: &TextStyle,
    mono_style: &TextStyle,
    row: LogicalRect,
    label: &str,
    icon_name: &str,
    volume: f32,
    muted: bool,
    is_default: Option<bool>,
) -> std::result::Result<(), ThemeError> {
    let row_phys = row.to_physical(ctx);
    draw_plastik_bevel(pixmap, row_phys, manifest, ctx, false)?;

    // Default selector badge
    if let Some(default) = is_default {
        let badge = LogicalRect {
            x: row.x + 8.0,
            y: row.y + 8.0,
            w: 22.0,
            h: 22.0,
        }
        .to_physical(ctx);
        if default {
            draw_aqua_pill(pixmap, badge, manifest, ctx, false, false)?;
        } else {
            draw_plastik_bevel(pixmap, badge, manifest, ctx, false)?;
        }
        draw_centered_text(
            pixmap,
            text_engine,
            if default { "*" } else { "o" },
            small_style,
            ctx.scale_factor,
            if default {
                colors.highlight_rgba
            } else {
                colors.text_rgba
            },
            badge,
        );
    }

    // Crystal SVG icon via IconCache (resvg)
    let icon_logical = manifest.metrics.icon_sizes.small.round().max(16.0) as u32;
    if let Ok(mut cache) = renderer.icon_cache().lock()
        && let Ok(icon_pix) = cache.get_or_load_icon(icon_name, icon_logical, ctx.scale_factor)
    {
        let ix = ctx.scale_px(row.x + 34.0).round() as i32;
        let iy = ctx.scale_px(row.y + 10.0).round() as i32;
        pixmap.draw_pixmap(
            ix,
            iy,
            (*icon_pix).as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }

    // Device label
    draw_text_at(
        pixmap,
        text_engine,
        label,
        base_style,
        ctx.scale_factor,
        colors.text_rgba,
        ctx.scale_px(row.x + 56.0).round() as i32,
        ctx.scale_px(row.y + 10.0).round() as i32,
    );

    // Volume slider track + fill
    let slider = LogicalRect {
        x: row.x + 10.0,
        y: row.y + 36.0,
        w: (row.w - 84.0).max(80.0),
        h: 14.0,
    }
    .to_physical(ctx);
    let radius = ctx.scale_px(manifest.metrics.corner_radius.min(6.0));
    fill_rounded_rect(
        pixmap,
        slider.x as f32,
        slider.y as f32,
        slider.width as f32,
        slider.height as f32,
        radius,
        colors.surface,
    );
    let fill_ratio = (clamp_volume(volume) / VOLUME_MAX).clamp(0.0, 1.0);
    let fill_w = (slider.width as f32 * fill_ratio).max(2.0);
    fill_rounded_rect(
        pixmap,
        slider.x as f32,
        slider.y as f32,
        fill_w,
        slider.height as f32,
        radius,
        if muted { colors.border } else { colors.accent },
    );

    let pct = format!("{}%", (clamp_volume(volume) * 100.0).round() as u32);
    draw_centered_text(
        pixmap,
        text_engine,
        &pct,
        mono_style,
        ctx.scale_factor,
        colors.text_rgba,
        slider,
    );

    // Mute button
    let mute_btn = LogicalRect {
        x: row.x + row.w - 64.0,
        y: row.y + 32.0,
        w: 56.0,
        h: 22.0,
    }
    .to_physical(ctx);
    if muted {
        draw_aqua_pill(pixmap, mute_btn, manifest, ctx, false, true)?;
    } else {
        draw_plastik_bevel(pixmap, mute_btn, manifest, ctx, false)?;
    }
    draw_centered_text(
        pixmap,
        text_engine,
        if muted { "Muted" } else { "Mute" },
        small_style,
        ctx.scale_factor,
        if muted {
            colors.highlight_rgba
        } else {
            colors.text_rgba
        },
        mute_btn,
    );

    Ok(())
}

struct ParsedThemeColors {
    window_bg: Color,
    surface: Color,
    accent: Color,
    border: Color,
    text_rgba: [u8; 4],
    highlight_rgba: [u8; 4],
}

fn parse_theme_colors(
    manifest: &ThemeManifest,
) -> std::result::Result<ParsedThemeColors, ThemeError> {
    let parse_rgba = |hex: &str| -> std::result::Result<[u8; 4], ThemeError> {
        let trimmed = hex.trim().trim_start_matches('#');
        let parse_byte = |s: &str| -> std::result::Result<u8, ThemeError> {
            u8::from_str_radix(s, 16)
                .map_err(|_| ThemeError::Render(format!("invalid hex color: {hex}")))
        };
        match trimmed.len() {
            6 => Ok([
                parse_byte(&trimmed[0..2])?,
                parse_byte(&trimmed[2..4])?,
                parse_byte(&trimmed[4..6])?,
                255,
            ]),
            8 => Ok([
                parse_byte(&trimmed[0..2])?,
                parse_byte(&trimmed[2..4])?,
                parse_byte(&trimmed[4..6])?,
                parse_byte(&trimmed[6..8])?,
            ]),
            _ => Err(ThemeError::Render(format!("invalid hex color: {hex}"))),
        }
    };
    let to_color = |rgba: [u8; 4]| Color::from_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);

    let window_bg_rgba = parse_rgba(&manifest.colors.panel)?;
    let surface_rgba = parse_rgba(&manifest.colors.surface)?;
    let accent_rgba = parse_rgba(&manifest.colors.accent)?;
    let border_rgba = parse_rgba(&manifest.colors.border)?;
    let text_rgba = parse_rgba(&manifest.colors.text)?;
    let highlight_rgba = parse_rgba(&manifest.colors.highlight)?;

    Ok(ParsedThemeColors {
        window_bg: to_color(window_bg_rgba),
        surface: to_color(surface_rgba),
        accent: to_color(accent_rgba),
        border: to_color(border_rgba),
        text_rgba,
        highlight_rgba,
    })
}

fn fill_rounded_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut pb = PathBuilder::new();
    if r <= 0.5 {
        pb.push_rect(rect);
    } else {
        let k = r * 0.552_284_8;
        pb.move_to(x + r, y);
        pb.line_to(x + w - r, y);
        pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
        pb.line_to(x + w, y + h - r);
        pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
        pb.line_to(x + r, y + h);
        pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
        pb.line_to(x, y + r);
        pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
        pb.close();
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn stroke_line(pixmap: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(color);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: width.max(1.0),
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_text_at(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    dst_x: i32,
    dst_y: i32,
) {
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, rgba);
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    blit_rgba_over(
        pixmap,
        &raster.pixels,
        raster.width,
        raster.height,
        dst_x,
        dst_y,
    );
}

fn draw_centered_text(
    pixmap: &mut Pixmap,
    text_engine: &mut TextEngine,
    text: &str,
    style: &TextStyle,
    scale_factor: f32,
    rgba: [u8; 4],
    bounds: RenderRect,
) {
    let raster = text_engine.rasterize_text_with_style(text, style, scale_factor, rgba);
    if raster.width == 0 || raster.height == 0 {
        return;
    }
    let dx = bounds.x + ((bounds.width as i32 - raster.width as i32) / 2);
    let dy = bounds.y + ((bounds.height as i32 - raster.height as i32) / 2);
    blit_rgba_over(pixmap, &raster.pixels, raster.width, raster.height, dx, dy);
}

fn blit_rgba_over(
    dst: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
) {
    let dst_w = dst.width() as i32;
    let dst_h = dst.height() as i32;
    let dst_data = dst.data_mut();

    for sy in 0..src_h as i32 {
        let ty = dst_y + sy;
        if ty < 0 || ty >= dst_h {
            continue;
        }
        for sx in 0..src_w as i32 {
            let tx = dst_x + sx;
            if tx < 0 || tx >= dst_w {
                continue;
            }
            let s_idx = ((sy as u32 * src_w + sx as u32) * 4) as usize;
            let a = src_rgba[s_idx + 3] as u32;
            if a == 0 {
                continue;
            }
            let d_idx = ((ty as u32 * dst_w as u32 + tx as u32) * 4) as usize;
            let inv_a = 255 - a;
            let sr = (src_rgba[s_idx] as u32 * a + 127) / 255;
            let sg = (src_rgba[s_idx + 1] as u32 * a + 127) / 255;
            let sb = (src_rgba[s_idx + 2] as u32 * a + 127) / 255;
            dst_data[d_idx] = (sr + (dst_data[d_idx] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 1] =
                (sg + (dst_data[d_idx + 1] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 2] =
                (sb + (dst_data[d_idx + 2] as u32 * inv_a + 127) / 255).min(255) as u8;
            dst_data[d_idx + 3] =
                (a + (dst_data[d_idx + 3] as u32 * inv_a + 127) / 255).min(255) as u8;
        }
    }
}

/// Helper to load a [`ThemeManifest`] from `themes/<name>.toml` if present, falling back to `plastik_2026`.
pub fn load_theme_manifest(path: Option<&Path>) -> ThemeManifest {
    if let Some(p) = path
        && let Ok(raw) = std::fs::read_to_string(p)
        && let Ok(manifest) = ThemeManifest::from_toml_str(&raw)
    {
        return manifest;
    }
    let default_path = Path::new("themes/plastik.toml");
    if let Ok(raw) = std::fs::read_to_string(default_path)
        && let Ok(manifest) = ThemeManifest::from_toml_str(&raw)
    {
        return manifest;
    }
    ThemeManifest::plastik_2026()
}

/// Returns a map of preset name -> [`EqPreset`] for CLI or IPC helpers.
pub fn preset_lookup() -> HashMap<&'static str, EqPreset> {
    EqPreset::ALL.iter().map(|&p| (p.label(), p)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use theme_engine::WindowHost;

    #[test]
    fn mock_backend_lists_and_switches_defaults() {
        let mut backend = MockAudioBackend::new();
        let sinks = backend.list_sinks().expect("list sinks");
        assert_eq!(sinks.len(), 3);
        assert!(sinks[0].is_default);
        assert!(!sinks[1].is_default);

        backend.set_default_sink(43).expect("switch default sink");
        let sinks = backend.list_sinks().expect("list sinks after switch");
        assert!(!sinks[0].is_default);
        assert!(sinks[1].is_default);

        let sources = backend.list_sources().expect("list sources");
        assert_eq!(sources.len(), 2);
        backend
            .set_default_source(53)
            .expect("switch default source");
        let sources = backend.list_sources().expect("list sources after switch");
        assert!(sources[1].is_default);

        let streams = backend.list_streams().expect("list streams");
        assert_eq!(streams.len(), 2);
    }

    #[test]
    fn mock_backend_clamps_volume_and_toggles_mute() {
        let mut backend = MockAudioBackend::new();
        backend.set_volume(42, 2.5).expect("set high volume");
        let sinks = backend.list_sinks().expect("list sinks");
        assert!((sinks[0].volume - 1.5).abs() < f32::EPSILON);

        backend.set_volume(42, -0.4).expect("set negative volume");
        let sinks = backend.list_sinks().expect("list sinks");
        assert!((sinks[0].volume - 0.0).abs() < f32::EPSILON);

        backend.set_mute(42, true).expect("mute sink");
        let sinks = backend.list_sinks().expect("list sinks");
        assert!(sinks[0].muted);
    }

    #[test]
    fn parsers_handle_wpctl_and_pw_dump() {
        assert_eq!(parse_wpctl_volume("Volume: 0.72"), Some((0.72, false)));
        assert_eq!(
            parse_wpctl_volume("Volume: 1.40 [MUTED]"),
            Some((1.40, true))
        );

        let dump = r#"[
          {
            "id": 48,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Audio/Sink",
                "node.name": "alsa_output.test",
                "node.description": "Test Speakers"
              }
            }
          },
          {
            "id": 99,
            "type": "PipeWire:Interface:Node",
            "info": {
              "props": {
                "media.class": "Stream/Output/Audio",
                "application.name": "Amarok",
                "media.name": "Song.flac"
              }
            }
          }
        ]"#;

        let sinks = parse_pw_dump_devices(dump, AudioDeviceKind::OutputSink, Some(48))
            .expect("parse sinks");
        assert_eq!(sinks.len(), 1);
        assert_eq!(sinks[0].id, 48);
        assert!(sinks[0].is_default);

        let streams = parse_pw_dump_streams(dump).expect("parse streams");
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].app_name, "Amarok");
    }

    #[test]
    fn equalizer_presets_and_clamping() {
        let mut eq = EqualizerState::new();
        assert_eq!(eq.preset, Some(EqPreset::Flat));
        assert_eq!(eq.bands_db, [0.0; 10]);

        eq.apply_preset(EqPreset::Rock);
        assert_eq!(eq.preset, Some(EqPreset::Rock));
        assert!((eq.bands_db[0] - 4.5).abs() < f32::EPSILON);

        eq.set_band_db(0, 25.0);
        assert!((eq.bands_db[0] - 12.0).abs() < f32::EPSILON);
        assert_eq!(eq.preset, None);

        eq.set_band_db(9, -30.0);
        assert!((eq.bands_db[9] - (-12.0)).abs() < f32::EPSILON);

        eq.set_enabled(false);
        assert!(!eq.enabled);
    }

    #[test]
    fn pipewire_eq_config_generation_and_write() {
        let mut eq = EqualizerState::from_preset(EqPreset::BassBoost);
        let conf = generate_pipewire_eq_config(&eq);
        assert!(conf.contains("libpipewire-module-filter-chain"));
        assert!(conf.contains("bq_lowshelf"));
        assert!(conf.contains("bq_peaking"));
        assert!(conf.contains("bq_highshelf"));
        assert!(conf.contains("eq_band_0:Out"));
        assert!(conf.contains("eq_band_9:In"));

        // Bypassed EQ writes 0.00 gain for all bands
        eq.set_enabled(false);
        let bypassed = generate_pipewire_eq_config(&eq);
        assert!(bypassed.contains("\"Gain\" = 0.00"));

        let temp_dir = std::env::temp_dir().join("krystal-eq-test");
        let target = temp_dir.join("99-krystal-eq.conf");
        let written = write_pipewire_eq_config(&eq, Some(&target)).expect("write eq conf");
        assert_eq!(written, target);
        let read_back = std::fs::read_to_string(&written).expect("read eq conf");
        assert!(read_back.contains("KDE 3.5 10-Band Equalizer"));
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn audio_mixer_window_renders_headless_across_all_themes_and_scales() {
        let workspace_themes = [
            "themes/plastik.toml",
            "themes/frutiger-aero.toml",
            "themes/aqua-fruit-2000.toml",
            "themes/liquid-glass.toml",
        ];

        for rel in workspace_themes {
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(rel);
            let raw = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
            let manifest = ThemeManifest::from_toml_str(&raw)
                .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));

            for scale in [1.0_f32, 1.5_f32] {
                let mut app =
                    AudioMixerWindow::new(manifest.clone(), Box::new(MockAudioBackend::new()));
                let pixmap = WindowHost::render_once_headless(&mut app, 860, 540, scale)
                    .unwrap_or_else(|e| panic!("headless render failed for {rel} @ {scale}x: {e}"));
                assert_eq!(pixmap.width(), (860.0 * scale).round() as u32);
                assert_eq!(pixmap.height(), (540.0 * scale).round() as u32);
                assert!(
                    pixmap.data().iter().any(|&b| b != 0),
                    "rendered pixmap should not be empty for {rel} @ {scale}x"
                );
            }
        }
    }

    #[test]
    fn audio_mixer_window_handles_keyboard_and_pointer_events() {
        let manifest = ThemeManifest::plastik_2026();
        let mut app = AudioMixerWindow::new(manifest, Box::new(MockAudioBackend::new()));
        let _ = WindowHost::render_once_headless(&mut app, 860, 540, 1.0).expect("initial render");

        // Key '2' selects Rock preset
        let changed = app.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: 0x0032,
            utf8: Some("2".to_string()),
            modifiers: Default::default(),
        });
        assert!(changed);
        assert_eq!(app.eq.preset, Some(EqPreset::Rock));

        // Space toggles EQ bypass
        let changed = app.on_key_event(WindowKeyEvent {
            state: WindowKeyState::Pressed,
            raw_code: 0,
            keysym: 0x0020,
            utf8: Some(" ".to_string()),
            modifiers: Default::default(),
        });
        assert!(changed);
        assert!(!app.eq.enabled);

        // Clicking Inputs tab switches active_tab
        let layout = app.last_layout.clone().expect("layout populated");
        let input_tab_rect = layout.tabs[1].1;
        let clicked = app.on_pointer_event(WindowPointerEvent {
            x: f64::from(input_tab_rect.x + 10.0),
            y: f64::from(input_tab_rect.y + 10.0),
            kind: WindowPointerKind::Press {
                button: WindowPointerButton::Left,
            },
        });
        assert!(clicked);
        assert_eq!(app.active_tab, MixerTab::Input);
    }
}
