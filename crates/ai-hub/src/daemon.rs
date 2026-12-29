//! `ai-hub` daemon orchestration: provider routing, theme assistant, and MCP transport.

use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use tokio::{io::BufReader, sync::watch};
use tracing::info;

use crate::{
    mcp::{McpServer, ServiceDispatcher, UnixSocketDispatcher},
    providers::{ProviderKind, ProviderRouter},
    theme_gen::ThemeTomlAssistant,
};

/// Runtime configuration for [`AiHubDaemon`].
#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub socket_path: PathBuf,
    pub stdio: bool,
    pub default_provider: ProviderKind,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            socket_path: default_socket_path(),
            stdio: false,
            default_provider: ProviderKind::Ollama,
        }
    }
}

/// Resolves the canonical `ai-hub` Unix socket path (`$XDG_RUNTIME_DIR/krystal/ai-hub.sock`).
#[must_use]
pub fn default_socket_path() -> PathBuf {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        PathBuf::from(runtime_dir)
            .join("krystal")
            .join("ai-hub.sock")
    } else {
        PathBuf::from("/tmp/krystal-ai-hub.sock")
    }
}

/// Core `ai-hub` daemon combining LLM provider routing, `ThemeTomlAssistant`, and `McpServer`.
pub struct AiHubDaemon {
    config: DaemonConfig,
    providers: Arc<ProviderRouter>,
    theme_assistant: ThemeTomlAssistant,
    mcp: Arc<McpServer>,
}

impl AiHubDaemon {
    /// Builds a daemon wired to live desktop Unix sockets and default LLM providers.
    #[must_use]
    pub fn new(config: DaemonConfig) -> Self {
        let mut router = ProviderRouter::with_defaults();
        let _ = router.set_default(config.default_provider);
        let providers = Arc::new(router);
        let dispatcher: Arc<dyn ServiceDispatcher> = Arc::new(UnixSocketDispatcher::new());
        Self::with_components(config, dispatcher, providers)
    }

    /// Builds a daemon with custom dispatcher and provider router (useful for tests).
    #[must_use]
    pub fn with_components(
        config: DaemonConfig,
        dispatcher: Arc<dyn ServiceDispatcher>,
        providers: Arc<ProviderRouter>,
    ) -> Self {
        let mcp = Arc::new(McpServer::new(dispatcher, Arc::clone(&providers)));
        Self {
            config,
            providers,
            theme_assistant: ThemeTomlAssistant::new(),
            mcp,
        }
    }

    /// Returns a reference to the daemon's [`ProviderRouter`].
    #[must_use]
    pub fn providers(&self) -> &Arc<ProviderRouter> {
        &self.providers
    }

    /// Returns a reference to the daemon's [`ThemeTomlAssistant`].
    #[must_use]
    pub fn theme_assistant(&self) -> &ThemeTomlAssistant {
        &self.theme_assistant
    }

    /// Returns a reference to the daemon's [`McpServer`].
    #[must_use]
    pub fn mcp(&self) -> &Arc<McpServer> {
        &self.mcp
    }

    /// Runs the daemon until `shutdown` signals `true` (or stdin reaches EOF in `--stdio` mode).
    pub async fn run_until(&self, shutdown: watch::Receiver<bool>) -> Result<()> {
        if self.config.stdio {
            info!("starting ai-hub MCP server in stdio NDJSON mode");
            let stdin = BufReader::new(tokio::io::stdin());
            let stdout = tokio::io::stdout();
            self.mcp.serve_ndjson(stdin, stdout).await?;
            return Ok(());
        }

        info!(
            socket = %self.config.socket_path.display(),
            default_provider = %self.config.default_provider,
            "starting ai-hub daemon"
        );
        Arc::clone(&self.mcp)
            .serve_unix_socket(&self.config.socket_path, shutdown)
            .await
    }

    /// Runs the daemon until `Ctrl+C` (or EOF in `--stdio` mode).
    pub async fn run(self) -> Result<()> {
        let (tx, rx) = watch::channel(false);
        if !self.config.stdio {
            tokio::spawn(async move {
                if tokio::signal::ctrl_c().await.is_ok() {
                    let _ = tx.send(true);
                }
            });
        }
        self.run_until(rx).await
    }
}
