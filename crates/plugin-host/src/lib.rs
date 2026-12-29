//! Declarative plugin host for kde35-rs: plugin.toml loader, sandboxed JSON-RPC/WASM/D-Bus runtimes.

pub mod error;
pub mod manifest;
pub mod rpc;
pub mod widget;

pub use error::PluginError;
pub use manifest::{
    FilesystemPermission, PluginExtension, PluginManifest, PluginMetadata, PluginPermissions,
    PluginRuntime, PluginSlot,
};
pub use rpc::{PluginRpcError, PluginRpcRequest, PluginRpcResponse, RpcId};
pub use widget::{SemanticIconSize, SemanticSpacing, WidgetNode};

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn plugin_manifest_toml_parsing_and_round_trip() {
        let raw = r#"
[plugin]
id = "org.kde35.weather"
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
        assert_eq!(manifest.plugin.id, "org.kde35.weather");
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
            ("krunner_provider", "wasm", PluginSlot::KRunnerProvider, PluginRuntime::Wasm),
            ("files_action", "dbus", PluginSlot::FilesAction, PluginRuntime::Dbus),
            ("amarok_panel", "process", PluginSlot::AmarokPanel, PluginRuntime::Process),
            ("ai_tool", "process", PluginSlot::AiTool, PluginRuntime::Process),
        ];

        for (slot_str, runtime_str, expected_slot, expected_runtime) in cases {
            let raw = format!(
                r#"
[plugin]
id = "org.kde35.test"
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
}
