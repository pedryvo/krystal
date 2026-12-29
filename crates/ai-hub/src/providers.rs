//! Pluggable LLM provider adapters and routing for `ai-hub`.

use std::{
    collections::HashMap,
    fmt,
    future::Future,
    path::Path,
    pin::Pin,
    str::FromStr,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::json;
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    process::Command,
    time::timeout,
};

/// Boxed `Send` future alias used for dyn-compatible async provider dispatch.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Supported LLM provider backends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    ClaudeCode,
    Gemini,
    Cursor,
    Ollama,
    Mock,
}

impl ProviderKind {
    /// Canonical lowercase identifier for this provider.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude_code",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
            Self::Ollama => "ollama",
            Self::Mock => "mock",
        }
    }
}

impl fmt::Display for ProviderKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProviderKind {
    type Err = ProviderError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude_code" | "claude-code" => Ok(Self::ClaudeCode),
            "gemini" => Ok(Self::Gemini),
            "cursor" | "cursor_agent" | "cursor-agent" => Ok(Self::Cursor),
            "ollama" => Ok(Self::Ollama),
            "mock" | "offline" => Ok(Self::Mock),
            other => Err(ProviderError::UnknownProvider(other.to_owned())),
        }
    }
}

/// Request payload sent to an [`LlmProvider`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlmRequest {
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub json_mode: bool,
}

impl LlmRequest {
    /// Creates a new [`LlmRequest`] with the given user prompt.
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            system: None,
            model: None,
            temperature: None,
            max_tokens: None,
            json_mode: false,
        }
    }

    /// Attaches a system instruction to the request.
    #[must_use]
    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }

    /// Overrides the target model for the request.
    #[must_use]
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Builds a combined prompt string when a CLI adapter lacks a dedicated system flag.
    #[must_use]
    pub fn combined_prompt(&self) -> String {
        match &self.system {
            Some(sys) if !sys.trim().is_empty() => format!("{sys}\n\n{}", self.prompt),
            _ => self.prompt.clone(),
        }
    }
}

/// Optional token accounting returned by a provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

/// Normalized completion response returned by an [`LlmProvider`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmResponse {
    pub provider: ProviderKind,
    pub model: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TokenUsage>,
}

/// Errors produced by LLM provider adapters and routing.
#[derive(Debug, Error)]
pub enum ProviderError {
    #[error("unknown provider '{0}'")]
    UnknownProvider(String),

    #[error("provider '{0}' is not registered")]
    NotRegistered(ProviderKind),

    #[error("provider '{provider}' is unavailable: {reason}")]
    NotAvailable {
        provider: ProviderKind,
        reason: String,
    },

    #[error("provider '{provider}' CLI exited with {code:?}: {stderr}")]
    CommandFailed {
        provider: ProviderKind,
        code: Option<i32>,
        stderr: String,
    },

    #[error("provider '{provider}' HTTP error: {message}")]
    HttpError {
        provider: ProviderKind,
        message: String,
    },

    #[error("provider '{provider}' returned invalid response: {message}")]
    InvalidResponse {
        provider: ProviderKind,
        message: String,
    },

    #[error("provider '{0}' timed out")]
    Timeout(ProviderKind),

    #[error("provider I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Async LLM completion trait implemented by all provider adapters.
pub trait LlmProvider: Send + Sync {
    /// Returns the provider kind identifier.
    fn kind(&self) -> ProviderKind;

    /// Returns a human-readable adapter name.
    fn name(&self) -> &str;

    /// Checks whether the backing CLI binary or local endpoint is configured/reachable.
    fn is_available(&self) -> bool;

