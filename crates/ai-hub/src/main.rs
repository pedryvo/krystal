//! `ai-hub` binary entrypoint: runs the `kde35-rs` AI & MCP daemon.

use std::path::PathBuf;

use ai_hub::{
    AiHubDaemon, DaemonConfig, LiveKRunnerConfig, LiveKRunnerController, ProviderKind,
    default_plugins_dir, default_socket_path,
};
use anyhow::Result;
use theme_engine::ThemeManifest;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .init();

    let mut config = DaemonConfig {
        socket_path: default_socket_path(),
        ..DaemonConfig::default()
    };
    let mut krunner_query: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--stdio" => config.stdio = true,
            "--socket" => {
                if let Some(val) = args.next() {
                    config.socket_path = PathBuf::from(val);
                }
            }
            "--provider" => {
                if let Some(val) = args.next() {
                    config.default_provider = val.parse::<ProviderKind>()?;
                }
            }
            "--krunner" => {
                krunner_query = Some(args.next().unwrap_or_default());
            }
            _ => {}
        }
    }

    if let Some(query) = krunner_query {
        let mut controller = LiveKRunnerController::with_live_unix_sockets(
            ThemeManifest::plastik_2026(),
            LiveKRunnerConfig {
                plugins_dir: default_plugins_dir(),
                ..LiveKRunnerConfig::default()
            },
        );
        if !query.trim().is_empty() {
            let results = controller.update_query(query).await?;
            println!("{}", serde_json::to_string_pretty(results)?);
        }
        return Ok(());
    }

    AiHubDaemon::new(config).run().await
}
