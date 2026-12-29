//! Superwhisper Linux CLI wrapper for voice dictation control and status.
//!
//! Wraps `~/.local/bin/superwhisper` (or `superwhisper` on `PATH`) behind the
//! [`DictationRunner`] trait so callers and tests can run against either the
//! live `superwhisper.service` CLI or [`MockDictationRunner`].

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Errors returned by [`SuperwhisperClient`] and [`DictationRunner`] implementations.
#[derive(Debug, Error)]
pub enum DictationError {
    #[error("superwhisper CLI binary not found (checked ~/.local/bin/superwhisper and PATH)")]
    NotInstalled,

    #[error("superwhisper command `{command}` failed (exit {code:?}): {stderr}")]
    CommandFailed {
        command: String,
        code: Option<i32>,
        stderr: String,
    },

    #[error("failed to execute superwhisper CLI: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to parse superwhisper output as JSON: {0}")]
    InvalidJson(#[from] serde_json::Error),

    #[error("cannot toggle dictation while phase is '{0}'")]
    BusyTranscribing(DictationPhase),

    #[error("invalid dictation argument: {0}")]
    InvalidArgument(String),
}

/// Current lifecycle phase of the Superwhisper dictation pipeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationPhase {
    Idle,
    Recording,
    Transcribing,
}

impl DictationPhase {
    /// Parses a phase string returned by `superwhisper status`.
    #[must_use]
    pub fn from_status_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "recording" | "listening" => Self::Recording,
            "transcribing" | "processing" | "cleaning" => Self::Transcribing,
            _ => Self::Idle,
        }
    }

    /// Returns the lowercase wire/display name for this phase.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Recording => "recording",
            Self::Transcribing => "transcribing",
        }
    }
}

impl std::fmt::Display for DictationPhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Snapshot returned by `superwhisper status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DictationStatus {
    pub ready: bool,
    pub phase: DictationPhase,
    pub last_dictation: Option<String>,
}

/// Processing mode supported by `superwhisper models select <mode>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DictationMode {
    Offline,
    OfflineLite,
    Cloud,
}

impl DictationMode {
    /// CLI argument expected by `superwhisper models select`.
    #[must_use]
    pub const fn as_cli_arg(self) -> &'static str {
        match self {
            Self::Offline => "offline",
            Self::OfflineLite => "offline_lite",
            Self::Cloud => "cloud",
        }
    }
}

impl std::fmt::Display for DictationMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_cli_arg())
    }
}

/// Audio input device reported by `superwhisper audio show`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrophoneInfo {
    pub name: String,
    pub label: Option<String>,
    pub description: Option<String>,
    pub selected: bool,
}

/// Abstraction over invoking the `superwhisper` CLI.
pub trait DictationRunner: Send + Sync {
    /// Executes `superwhisper <args...>` and returns stdout on success.
    fn run(&self, args: &[&str]) -> Result<String, DictationError>;
}

/// Production [`DictationRunner`] invoking the `superwhisper` binary on disk.
#[derive(Debug, Clone)]
pub struct ProcessDictationRunner {
    binary: PathBuf,
}

impl ProcessDictationRunner {
    /// Creates a runner pointing at an explicit binary path.
    #[must_use]
    pub fn new(binary: PathBuf) -> Self {
        Self { binary }
    }

    /// Discovers `superwhisper` from `SUPERWHISPER_BIN`, `~/.local/bin/superwhisper`, or `PATH`.
    #[must_use]
    pub fn discover() -> Self {
        if let Some(override_bin) = env::var_os("SUPERWHISPER_BIN").filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(override_bin));
        }

        if let Some(home) = env::var_os("HOME") {
            let local_bin = PathBuf::from(home).join(".local/bin/superwhisper");
            if local_bin.is_file() {
                return Self::new(local_bin);
            }
        }

        Self::new(PathBuf::from("superwhisper"))
    }

    /// Returns the resolved binary path.
    #[must_use]
    pub fn binary(&self) -> &Path {
        &self.binary
    }
}

impl Default for ProcessDictationRunner {
    fn default() -> Self {
        Self::discover()
    }
}

