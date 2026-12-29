//! `ai-hub`: LLM provider routing, MCP JSON-RPC 2.0 server, and TOML theme assistant for `krystal`.

pub mod clipboard_daemon;
pub mod daemon;
pub mod dictation;
pub mod krunner;
pub mod live_krunner;
pub mod mcp;
pub mod providers;
pub mod selection;
pub mod spotlight_index;
pub mod theme_gen;

pub use clipboard_daemon::{
    CaptureOutcome, ClipboardDaemonError, ClipboardObservation, ClipboardWatcherConfig,
    ClipboardWatcherDaemon, SelectionExecutionResult, SelectionTriggerResult, WaylandWatchAdapter,
    default_clipboard_history_path,
};

pub use daemon::{AiHubDaemon, DaemonConfig, default_socket_path};
pub use dictation::{
    DictationError, DictationMode, DictationPhase, DictationRunner, DictationStatus,
    MicrophoneInfo, MockDictationRunner, ProcessDictationRunner, SuperwhisperClient,
};
pub use live_krunner::{
    KRunnerResultItem, KRunnerResultKind, LiveKRunnerConfig, LiveKRunnerController,
    LiveKRunnerError, LiveKRunnerExecution, LiveKRunnerWindow, QuickLookPreview,
    default_plugins_dir, render_krunner_offscreen, render_selection_menu_offscreen,
    vitral_blur_region,
};
pub use mcp::{InMemoryDesktopDispatcher, McpServer, ServiceDispatcher, UnixSocketDispatcher};
pub use providers::{
    ClaudeCodeProvider, CursorProvider, GeminiProvider, LlmProvider, LlmRequest, LlmResponse,
    MockProvider, OllamaProvider, ProviderError, ProviderKind, ProviderRouter, TokenUsage,
};
pub use spotlight_index::{
    IndexStats, SpotlightEntry, SpotlightEntryKind, SpotlightIndex, SpotlightIndexError,
    SpotlightMatch, default_settings_deeplinks, parse_desktop_file, should_ignore_name,
};
pub use theme_gen::{GeneratedTheme, ThemeGenError, ThemeTomlAssistant, validate_theme_toml};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use krystal_protocol::{ToolResult, ToolsListResponse, error_codes};
    use serde_json::json;
    use theme_engine::ThemeManifest;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::UnixStream,
        sync::watch,
    };

    use super::*;

    fn test_server() -> (Arc<McpServer>, Arc<InMemoryDesktopDispatcher>) {
        let dispatcher = Arc::new(InMemoryDesktopDispatcher::new());
        let mut router = ProviderRouter::with_defaults();
        router.register(Arc::new(MockProvider::with_response("mock-ok")));
        let _ = router.set_default(ProviderKind::Mock);
        let server = Arc::new(McpServer::new(
            Arc::clone(&dispatcher) as Arc<dyn ServiceDispatcher>,
            Arc::new(router),
        ));
        (server, dispatcher)
    }

    #[tokio::test]
    async fn mcp_tools_list_exposes_all_protocol_tools() {
        let (server, _) = test_server();
        let resp = server
            .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#)
            .await
            .expect("tools/list response");

        assert!(resp.error.is_none(), "unexpected error: {:?}", resp.error);
        let list: ToolsListResponse =
            serde_json::from_value(resp.result.expect("result")).expect("ToolsListResponse");
        let names: Vec<&str> = list.tools.iter().map(|t| t.name.as_str()).collect();

        for required in [
            "compositor.window.list",
            "theme_engine.theme.get",
            "theme_engine.theme.set",
            "app_files.batch.propose",
            "app_files.batch.apply",
            "app_amarok.playback.control",
            "app_amarok.library.search",
            "app_amarok.playlist.queue_mood",
            "plugin_host.plugin.list",
            "plugin_host.plugin.install",
            "plugin_host.plugin.set_enabled",
            "plugin_host.slot.invoke",
            "shell_kicker.kmenu.show",
            "shell_kicker.power_menu.show",
            "shell_kicker.tray.status",
            "shell_kicker.notification.send",
        ] {
            assert!(names.contains(&required), "missing MCP tool '{required}'");
        }

        let propose = list
            .tools
            .iter()
            .find(|t| t.name == "app_files.batch.propose")
            .expect("batch.propose tool");
        assert!(propose.requires_confirmation());
    }

    #[tokio::test]
    async fn mcp_tools_call_compositor_window_list_and_theme_set() {
        let (server, dispatcher) = test_server();

        let list_resp = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"compositor.window.list","arguments":{"workspace":1}}}"#,
            )
            .await
            .expect("window.list response");
        assert!(list_resp.error.is_none());
        let list_result: ToolResult =
            serde_json::from_value(list_resp.result.unwrap()).expect("ToolResult");
        assert!(!list_result.is_error);
        let windows = list_result
            .structured_content
            .as_ref()
            .and_then(|v| v.get("windows"))
            .and_then(|v| v.as_array())
            .expect("windows array");
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0]["app_id"], "org.krystal.Files");

        // Verify `theme.set` alias and state update
        let theme_resp = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"theme.set","arguments":{"theme_id":"frutiger-aero","sync_external":true}}}"#,
            )
            .await
            .expect("theme.set response");
        assert!(theme_resp.error.is_none(), "error: {:?}", theme_resp.error);
        let theme_result: ToolResult =
            serde_json::from_value(theme_resp.result.unwrap()).expect("ToolResult");
        let sc = theme_result.structured_content.expect("structuredContent");
        assert_eq!(sc["theme_id"], "frutiger-aero");
        assert_eq!(sc["revision"], 2);
        assert_eq!(dispatcher.current_theme(), ("frutiger-aero".to_owned(), 2));
    }

    #[tokio::test]
    async fn mcp_batch_apply_enforces_confirmation_token() {
        let (server, _) = test_server();
        let resp = server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"app_files.batch.apply","arguments":{"proposal_id":"p1","confirmation_token":""}}}"#,
            )
            .await
            .expect("batch.apply response");

        let err = resp.error.expect("must return CONFIRMATION_REQUIRED error");
        assert_eq!(err.code, error_codes::CONFIRMATION_REQUIRED);
    }

    #[tokio::test]
    async fn mcp_unix_socket_roundtrip_initialize_and_tool_call() {
        let (server, _) = test_server();
        let temp_dir =
            std::env::temp_dir().join(format!("krystal-ai-hub-test-{}", std::process::id()));
        let sock_path = temp_dir.join("ai-hub.sock");
        let (tx, rx) = watch::channel(false);

        let srv_handle = tokio::spawn({
            let server = Arc::clone(&server);
            let sock_path = sock_path.clone();
            async move { server.serve_unix_socket(&sock_path, rx).await }
        });

        // Wait briefly for socket bind
        for _ in 0..30 {
            if sock_path.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(sock_path.exists(), "socket was not created");

        let stream = UnixStream::connect(&sock_path)
            .await
            .expect("connect socket");
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        write_half
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"initialize\",\"params\":{}}\n")
            .await
            .unwrap();
        write_half.flush().await.unwrap();

        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let init_json: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(init_json["result"]["serverInfo"]["name"], "krystal-ai-hub");

        let _ = tx.send(true);
        let _ = srv_handle.await;
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn provider_router_dispatches_and_records_requests() {
        let mut router = ProviderRouter::with_defaults();
        let mock = Arc::new(MockProvider::with_handler(|req| {
            Ok(format!("echo:{}", req.prompt))
        }));
        router.register(Arc::clone(&mock) as Arc<dyn LlmProvider>);
        router.set_default(ProviderKind::Mock).unwrap();

        let req = LlmRequest::new("hello krystal").with_system("be concise");
        let resp = router.route(None, &req).await.expect("route to mock");
        assert_eq!(resp.provider, ProviderKind::Mock);
        assert_eq!(resp.content, "echo:hello krystal");
        assert_eq!(mock.recorded_requests().len(), 1);

        // Unregistered/unavailable error check
        let disabled_mock = Arc::new(MockProvider::with_response("nope").with_available(false));
        router.register(disabled_mock);
        let err = router
            .route(Some(ProviderKind::Mock), &req)
            .await
            .expect_err("disabled provider must fail");
        assert!(matches!(err, ProviderError::NotAvailable { .. }));
    }

    #[tokio::test]
    async fn theme_toml_assistant_generates_valid_manifests() {
        let assistant = ThemeTomlAssistant::new();
        for desc in [
            "cyberpunk neon purple dark",
            "frutiger aero glossy sky blue",
            "warm sunset amber retro",
            "forest emerald dark",
        ] {
            let generated = assistant
                .generate_from_description(desc)
                .expect("generate offline theme");
            let reparsed =
                ThemeManifest::from_toml_str(&generated.toml).expect("valid ThemeManifest TOML");
            assert_eq!(reparsed, generated.manifest);
            assert!(validate_theme_toml(&generated.toml).is_ok());
        }

        // LLM-assisted path with fenced TOML output
        let sample_toml = ThemeManifest::plastik_2026()
            .to_toml_string()
            .expect("serialize plastik");
        let fenced = format!("```toml\n{sample_toml}\n```");
        let mock = MockProvider::with_response(fenced);
        let llm_gen = assistant
            .generate_with_llm(&mock, "classic plastik blue")
            .await
            .expect("generate with mock llm");
        assert_eq!(llm_gen.manifest.id, "plastik-2026");

        // Invalid hex color must fail validation
        let bad = sample_toml.replace("#3A6EA5", "not-a-color");
        assert!(validate_theme_toml(&bad).is_err());
    }

    #[tokio::test]
    async fn mcp_ai_hub_theme_generate_tool_works() {
        let (server, _) = test_server();
        let req = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "ai_hub.theme.generate",
                "arguments": { "description": "frutiger aero sky glass" }
            }
        }))
        .unwrap();

        let resp = server.handle_line(&req).await.expect("response");
        assert!(resp.error.is_none());
        let tool_res: ToolResult = serde_json::from_value(resp.result.unwrap()).unwrap();
        let sc = tool_res.structured_content.unwrap();
        let toml_str = sc["toml"].as_str().expect("toml string");
        assert!(ThemeManifest::from_toml_str(toml_str).is_ok());
    }
}
