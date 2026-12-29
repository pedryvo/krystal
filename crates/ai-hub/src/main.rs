//! `ai-hub` binary entrypoint: runs the `kde35-rs` AI & MCP daemon.

use std::path::PathBuf;

use ai_hub::{AiHubDaemon, DaemonConfig, ProviderKind, default_socket_path};
use anyhow::Result;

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
            _ => {}
        }
    }

    AiHubDaemon::new(config).run().await
}