impl DictationRunner for ProcessDictationRunner {
    fn run(&self, args: &[&str]) -> Result<String, DictationError> {
        let output = Command::new(&self.binary)
            .args(args)
            .output()
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    DictationError::NotInstalled
                } else {
                    DictationError::Io(err)
                }
            })?;

        if !output.status.success() {
            return Err(DictationError::CommandFailed {
                command: args.join(" "),
                code: output.status.code(),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }

        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

type MockHandler = Box<dyn Fn(&[&str]) -> Result<String, DictationError> + Send + Sync>;

/// Deterministic in-memory [`DictationRunner`] for unit tests.
pub struct MockDictationRunner {
    calls: Mutex<Vec<Vec<String>>>,
    handler: MockHandler,
}

impl MockDictationRunner {
    /// Creates a mock runner backed by a custom command handler.
    pub fn with_handler<F>(handler: F) -> Self
    where
        F: Fn(&[&str]) -> Result<String, DictationError> + Send + Sync + 'static,
    {
        Self {
            calls: Mutex::new(Vec::new()),
            handler: Box::new(handler),
        }
    }

    /// Creates a stateful mock runner simulating `status`, `start`, `stop`, `read`,
    /// `transcribe`, `models select`, `general set`, and `audio show`.
    #[must_use]
    pub fn stateful(initial_phase: DictationPhase, last_dictation: Option<&str>) -> Self {
        #[derive(Debug)]
        struct State {
            ready: bool,
            phase: DictationPhase,
            last_dictation: Option<String>,
            mode: String,
            language: String,
            tone: String,
        }

        let state = Arc::new(Mutex::new(State {
            ready: true,
            phase: initial_phase,
            last_dictation: last_dictation.map(ToOwned::to_owned),
            mode: "cloud".to_string(),
            language: "en".to_string(),
            tone: "balanced".to_string(),
        }));

        Self::with_handler(move |args| {
            let mut st = state.lock().expect("mock state lock");
            match args {
                ["status"] => Ok(serde_json::json!({
                    "ready": st.ready,
                    "phase": st.phase.as_str(),
                    "last": st.last_dictation.as_ref().map(|t| serde_json::json!({ "text": t })),
                })
                .to_string()),
                ["start"] => {
                    st.phase = DictationPhase::Recording;
                    Ok(serde_json::json!({
                        "ready": st.ready,
                        "phase": st.phase.as_str(),
                        "last": st.last_dictation.as_ref().map(|t| serde_json::json!({ "text": t })),
                    })
                    .to_string())
                }
                ["stop"] => {
                    st.phase = DictationPhase::Idle;
                    Ok(serde_json::json!({
                        "ready": st.ready,
                        "phase": st.phase.as_str(),
                        "last": st.last_dictation.as_ref().map(|t| serde_json::json!({ "text": t })),
                    })
                    .to_string())
                }
                ["read"] => Ok(serde_json::json!({
                    "text": st.last_dictation,
                })
                .to_string()),
                ["transcribe", path] => {
                    let text = format!("transcribed:{path}");
                    st.last_dictation = Some(text.clone());
                    Ok(serde_json::json!({ "text": text }).to_string())
                }
                ["models", "select", mode] => {
                    st.mode = (*mode).to_string();
                    Ok(serde_json::json!({ "mode": st.mode }).to_string())
                }
                ["general", "set", "language", val] => {
                    st.language = (*val).to_string();
                    Ok(serde_json::json!({ "language": st.language }).to_string())
                }
                ["general", "set", "tone", val] => {
                    st.tone = (*val).to_string();
                    Ok(serde_json::json!({ "tone": st.tone }).to_string())
                }
                ["audio", "show"] => Ok(serde_json::json!({
                    "devices": [
                        {
                            "name": "alsa_input.default",
                            "label": "Built-in Microphone",
                            "description": "Internal Stereo Mic",
                            "selected": true
                        }
                    ]
                })
                .to_string()),
                other => Err(DictationError::CommandFailed {
                    command: other.join(" "),
                    code: Some(2),
                    stderr: "unexpected mock command".to_string(),
                }),
            }
        })
    }

    /// Returns all CLI argument lists recorded by this mock runner.
    #[must_use]
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().expect("mock calls lock").clone()
    }
}

impl DictationRunner for MockDictationRunner {
    fn run(&self, args: &[&str]) -> Result<String, DictationError> {
        self.calls
            .lock()
            .expect("mock calls lock")
            .push(args.iter().map(|s| (*s).to_string()).collect());
        (self.handler)(args)
    }
}

/// High-level client for the Superwhisper Linux CLI.
#[derive(Clone)]
pub struct SuperwhisperClient {
    runner: Arc<dyn DictationRunner>,
}

impl std::fmt::Debug for SuperwhisperClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SuperwhisperClient").finish_non_exhaustive()
    }
}

