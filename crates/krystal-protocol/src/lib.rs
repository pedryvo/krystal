//! Shared protocol contracts for `krystal`.
//!
//! This crate defines:
//! - [`ipc`]: JSON-RPC 2.0 request, notification, response, and error envelopes.
//! - [`dbus`]: D-Bus (`zbus`) interface constants and typed signal payloads.
//! - [`mcp`]: Model Context Protocol (`ToolDefinition`, `ToolCall`, `ToolResult`).
//! - [`domain`]: Shared DTOs across `compositor`, `theme-engine`, `shell-kicker`,
//!   `app-files`, `app-amarok`, and `plugin-host`.

pub mod dbus;
pub mod domain;
pub mod ipc;
pub mod mcp;
pub mod security;

pub use dbus::{
    BatchProposalSignal, NotificationSignal, NotificationUrgency, PlaybackStateChangedSignal,
    PluginStateChangedSignal, ThemeReloadedSignal, TrayStatus, TrayStatusChangedSignal,
    WindowEventKind, WindowEventSignal, WorkspaceChangedSignal,
};
pub use domain::{
    BatchProposal, ExternalSyncTarget, FileDiffOp, FileEntry, PlaybackState, PluginInfo,
    PluginRuntimeStatus, PluginSlot, ScreenshotMode, ServiceId, TileDirection, TrackInfo,
    WindowInfo,
};
pub use ipc::{
    IpcError, IpcNotification, IpcRequest, IpcResponse, JSONRPC_VERSION, ProtocolError, RequestId,
    error_codes,
};
pub use mcp::{
    ToolAnnotations, ToolCall, ToolDefinition, ToolResult, ToolResultContent, ToolsListResponse,
};
pub use security::{
    SOCKET_MODE, SecurityError, bind_secure_unix_listener, current_uid, peer_uid, verify_peer_uid,
};

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ipc_request_roundtrip_and_validation() {
        let req = IpcRequest::new(42, "compositor.window.list", json!({ "workspace": 1 }));
        assert!(req.validate().is_ok());

        let serialized = serde_json::to_string(&req).expect("serialize request");
        let parsed: IpcRequest = serde_json::from_str(&serialized).expect("deserialize request");
        assert_eq!(parsed, req);
        assert_eq!(parsed.id, RequestId::Number(42));
    }

    #[test]
    fn ipc_request_rejects_invalid_version() {
        let req = IpcRequest {
            jsonrpc: "1.0".to_owned(),
            id: RequestId::String("abc".to_owned()),
            method: "theme.get".to_owned(),
            params: json!({}),
        };
        assert!(matches!(
            req.validate(),
            Err(ProtocolError::InvalidVersion(v)) if v == "1.0"
        ));
    }

    #[test]
    fn ipc_response_enforces_result_or_error_exclusivity() {
        let ok = IpcResponse::ok("req-1", json!({ "theme": "plastik" }));
        assert!(ok.validate().is_ok());

        let err = IpcResponse::err(
            Some(RequestId::Number(7)),
            IpcError::new(
                error_codes::CONFIRMATION_REQUIRED,
                "batch rename requires diff confirmation",
            )
            .with_data(json!({ "proposal_id": "prop-123" })),
        );
        assert!(err.validate().is_ok());

        let malformed = IpcResponse {
            jsonrpc: JSONRPC_VERSION.to_owned(),
            id: Some(RequestId::Number(1)),
            result: Some(json!({})),
            error: Some(IpcError::new(error_codes::INTERNAL_ERROR, "boom")),
        };
        assert!(matches!(
            malformed.validate(),
            Err(ProtocolError::MalformedResponse)
        ));
    }

    #[test]
    fn ipc_notification_roundtrip() {
        let notif = IpcNotification::new(
            "theme.reloaded",
            Some(json!({ "theme_id": "frutiger-aero", "revision": 3 })),
        );
        assert!(notif.validate().is_ok());
        let raw = serde_json::to_string(&notif).expect("serialize notification");
        let back: IpcNotification = serde_json::from_str(&raw).expect("deserialize notification");
        assert_eq!(back, notif);
    }

    #[test]
    fn dbus_signal_payloads_serialize_cleanly() {
        let theme_sig = ThemeReloadedSignal {
            theme_id: "liquid-glass".to_owned(),
            revision: 9,
            source: "cli".to_owned(),
            synced_targets: vec!["alacritty".to_owned(), "gtk4".to_owned()],
        };
        let v = serde_json::to_value(&theme_sig).expect("serialize theme signal");
        let back: ThemeReloadedSignal =
            serde_json::from_value(v).expect("deserialize theme signal");
        assert_eq!(back, theme_sig);

        let batch_sig = BatchProposalSignal {
            proposal_id: "prop-001".to_owned(),
            summary: "Rename 12 photos by EXIF date".to_owned(),
            operations: vec![FileDiffOp::Rename {
                from: "/home/user/IMG_001.jpg".to_owned(),
                to: "/home/user/2026-01-01_001.jpg".to_owned(),
            }],
            requires_confirmation: true,
            expires_at_epoch_ms: 1_800_000_000_000,
        };
        let raw = serde_json::to_string(&batch_sig).expect("serialize batch signal");
        let back_batch: BatchProposalSignal =
            serde_json::from_str(&raw).expect("deserialize batch signal");
        assert_eq!(back_batch, batch_sig);
        assert!(back_batch.requires_confirmation);
    }

    #[test]
    fn mcp_tool_definition_call_and_result_roundtrip() {
        let tool = ToolDefinition::new(
            "app_files.batch.propose",
            "Propose a batch rename or organize plan with mandatory diff confirmation",
            json!({
                "type": "object",
                "required": ["root_path", "instruction"],
                "properties": {
                    "root_path": { "type": "string" },
                    "instruction": { "type": "string" }
                }
            }),
        )
        .with_annotations(ToolAnnotations {
            title: Some("Propose Batch File Operation".to_owned()),
            read_only_hint: false,
            destructive_hint: true,
            idempotent_hint: false,
            requires_confirmation: true,
        });

        assert!(tool.requires_confirmation());
        let tool_json = serde_json::to_value(&tool).expect("serialize ToolDefinition");
        assert!(tool_json.get("inputSchema").is_some());
        let tool_back: ToolDefinition =
            serde_json::from_value(tool_json).expect("deserialize ToolDefinition");
        assert_eq!(tool_back, tool);

        let call = ToolCall::new(
            "call-99",
            "compositor.window.focus",
            json!({ "window_id": 1024 }),
        );
        let call_json = serde_json::to_string(&call).expect("serialize ToolCall");
        let call_back: ToolCall = serde_json::from_str(&call_json).expect("deserialize ToolCall");
        assert_eq!(call_back, call);

        let res = ToolResult::json("call-99", json!({ "focused": true, "window_id": 1024 }));
        assert!(!res.is_error);
        let res_json = serde_json::to_string(&res).expect("serialize ToolResult");
        let res_back: ToolResult = serde_json::from_str(&res_json).expect("deserialize ToolResult");
        assert_eq!(res_back, res);

        let err_res = ToolResult::error("call-100", "window 9999 not found");
        assert!(err_res.is_error);
    }

    #[test]
    fn service_id_dbus_conventions_match() {
        assert_eq!(
            ServiceId::Compositor.dbus_bus_name(),
            "org.krystal.Compositor"
        );
        assert_eq!(
            ServiceId::ThemeEngine.dbus_object_path(),
            "/org/krystal/ThemeEngine"
        );
        assert_eq!(ServiceId::AppFiles.dbus_bus_name(), "org.krystal.Files");
    }
}
