//! Declarative plugin host for krystal: plugin.toml loader, sandboxed JSON-RPC/WASM/D-Bus runtimes.

pub mod bridge;
pub mod error;
pub mod manifest;
pub mod rpc;
pub mod runtime;
pub mod sandbox;
pub mod widget;

pub use bridge::{BridgedWidget, BridgedWidgetKind, WidgetBridge};
pub use error::PluginError;
pub use manifest::{
    FilesystemPermission, PluginExtension, PluginManifest, PluginMetadata, PluginPermissions,
    PluginRuntime, PluginSlot,
};
pub use rpc::{PluginRpcError, PluginRpcRequest, PluginRpcResponse, RpcId};
pub use runtime::{PluginRegistry, PluginStatus, ProcessPluginHost, RegisteredPlugin};
pub use sandbox::PluginSandboxPolicy;
pub use widget::{SemanticIconSize, SemanticSpacing, WidgetNode};

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn plugin_manifest_toml_parsing_and_round_trip() {
        let raw = r#"
[plugin]
id = "org.krystal.weather"
name = "Weather Applet"
version = "0.1.0"
icon = "weather-clear"
description = "Displays local weather in Kicker"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./bin/weather-applet"

[permissions]
network = true
filesystem = ["/tmp/weather-cache"]
ipc = false
"#;

        let manifest = PluginManifest::from_toml_str(raw).expect("parse plugin.toml");
        assert_eq!(manifest.plugin.id, "org.krystal.weather");
        assert_eq!(manifest.extension.slot, PluginSlot::KickerApplet);
        assert_eq!(manifest.extension.runtime, PluginRuntime::Process);
        assert!(manifest.permissions.network);
        assert_eq!(
            manifest.permissions.filesystem,
            FilesystemPermission::Paths(vec!["/tmp/weather-cache".to_string()])
        );
        assert!(!manifest.permissions.ipc);

        let serialized = manifest.to_toml_string().expect("serialize plugin.toml");
        let reparsed = PluginManifest::from_toml_str(&serialized).expect("reparse plugin.toml");
        assert_eq!(manifest, reparsed);
    }

    #[test]
    fn plugin_manifest_slots_and_runtimes() {
        let cases = [
            (
                "krunner_provider",
                "wasm",
                PluginSlot::KRunnerProvider,
                PluginRuntime::Wasm,
            ),
            (
                "files_action",
                "dbus",
                PluginSlot::FilesAction,
                PluginRuntime::Dbus,
            ),
            (
                "amarok_panel",
                "process",
                PluginSlot::AmarokPanel,
                PluginRuntime::Process,
            ),
            (
                "ai_tool",
                "process",
                PluginSlot::AiTool,
                PluginRuntime::Process,
            ),
        ];

        for (slot_str, runtime_str, expected_slot, expected_runtime) in cases {
            let raw = format!(
                r#"
[plugin]
id = "org.krystal.test"
name = "Test"
version = "0.1.0"
icon = "system-run"
description = "Test plugin"

[extension]
slot = "{slot_str}"
runtime = "{runtime_str}"
entrypoint = "plugin.wasm"
"#
            );

            let parsed = PluginManifest::from_toml_str(&raw).expect("parse slot/runtime");
            assert_eq!(parsed.extension.slot, expected_slot);
            assert_eq!(parsed.extension.runtime, expected_runtime);
            assert_eq!(
                parsed.permissions.filesystem,
                FilesystemPermission::Enabled(false)
            );
        }
    }

    #[test]
    fn widget_node_json_serialization_round_trip() {
        let tree = WidgetNode::Column {
            spacing: SemanticSpacing::Normal,
            children: vec![
                WidgetNode::Row {
                    spacing: SemanticSpacing::Compact,
                    children: vec![
                        WidgetNode::Icon {
                            name: "audio-x-generic".to_string(),
                            size: SemanticIconSize::Medium,
                        },
                        WidgetNode::Label {
                            text: "Now Playing".to_string(),
                            muted: false,
                            monospace: false,
                        },
                        WidgetNode::Spacer { flex: 1 },
                        WidgetNode::Tooltip {
                            text: "Pause playback".to_string(),
                            child: Box::new(WidgetNode::Button {
                                id: "toggle-play".to_string(),
                                label: "Pause".to_string(),
                                enabled: true,
                                primary: true,
                            }),
                        },
                    ],
                },
                WidgetNode::ProgressBar {
                    value: 0.42,
                    label: Some("01:45 / 04:10".to_string()),
                },
            ],
        };

        let json_str = serde_json::to_string_pretty(&tree).expect("serialize WidgetNode");
        let parsed: WidgetNode = serde_json::from_str(&json_str).expect("deserialize WidgetNode");
        assert_eq!(tree, parsed);
    }

    #[test]
    fn rpc_request_and_response_json_round_trip() {
        let req = PluginRpcRequest::new(
            RpcId::Number(1),
            "render_widget",
            json!({ "width": 240, "height": 48 }),
        );
        let req_json = serde_json::to_string(&req).expect("serialize request");
        let parsed_req: PluginRpcRequest =
            serde_json::from_str(&req_json).expect("deserialize request");
        assert_eq!(req, parsed_req);

        let ok_resp = PluginRpcResponse::ok(
            RpcId::Number(1),
            json!({ "type": "label", "text": "Ready" }),
        );
        let ok_json = serde_json::to_string(&ok_resp).expect("serialize ok response");
        let parsed_ok: PluginRpcResponse =
            serde_json::from_str(&ok_json).expect("deserialize ok response");
        assert_eq!(ok_resp, parsed_ok);

        let err_resp = PluginRpcResponse::err(
            RpcId::String("req-2".to_string()),
            -32601,
            "Method not found",
        );
        let err_json = serde_json::to_string(&err_resp).expect("serialize err response");
        let parsed_err: PluginRpcResponse =
            serde_json::from_str(&err_json).expect("deserialize err response");
        assert_eq!(err_resp, parsed_err);
    }

    struct TempPluginDir {
        path: std::path::PathBuf,
    }

    impl TempPluginDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "krystal-plugin-host-{prefix}-{}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self { path: dir }
        }

        fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempPluginDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn write_executable_script(path: &std::path::Path, content: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, content).expect("write script");
        let mut perms = std::fs::metadata(path).expect("stat script").permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).expect("chmod script");
    }

    #[test]
    fn registry_scans_and_validates_manifests_from_temp_dir() {
        let root = TempPluginDir::new("registry");
        let p1 = root.path().join("weather");
        let p2 = root.path().join("sysmon");
        std::fs::create_dir_all(&p1).expect("mkdir p1");
        std::fs::create_dir_all(&p2).expect("mkdir p2");

        std::fs::write(
            p1.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.weather"
name = "Weather"
version = "0.1.0"
icon = "weather-clear"
description = "Weather applet"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./run.sh"

[permissions]
network = true
filesystem = ["/tmp/weather"]
ipc = false
"#,
        )
        .expect("write weather plugin.toml");

        std::fs::write(
            p2.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.sysmon"
name = "SysMon"
version = "0.2.0"
icon = "utilities-system-monitor"
description = "CPU/RAM monitor"

[extension]
slot = "amarok_panel"
runtime = "process"
entrypoint = "./sysmon.sh"

[permissions]
network = false
filesystem = false
ipc = true
"#,
        )
        .expect("write sysmon plugin.toml");

        let registry = PluginRegistry::load_from_dir(root.path()).expect("load registry");
        assert_eq!(registry.len(), 2);
        let weather = registry.get("org.krystal.weather").expect("weather plugin");
        assert!(weather.manifest.permissions.network);
        assert!(!weather.manifest.permissions.ipc);
        assert_eq!(registry.list_by_slot(PluginSlot::AmarokPanel).len(), 1);
        assert_eq!(
            registry
                .resolve_entrypoint("org.krystal.weather")
                .expect("entrypoint"),
            p1.join("./run.sh")
        );
    }

    #[test]
    fn registry_rejects_invalid_permissions_empty_path() {
        let root = TempPluginDir::new("invalid-perm");
        let p1 = root.path().join("bad");
        std::fs::create_dir_all(&p1).expect("mkdir bad");
        std::fs::write(
            p1.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.bad"
name = "Bad"
version = "0.1.0"
icon = "dialog-error"
description = "Bad fs permission"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./run.sh"

[permissions]
filesystem = [""]
"#,
        )
        .expect("write bad plugin.toml");

        let err = PluginRegistry::load_from_dir(root.path()).expect_err("should reject empty path");
        assert!(matches!(err, PluginError::InvalidConfig(_)));
    }

    #[tokio::test]
    async fn process_host_spawns_sh_rpc_and_bridges_widget_tree() {
        let root = TempPluginDir::new("rpc-bridge");
        let plugin_dir = root.path().join("hello-applet");
        std::fs::create_dir_all(&plugin_dir).expect("mkdir hello-applet");

        let script_path = plugin_dir.join("applet.sh");
        write_executable_script(
            &script_path,
            r#"#!/bin/sh
while IFS= read -r line; do
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"type":"column","spacing":"normal","children":[{"type":"row","spacing":"compact","children":[{"type":"icon","name":"weather-clear","size":"small"},{"type":"label","text":"22C","muted":false,"monospace":false},{"type":"spacer","flex":1},{"type":"tooltip","text":"Refresh weather","child":{"type":"button","id":"refresh","label":"Sync","enabled":true,"primary":true}}]},{"type":"progress_bar","value":0.75,"label":"Humidity"}]}}'
done
"#,
        );

        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.hello"
