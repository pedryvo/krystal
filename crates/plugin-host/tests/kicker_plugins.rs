use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use plugin_host::{
    PluginManifest, PluginRpcRequest, PluginRpcResponse, PluginRuntime, PluginSlot, RpcId,
    WidgetNode,
};
use serde_json::json;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonicalize workspace root")
}

fn invoke_plugin(
    plugin_dir: &Path,
    entrypoint: &str,
    request: &PluginRpcRequest,
    envs: &[(&str, &Path)],
) -> PluginRpcResponse {
    let mut cmd = Command::new(plugin_dir.join(entrypoint));
    cmd.current_dir(plugin_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().expect("spawn plugin entrypoint");
    {
        let stdin = child.stdin.as_mut().expect("open plugin stdin");
        let payload = serde_json::to_string(request).expect("serialize rpc request");
        writeln!(stdin, "{payload}").expect("write rpc request to stdin");
    }

    let output = child.wait_with_output().expect("wait for plugin output");
    assert!(
        output.status.success(),
        "plugin {} exited with {}: {}",
        entrypoint,
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("valid utf-8 stdout");
    let first_line = stdout
        .lines()
        .find(|line| !line.trim().is_empty())
        .expect("non-empty JSON-RPC response line");

    serde_json::from_str(first_line).expect("parse PluginRpcResponse")
}

fn load_and_render_kicker_plugin(
    slug: &str,
    envs: &[(&str, &Path)],
) -> (PluginManifest, WidgetNode) {
    let plugin_dir = workspace_root().join("plugins").join(slug);
    let manifest_path = plugin_dir.join("plugin.toml");
    let raw_toml = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|e| panic!("read {}: {e}", manifest_path.display()));
    let manifest = PluginManifest::from_toml_str(&raw_toml)
        .unwrap_or_else(|e| panic!("parse {}: {e}", manifest_path.display()));

    assert_eq!(manifest.extension.slot, PluginSlot::KickerApplet);
    assert_eq!(manifest.extension.runtime, PluginRuntime::Process);
    assert!(
        plugin_dir.join(&manifest.extension.entrypoint).exists(),
        "entrypoint missing for {slug}"
    );

    let req = PluginRpcRequest::new(
        RpcId::Number(1),
        "render",
        json!({ "width": 240, "height": 36 }),
    );
    let resp = invoke_plugin(&plugin_dir, &manifest.extension.entrypoint, &req, envs);
    assert_eq!(resp.id, RpcId::Number(1));
    assert!(
        resp.error.is_none(),
        "unexpected RPC error: {:?}",
        resp.error
    );

    let result = resp.result.expect("missing RPC result");
    let widget: WidgetNode = serde_json::from_value(result).expect("deserialize WidgetNode");
    (manifest, widget)
}

#[test]
fn all_kicker_plugins_manifest_and_render_valid_widget_trees() {
    // 1. sysmon-mini
    let (sysmon_manifest, sysmon_widget) = load_and_render_kicker_plugin("sysmon-mini", &[]);
    assert_eq!(sysmon_manifest.plugin.id, "org.krystal.sysmon-mini");
    match sysmon_widget {
        WidgetNode::Tooltip { child, .. } => match *child {
            WidgetNode::Row { children, .. } => {
                let progress_count = children
                    .iter()
                    .filter(|n| matches!(n, WidgetNode::ProgressBar { .. }))
                    .count();
                assert_eq!(progress_count, 2, "expected CPU and RAM ProgressBars");
            }
            other => panic!("expected Row inside Tooltip for sysmon-mini, got {other:?}"),
        },
        other => panic!("expected Tooltip root for sysmon-mini, got {other:?}"),
    }

    // 2. weather-glass (isolated cache dir)
    let weather_cache = std::env::temp_dir().join("krystal-test-weather-glass");
    let _ = fs::remove_dir_all(&weather_cache);
    let (weather_manifest, weather_widget) = load_and_render_kicker_plugin(
        "weather-glass",
        &[("WEATHER_GLASS_CACHE_DIR", &weather_cache)],
    );
    assert_eq!(weather_manifest.plugin.id, "org.krystal.weather-glass");
    match weather_widget {
        WidgetNode::Tooltip { child, .. } => match *child {
            WidgetNode::Row { children, .. } => {
                assert!(
                    children
                        .iter()
                        .any(|n| matches!(n, WidgetNode::Icon { .. }))
                );
                assert!(
                    children
                        .iter()
                        .any(|n| matches!(n, WidgetNode::Label { .. }))
                );
                assert!(children.iter().any(|n| matches!(
                    n,
                    WidgetNode::Button { id, .. } if id == "toggle_forecast"
                )));
            }
            other => panic!("expected Row inside Tooltip for weather-glass, got {other:?}"),
        },
        other => panic!("expected Tooltip root for weather-glass, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&weather_cache);

    // 3. clipboard-history (isolated state dir)
    let clip_dir = std::env::temp_dir().join("krystal-test-clipboard-history");
    let _ = fs::remove_dir_all(&clip_dir);
    let (clip_manifest, clip_widget) =
        load_and_render_kicker_plugin("clipboard-history", &[("CLIPBOARD_HISTORY_DIR", &clip_dir)]);
    assert_eq!(clip_manifest.plugin.id, "org.krystal.clipboard-history");
    match clip_widget {
        WidgetNode::Column { children, .. } => {
            assert!(
                matches!(children.first(), Some(WidgetNode::Row { .. })),
                "expected header Row in clipboard-history"
            );
        }
        other => panic!("expected Column root for clipboard-history, got {other:?}"),
    }

    // Push an item and query it
    let clip_plugin_dir = workspace_root().join("plugins/clipboard-history");
    let push_req = PluginRpcRequest::new(
        RpcId::Number(2),
        "on_action",
        json!({ "action": "push", "text": "krystal plasma desktop" }),
    );
    let push_resp = invoke_plugin(
        &clip_plugin_dir,
        &clip_manifest.extension.entrypoint,
        &push_req,
        &[("CLIPBOARD_HISTORY_DIR", &clip_dir)],
    );
    let pushed_widget: WidgetNode =
        serde_json::from_value(push_resp.result.expect("push result")).expect("WidgetNode");
    match pushed_widget {
        WidgetNode::Column { children, .. } => {
            assert!(children.len() >= 2, "expected pushed clipboard item row");
        }
        other => panic!("expected Column after push, got {other:?}"),
    }
    let _ = fs::remove_dir_all(&clip_dir);

    // 4. media-mini-control
    let (media_manifest, media_widget) = load_and_render_kicker_plugin("media-mini-control", &[]);
    assert_eq!(media_manifest.plugin.id, "org.krystal.media-mini-control");
    match media_widget {
        WidgetNode::Row { children, .. } => {
            assert!(children.iter().any(|n| matches!(
                n,
                WidgetNode::Button { id, .. } if id == "play_pause"
            )));
            assert!(children.iter().any(|n| matches!(
                n,
                WidgetNode::Button { id, .. } if id == "next"
            )));
            assert!(
                children
                    .iter()
                    .any(|n| matches!(n, WidgetNode::Label { .. }))
            );
        }
        other => panic!("expected Row root for media-mini-control, got {other:?}"),
    }
}