    /// Executes a completion request against this provider.
    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>>;
}

/// Checks whether a command binary exists in `PATH` or as an explicit filesystem path.
fn binary_exists(bin: &str) -> bool {
    let path = Path::new(bin);
    if path.is_absolute() || bin.contains(std::path::MAIN_SEPARATOR) {
        return path.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

async fn run_cli_command(
    provider: ProviderKind,
    binary: &str,
    args: &[String],
    timeout_dur: Duration,
) -> Result<String, ProviderError> {
    if !binary_exists(binary) {
        return Err(ProviderError::NotAvailable {
            provider,
            reason: format!("binary '{binary}' not found in PATH"),
        });
    }

    let mut cmd = Command::new(binary);
    cmd.args(args);

    let output = timeout(timeout_dur, cmd.output())
        .await
        .map_err(|_| ProviderError::Timeout(provider))??;

    if !output.status.success() {
        return Err(ProviderError::CommandFailed {
            provider,
            code: output.status.code(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Adapter for Anthropic's `claude` CLI (Claude Code).
#[derive(Debug, Clone)]
pub struct ClaudeCodeProvider {
    pub binary: String,
    pub default_model: String,
    pub timeout: Duration,
}

impl Default for ClaudeCodeProvider {
    fn default() -> Self {
        Self {
            binary: "claude".to_owned(),
            default_model: "claude-sonnet-4-20250514".to_owned(),
            timeout: Duration::from_secs(60),
        }
    }
}

impl LlmProvider for ClaudeCodeProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::ClaudeCode
    }

    fn name(&self) -> &str {
        "Claude Code CLI"
    }

    fn is_available(&self) -> bool {
        binary_exists(&self.binary)
    }

    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            let model = req
                .model
                .as_deref()
                .unwrap_or(&self.default_model)
                .to_owned();
            let mut args = vec![
                "-p".to_owned(),
                req.combined_prompt(),
                "--output-format".to_owned(),
                "json".to_owned(),
                "--model".to_owned(),
                model.clone(),
            ];
            if let Some(sys) = &req.system {
                args.push("--system-prompt".to_owned());
                args.push(sys.clone());
            }

            let stdout =
                run_cli_command(ProviderKind::ClaudeCode, &self.binary, &args, self.timeout)
                    .await?;

            // Claude `--output-format json` returns `{ "result": "...", ... }`, fallback to raw text.
            let content = if let Ok(val) = serde_json::from_str::<serde_json::Value>(&stdout) {
                val.get("result")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .unwrap_or(stdout)
            } else {
                stdout
            };

            Ok(LlmResponse {
                provider: ProviderKind::ClaudeCode,
                model,
                content,
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        })
    }
}

/// Adapter for Google's `gemini` CLI.
#[derive(Debug, Clone)]
pub struct GeminiProvider {
    pub binary: String,
    pub default_model: String,
    pub timeout: Duration,
}

impl Default for GeminiProvider {
    fn default() -> Self {
        Self {
            binary: "gemini".to_owned(),
            default_model: "gemini-2.5-pro".to_owned(),
            timeout: Duration::from_secs(60),
        }
    }
}

impl LlmProvider for GeminiProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gemini
    }

    fn name(&self) -> &str {
        "Gemini CLI"
    }

    fn is_available(&self) -> bool {
        binary_exists(&self.binary)
    }

    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            let model = req
                .model
                .as_deref()
                .unwrap_or(&self.default_model)
                .to_owned();
            let args = vec![
                "-p".to_owned(),
                req.combined_prompt(),
                "-m".to_owned(),
                model.clone(),
            ];
            let content =
                run_cli_command(ProviderKind::Gemini, &self.binary, &args, self.timeout).await?;

            Ok(LlmResponse {
                provider: ProviderKind::Gemini,
                model,
                content,
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        })
    }
}

/// Adapter for Cursor's CLI (`cursor-agent` / `cursor`).
#[derive(Debug, Clone)]
pub struct CursorProvider {
    pub binary: String,
    pub default_model: String,
    pub timeout: Duration,
}

impl Default for CursorProvider {
    fn default() -> Self {
        Self {
            binary: "cursor-agent".to_owned(),
            default_model: "auto".to_owned(),
            timeout: Duration::from_secs(60),
        }
    }
}

impl LlmProvider for CursorProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Cursor
    }

    fn name(&self) -> &str {
        "Cursor Agent CLI"
    }

    fn is_available(&self) -> bool {
        binary_exists(&self.binary) || binary_exists("cursor")
    }

    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            let bin = if binary_exists(&self.binary) {
                self.binary.as_str()
            } else {
                "cursor"
            };
            let model = req
                .model
                .as_deref()
                .unwrap_or(&self.default_model)
                .to_owned();
            let args = vec![
                "-p".to_owned(),
                req.combined_prompt(),
                "--model".to_owned(),
                model.clone(),
            ];
            let content = run_cli_command(ProviderKind::Cursor, bin, &args, self.timeout).await?;

            Ok(LlmResponse {
                provider: ProviderKind::Cursor,
                model,
                content,
                finish_reason: Some("stop".to_owned()),
                usage: None,
            })
        })
    }
}

/// Adapter for local Ollama HTTP (`/api/generate`) with CLI fallback (`ollama run`).
#[derive(Debug, Clone)]
pub struct OllamaProvider {
    /// Host:port for the local Ollama HTTP daemon (default: `127.0.0.1:11434`).
    pub host_port: String,
    pub binary: String,
    pub default_model: String,
    pub timeout: Duration,
}

impl Default for OllamaProvider {
    fn default() -> Self {
        Self {
            host_port: "127.0.0.1:11434".to_owned(),
            binary: "ollama".to_owned(),
            default_model: "qwen2.5-coder:7b".to_owned(),
            timeout: Duration::from_secs(60),
        }
    }
}