name = "Hello Applet"
version = "0.1.0"
icon = "weather-clear"
description = "Test sh RPC applet"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./applet.sh"

[permissions]
network = false
filesystem = false
ipc = false
"#,
        )
        .expect("write plugin.toml");

        let registry = PluginRegistry::load_from_dir(root.path()).expect("load registry");
        let plugin = registry.get("org.krystal.hello").expect("registered");

        let mut host = ProcessPluginHost::new();
        host.spawn(plugin).expect("spawn sh plugin");
        assert_eq!(
            host.status("org.krystal.hello"),
            Some(PluginStatus::Running)
        );

        let widget_tree = host
            .render_widget("org.krystal.hello", json!({ "width": 320, "height": 80 }))
            .await
            .expect("render_widget RPC");

        let manifest = theme_engine::ThemeManifest::plastik_2026();
        let bridge_1x =
            WidgetBridge::new(&manifest, theme_engine::RenderContext::new(1.0, 1920, 1080));
        let bridged_1x = bridge_1x.layout(
            &widget_tree,
            theme_engine::RenderRect {
                x: 0,
                y: 0,
                width: 320,
                height: 80,
            },
        );
        assert_eq!(bridged_1x.len(), 4);

        let semantic_1x = bridge_1x.to_semantic_widgets(
            &widget_tree,
            theme_engine::RenderRect {
                x: 0,
                y: 0,
                width: 320,
                height: 80,
            },
        );
        assert_eq!(semantic_1x.len(), 3);
        assert!(matches!(
            &semantic_1x[0].0,
            theme_engine::SemanticWidget::Label { text, muted: false } if text == "22C"
        ));
        assert!(matches!(
            &semantic_1x[1].0,
            theme_engine::SemanticWidget::Button { label, .. } if label == "Sync"
        ));
        assert!(matches!(
            &semantic_1x[2].0,
            theme_engine::SemanticWidget::ProgressBar { progress } if (*progress - 0.75).abs() < f32::EPSILON
        ));
        assert_eq!(bridged_1x[2].tooltip.as_deref(), Some("Refresh weather"));
        assert_eq!(bridged_1x[2].action_id.as_deref(), Some("refresh"));

        // Verify HiDPI scale_factor = 2.0 doubles icon & spacing metrics.
        let bridge_2x =
            WidgetBridge::new(&manifest, theme_engine::RenderContext::new(2.0, 3840, 2160));
        assert_eq!(bridge_2x.icon_size_px(SemanticIconSize::Small), 32);
        assert_eq!(
            bridge_2x.spacing_px(SemanticSpacing::Normal),
            bridge_1x.spacing_px(SemanticSpacing::Normal) * 2
        );

        host.stop("org.krystal.hello").await.expect("stop plugin");
        assert_eq!(
            host.status("org.krystal.hello"),
            Some(PluginStatus::Stopped)
        );
    }

    #[tokio::test]
    async fn process_host_isolates_sigkill_mid_flight_without_panic() {
        let root = TempPluginDir::new("crash-isolation");
        let plugin_dir = root.path().join("crasher");
        std::fs::create_dir_all(&plugin_dir).expect("mkdir crasher");

        let script_path = plugin_dir.join("crasher.sh");
        write_executable_script(
            &script_path,
            r#"#!/bin/sh
IFS= read -r line
exec sleep 10
"#,
        );

        std::fs::write(
            plugin_dir.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.crasher"
name = "Crasher"
version = "0.1.0"
icon = "dialog-warning"
description = "Simulates SIGKILL crash mid-flight"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./crasher.sh"
"#,
        )
        .expect("write crasher plugin.toml");

        let registry = PluginRegistry::load_from_dir(root.path()).expect("load registry");
        let plugin = registry.get("org.krystal.crasher").expect("crasher");

        let mut host = ProcessPluginHost::with_timeout(std::time::Duration::from_secs(5));
        host.spawn(plugin).expect("spawn crasher");
        let pid = host.pid("org.krystal.crasher").expect("child pid");

        // Kill the child process with SIGKILL (kill -9) mid-flight while host awaits stdout.
        let killer = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let status = tokio::process::Command::new("kill")
                .args(["-9", &pid.to_string()])
                .status()
                .await
                .expect("execute kill -9");
            assert!(status.success(), "kill -9 should succeed");
        });

        let result = host
            .call("org.krystal.crasher", "render_widget", json!({}))
            .await;
        killer.await.expect("killer task");

        assert!(
            matches!(result, Err(PluginError::ProcessCrashed { .. })),
            "expected ProcessCrashed, got {result:?}"
        );
        assert_eq!(
            host.status("org.krystal.crasher"),
            Some(PluginStatus::Crashed)
        );
        assert!(host.pid("org.krystal.crasher").is_none());
        assert!(host.last_error("org.krystal.crasher").is_some());

        // Subsequent calls on a crashed plugin must also fail cleanly without panicking.
        let second = host
            .call("org.krystal.crasher", "render_widget", json!({}))
            .await;
        assert!(matches!(second, Err(PluginError::ProcessCrashed { .. })));
    }
}