impl Default for SuperwhisperClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SuperwhisperClient {
    /// Creates a client backed by [`ProcessDictationRunner::discover()`].
    #[must_use]
    pub fn new() -> Self {
        Self {
            runner: Arc::new(ProcessDictationRunner::discover()),
        }
    }

    /// Creates a client backed by a custom [`DictationRunner`] (e.g. [`MockDictationRunner`]).
    #[must_use]
    pub fn with_runner(runner: Arc<dyn DictationRunner>) -> Self {
        Self { runner }
    }

    /// Queries `superwhisper status` and parses [`DictationStatus`].
    pub fn status(&self) -> Result<DictationStatus, DictationError> {
        let raw = self.runner.run(&["status"])?;
        parse_status_output(&raw)
    }

    /// Starts dictation (`superwhisper start`) and returns the resulting status.
    pub fn start(&self) -> Result<DictationStatus, DictationError> {
        let raw = self.runner.run(&["start"])?;
        parse_action_status_or_fallback(&raw, DictationPhase::Recording)
    }

    /// Stops dictation (`superwhisper stop`) and returns the resulting status.
    pub fn stop(&self) -> Result<DictationStatus, DictationError> {
        let raw = self.runner.run(&["stop"])?;
        parse_action_status_or_fallback(&raw, DictationPhase::Idle)
    }

    /// Toggles dictation based on current [`DictationStatus::phase`]:
    /// `Idle` -> `start()`, `Recording` -> `stop()`, `Transcribing` -> error.
    pub fn toggle(&self) -> Result<DictationStatus, DictationError> {
        let current = self.status()?;
        match current.phase {
            DictationPhase::Idle => self.start(),
            DictationPhase::Recording => self.stop(),
            DictationPhase::Transcribing => Err(DictationError::BusyTranscribing(
                DictationPhase::Transcribing,
            )),
        }
    }

    /// Reads the most recent dictation (`superwhisper read`).
    pub fn read_last(&self) -> Result<Option<String>, DictationError> {
        let raw = self.runner.run(&["read"])?;
        parse_read_output(&raw)
    }

    /// Transcribes an audio file (`superwhisper transcribe <path>`).
    pub fn transcribe_file(&self, path: &Path) -> Result<String, DictationError> {
        let path_str = path.to_str().ok_or_else(|| {
            DictationError::InvalidArgument("audio file path must be valid UTF-8".to_string())
        })?;
        if path_str.trim().is_empty() {
            return Err(DictationError::InvalidArgument(
                "audio file path must not be empty".to_string(),
            ));
        }
        let raw = self.runner.run(&["transcribe", path_str])?;
        parse_transcribe_output(&raw)
    }

    /// Selects the processing mode (`superwhisper models select <mode>`).
    pub fn set_mode(&self, mode: DictationMode) -> Result<(), DictationError> {
        let _ = self.runner.run(&["models", "select", mode.as_cli_arg()])?;
        Ok(())
    }

    /// Sets the dictation language (`superwhisper general set language "<lang>"`).
    pub fn set_language(&self, lang: &str) -> Result<(), DictationError> {
        let trimmed = lang.trim();
        if trimmed.is_empty() {
            return Err(DictationError::InvalidArgument(
                "language must not be empty".to_string(),
            ));
        }
        let json_val = serde_json::to_string(trimmed)?;
        let _ = self
            .runner
            .run(&["general", "set", "language", &json_val])?;
        Ok(())
    }

    /// Sets the dictation tone (`superwhisper general set tone "<tone>"`).
    pub fn set_tone(&self, tone: &str) -> Result<(), DictationError> {
        let trimmed = tone.trim();
        if trimmed.is_empty() {
            return Err(DictationError::InvalidArgument(
                "tone must not be empty".to_string(),
            ));
        }
        let json_val = serde_json::to_string(trimmed)?;
        let _ = self.runner.run(&["general", "set", "tone", &json_val])?;
        Ok(())
    }