impl OllamaProvider {
    async fn complete_http(
        &self,
        req: &LlmRequest,
        model: &str,
    ) -> Result<LlmResponse, ProviderError> {
        let mut body = json!({
            "model": model,
            "prompt": req.prompt,
            "stream": false,
        });
        if let Some(sys) = &req.system {
            body["system"] = json!(sys);
        }
        if req.json_mode {
            body["format"] = json!("json");
        }
        if let Some(temp) = req.temperature {
            body["options"] = json!({ "temperature": temp });
        }

        let payload = serde_json::to_vec(&body).map_err(|e| ProviderError::InvalidResponse {
            provider: ProviderKind::Ollama,
            message: e.to_string(),
        })?;

        let http_req = format!(
            "POST /api/generate HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.host_port,
            payload.len()
        );

        let mut stream = timeout(self.timeout, TcpStream::connect(&self.host_port))
            .await
            .map_err(|_| ProviderError::Timeout(ProviderKind::Ollama))?
            .map_err(|e| ProviderError::HttpError {
                provider: ProviderKind::Ollama,
                message: e.to_string(),
            })?;

        stream.write_all(http_req.as_bytes()).await?;
        stream.write_all(&payload).await?;
        stream.flush().await?;

        let mut raw = Vec::new();
        timeout(self.timeout, stream.read_to_end(&mut raw))
            .await
            .map_err(|_| ProviderError::Timeout(ProviderKind::Ollama))??;

        let raw_str = String::from_utf8_lossy(&raw);
        let Some((headers, body_str)) = raw_str.split_once("\r\n\r\n") else {
            return Err(ProviderError::InvalidResponse {
                provider: ProviderKind::Ollama,
                message: "malformed HTTP response from Ollama".to_owned(),
            });
        };

        let status_line = headers.lines().next().unwrap_or_default();
        if !status_line.contains(" 200 ") {
            return Err(ProviderError::HttpError {
                provider: ProviderKind::Ollama,
                message: format!("HTTP status '{status_line}': {body_str}"),
            });
        }

        let parsed: serde_json::Value =
            serde_json::from_str(body_str.trim()).map_err(|e| ProviderError::InvalidResponse {
                provider: ProviderKind::Ollama,
                message: e.to_string(),
            })?;

        let content = parsed
            .get("response")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ProviderError::InvalidResponse {
                provider: ProviderKind::Ollama,
                message: "missing 'response' field in Ollama JSON".to_owned(),
            })?
            .to_owned();

        let prompt_tokens = parsed
            .get("prompt_eval_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let completion_tokens = parsed
            .get("eval_count")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;

        Ok(LlmResponse {
            provider: ProviderKind::Ollama,
            model: model.to_owned(),
            content,
            finish_reason: Some("stop".to_owned()),
            usage: Some(TokenUsage {
                prompt_tokens,
                completion_tokens,
            }),
        })
    }
}

impl LlmProvider for OllamaProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Ollama
    }

    fn name(&self) -> &str {
        "Ollama Local"
    }

    fn is_available(&self) -> bool {
        !self.host_port.is_empty() || binary_exists(&self.binary)
    }

    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            let model = req
                .model
                .as_deref()
                .unwrap_or(&self.default_model)
                .to_owned();

            match self.complete_http(req, &model).await {
                Ok(resp) => Ok(resp),
                Err(http_err) if binary_exists(&self.binary) => {
                    let args = vec!["run".to_owned(), model.clone(), req.combined_prompt()];
                    let content =
                        run_cli_command(ProviderKind::Ollama, &self.binary, &args, self.timeout)
                            .await
                            .map_err(|_| http_err)?;
                    Ok(LlmResponse {
                        provider: ProviderKind::Ollama,
                        model,
                        content,
                        finish_reason: Some("stop".to_owned()),
                        usage: None,
                    })
                }
                Err(err) => Err(err),
            }
        })
    }
}

type MockResponder = Arc<dyn Fn(&LlmRequest) -> Result<String, ProviderError> + Send + Sync>;

/// Offline mock provider for deterministic unit and integration testing.
#[derive(Clone)]
pub struct MockProvider {
    available: bool,
    model: String,
    responder: MockResponder,
    recorded: Arc<Mutex<Vec<LlmRequest>>>,
}

impl fmt::Debug for MockProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockProvider")
            .field("available", &self.available)
            .field("model", &self.model)
            .finish_non_exhaustive()
    }
}