    /// Lists audio input devices from `superwhisper audio show`.
    pub fn list_microphones(&self) -> Result<Vec<MicrophoneInfo>, DictationError> {
        let raw = self.runner.run(&["audio", "show"])?;
        parse_microphones_output(&raw)
    }
}

fn parse_status_output(raw: &str) -> Result<DictationStatus, DictationError> {
    let value: Value = serde_json::from_str(raw.trim())?;
    let ready = value.get("ready").and_then(Value::as_bool).unwrap_or(false);
    let phase = value
        .get("phase")
        .and_then(Value::as_str)
        .map(DictationPhase::from_status_str)
        .unwrap_or(DictationPhase::Idle);

    let last_dictation = extract_last_text(&value);

    Ok(DictationStatus {
        ready,
        phase,
        last_dictation,
    })
}

fn parse_action_status_or_fallback(
    raw: &str,
    fallback_phase: DictationPhase,
) -> Result<DictationStatus, DictationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DictationStatus {
            ready: true,
            phase: fallback_phase,
            last_dictation: None,
        });
    }

    if let Ok(value) = serde_json::from_str::<Value>(trimmed)
        && (value.get("phase").is_some() || value.get("ready").is_some())
    {
        let ready = value.get("ready").and_then(Value::as_bool).unwrap_or(true);
        let phase = value
            .get("phase")
            .and_then(Value::as_str)
            .map(DictationPhase::from_status_str)
            .unwrap_or(fallback_phase);
        return Ok(DictationStatus {
            ready,
            phase,
            last_dictation: extract_last_text(&value),
        });
    }

    Ok(DictationStatus {
        ready: true,
        phase: fallback_phase,
        last_dictation: None,
    })
}

fn extract_last_text(value: &Value) -> Option<String> {
    if let Some(direct) = value.get("last_dictation").and_then(Value::as_str) {
        return non_empty_string(direct);
    }
    let last = value.get("last")?;
    if let Some(s) = last.as_str() {
        return non_empty_string(s);
    }
    last.get("text")
        .or_else(|| last.get("inserted_text"))
        .or_else(|| last.get("raw"))
        .and_then(Value::as_str)
        .and_then(non_empty_string)
}

fn parse_read_output(raw: &str) -> Result<Option<String>, DictationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(s) = value.as_str() {
            return Ok(non_empty_string(s));
        }
        if let Some(s) = value
            .get("text")
            .or_else(|| value.get("inserted_text"))
            .or_else(|| value.get("raw"))
            .and_then(Value::as_str)
        {
            return Ok(non_empty_string(s));
        }
        if let Some(s) = extract_last_text(&value) {
            return Ok(Some(s));
        }
        return Ok(None);
    }
    Ok(non_empty_string(trimmed))
}

fn parse_transcribe_output(raw: &str) -> Result<String, DictationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        if let Some(s) = value.as_str() {
            return Ok(s.to_string());
        }
        if let Some(s) = value
            .get("text")
            .or_else(|| value.get("inserted_text"))
            .or_else(|| value.get("raw"))
            .and_then(Value::as_str)
        {
            return Ok(s.to_string());
        }
    }
    Ok(trimmed.to_string())
}