impl MockProvider {
    /// Creates a [`MockProvider`] returning a fixed response string.
    pub fn with_response(response: impl Into<String>) -> Self {
        let resp = response.into();
        Self {
            available: true,
            model: "mock-offline-v1".to_owned(),
            responder: Arc::new(move |_| Ok(resp.clone())),
            recorded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Creates a [`MockProvider`] with a custom responder closure.
    pub fn with_handler<F>(handler: F) -> Self
    where
        F: Fn(&LlmRequest) -> Result<String, ProviderError> + Send + Sync + 'static,
    {
        Self {
            available: true,
            model: "mock-offline-v1".to_owned(),
            responder: Arc::new(handler),
            recorded: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Sets availability flag for testing fallback routing.
    #[must_use]
    pub fn with_available(mut self, available: bool) -> Self {
        self.available = available;
        self
    }

    /// Returns all requests received by this mock provider.
    #[must_use]
    pub fn recorded_requests(&self) -> Vec<LlmRequest> {
        self.recorded.lock().expect("mock mutex poisoned").clone()
    }
}

impl LlmProvider for MockProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn name(&self) -> &str {
        "Offline Mock Provider"
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn complete<'a>(
        &'a self,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            if !self.available {
                return Err(ProviderError::NotAvailable {
                    provider: ProviderKind::Mock,
                    reason: "mock provider disabled".to_owned(),
                });
            }
            self.recorded
                .lock()
                .expect("mock mutex poisoned")
                .push(req.clone());
            let content = (self.responder)(req)?;
            let model = req.model.clone().unwrap_or_else(|| self.model.clone());
            Ok(LlmResponse {
                provider: ProviderKind::Mock,
                model,
                content,
                finish_reason: Some("stop".to_owned()),
                usage: Some(TokenUsage {
                    prompt_tokens: req.prompt.split_whitespace().count() as u32,
                    completion_tokens: 16,
                }),
            })
        })
    }
}

/// Routes completion requests across registered [`LlmProvider`] backends.
#[derive(Clone)]
pub struct ProviderRouter {
    providers: HashMap<ProviderKind, Arc<dyn LlmProvider>>,
    default_provider: ProviderKind,
}

impl Default for ProviderRouter {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl ProviderRouter {
    /// Creates an empty router with the given default [`ProviderKind`].
    #[must_use]
    pub fn new(default_provider: ProviderKind) -> Self {
        Self {
            providers: HashMap::new(),
            default_provider,
        }
    }

    /// Creates a router pre-populated with Claude Code, Gemini, Cursor, and Ollama adapters.
    #[must_use]
    pub fn with_defaults() -> Self {
        let mut router = Self::new(ProviderKind::Ollama);
        router.register(Arc::new(ClaudeCodeProvider::default()));
        router.register(Arc::new(GeminiProvider::default()));
        router.register(Arc::new(CursorProvider::default()));
        router.register(Arc::new(OllamaProvider::default()));
        router
    }

    /// Registers or replaces a provider adapter.
    pub fn register(&mut self, provider: Arc<dyn LlmProvider>) {
        self.providers.insert(provider.kind(), provider);
    }

    /// Returns the configured default provider kind.
    #[must_use]
    pub const fn default_provider(&self) -> ProviderKind {
        self.default_provider
    }

    /// Updates the default provider kind if registered.
    pub fn set_default(&mut self, kind: ProviderKind) -> Result<(), ProviderError> {
        if !self.providers.contains_key(&kind) {
            return Err(ProviderError::NotRegistered(kind));
        }
        self.default_provider = kind;
        Ok(())
    }

    /// Looks up a registered provider by kind.
    #[must_use]
    pub fn get(&self, kind: ProviderKind) -> Option<Arc<dyn LlmProvider>> {
        self.providers.get(&kind).cloned()
    }

    /// Lists all registered provider kinds that currently report `is_available() == true`.
    #[must_use]
    pub fn available_providers(&self) -> Vec<ProviderKind> {
        self.providers
            .iter()
            .filter_map(|(kind, p)| p.is_available().then_some(*kind))
            .collect()
    }

    /// Dispatches a completion request to `preferred` (or the default provider).
    pub fn route<'a>(
        &'a self,
        preferred: Option<ProviderKind>,
        req: &'a LlmRequest,
    ) -> BoxFuture<'a, Result<LlmResponse, ProviderError>> {
        Box::pin(async move {
            let target = preferred.unwrap_or(self.default_provider);
            let provider = self
                .providers
                .get(&target)
                .ok_or(ProviderError::NotRegistered(target))?;
            if !provider.is_available() {
                return Err(ProviderError::NotAvailable {
                    provider: target,
                    reason: format!("{} is not available", provider.name()),
                });
            }
            provider.complete(req).await
        })
    }
}