fn parse_microphones_output(raw: &str) -> Result<Vec<MicrophoneInfo>, DictationError> {
    let value: Value = serde_json::from_str(raw.trim())?;
    let devices = value
        .get("devices")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut out = Vec::with_capacity(devices.len());
    for dev in devices {
        let Some(name) = dev.get("name").and_then(Value::as_str) else {
            continue;
        };
        out.push(MicrophoneInfo {
            name: name.to_string(),
            label: dev
                .get("label")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            description: dev
                .get("description")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            selected: dev
                .get("selected")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    Ok(out)
}

fn non_empty_string(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_parses_real_superwhisper_json_shape() {
        let runner = Arc::new(MockDictationRunner::with_handler(|args| {
            assert_eq!(args, ["status"]);
            Ok(r#"{
                "ready": true,
                "phase": "idle",
                "last": {
                    "text": "Hello KDE 3.5",
                    "language": "en"
                }
            }"#
            .to_string())
        }));
        let client = SuperwhisperClient::with_runner(runner);
        let st = client.status().expect("status");
        assert!(st.ready);
        assert_eq!(st.phase, DictationPhase::Idle);
        assert_eq!(st.last_dictation.as_deref(), Some("Hello KDE 3.5"));
    }

    #[test]
    fn status_parses_recording_and_transcribing_phases() {
        for (phase_str, expected) in [
            ("recording", DictationPhase::Recording),
            ("transcribing", DictationPhase::Transcribing),
            ("processing", DictationPhase::Transcribing),
        ] {
            let phase_owned = phase_str.to_string();
            let runner = Arc::new(MockDictationRunner::with_handler(move |_| {
                Ok(serde_json::json!({
                    "ready": true,
                    "phase": phase_owned,
                    "last": null
                })
                .to_string())
            }));
            let client = SuperwhisperClient::with_runner(runner);
            let st = client.status().expect("status");
            assert_eq!(st.phase, expected);
            assert!(st.last_dictation.is_none());
        }
    }

    #[test]
    fn toggle_state_machine_transitions_idle_to_recording_to_idle() {
        let runner = Arc::new(MockDictationRunner::stateful(
            DictationPhase::Idle,
            Some("prev"),
        ));
        let client =
            SuperwhisperClient::with_runner(Arc::clone(&runner) as Arc<dyn DictationRunner>);

        let s1 = client.toggle().expect("idle -> recording");
        assert_eq!(s1.phase, DictationPhase::Recording);

        let s2 = client.toggle().expect("recording -> idle");
        assert_eq!(s2.phase, DictationPhase::Idle);

        assert_eq!(
            runner.calls(),
            vec![
                vec!["status".to_string()],
                vec!["start".to_string()],
                vec!["status".to_string()],
                vec!["stop".to_string()],
            ]
        );
    }

    #[test]
    fn toggle_rejects_when_transcribing() {
        let runner = Arc::new(MockDictationRunner::stateful(
            DictationPhase::Transcribing,
            None,
        ));
        let client = SuperwhisperClient::with_runner(runner);
        let err = client
            .toggle()
            .expect_err("must reject during transcribing");
        assert!(matches!(
            err,
            DictationError::BusyTranscribing(DictationPhase::Transcribing)
        ));
    }

    #[test]
    fn transcribe_file_and_read_last_parse_text() {
        let runner = Arc::new(MockDictationRunner::stateful(DictationPhase::Idle, None));
        let client =
            SuperwhisperClient::with_runner(Arc::clone(&runner) as Arc<dyn DictationRunner>);

        let transcribed = client
            .transcribe_file(Path::new("/tmp/sample.wav"))
            .expect("transcribe");
        assert_eq!(transcribed, "transcribed:/tmp/sample.wav");

        let last = client.read_last().expect("read_last");
        assert_eq!(last.as_deref(), Some("transcribed:/tmp/sample.wav"));
    }

    #[test]
    fn mode_language_tone_and_microphones_issue_expected_cli_args() {
        let runner = Arc::new(MockDictationRunner::stateful(DictationPhase::Idle, None));
        let client =
            SuperwhisperClient::with_runner(Arc::clone(&runner) as Arc<dyn DictationRunner>);

        client
            .set_mode(DictationMode::OfflineLite)
            .expect("set_mode");
        client.set_language("pt").expect("set_language");
        client.set_tone("formal").expect("set_tone");
        let mics = client.list_microphones().expect("list_microphones");

        assert_eq!(mics.len(), 1);
        assert_eq!(mics[0].name, "alsa_input.default");
        assert!(mics[0].selected);

        assert_eq!(
            runner.calls(),
            vec![
                vec![
                    "models".to_string(),
                    "select".to_string(),
                    "offline_lite".to_string(),
                ],
                vec![
                    "general".to_string(),
                    "set".to_string(),
                    "language".to_string(),
                    "\"pt\"".to_string(),
                ],
                vec![
                    "general".to_string(),
                    "set".to_string(),
                    "tone".to_string(),
                    "\"formal\"".to_string(),
                ],
                vec!["audio".to_string(), "show".to_string()],
            ]
        );
    }
}
