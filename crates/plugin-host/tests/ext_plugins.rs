use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use plugin_host::{
    PluginManifest, PluginRpcRequest, PluginRpcResponse, PluginRuntime, PluginSlot, RpcId,
    WidgetNode,
};
use serde_json::{Value, json};

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn load_manifest(plugin_dir_name: &str) -> (PathBuf, PluginManifest) {
    let dir = workspace_root().join("plugins").join(plugin_dir_name);
    let toml_path = dir.join("plugin.toml");
    let raw = std::fs::read_to_string(&toml_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", toml_path.display()));
    let manifest = PluginManifest::from_toml_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", toml_path.display()));
    (dir, manifest)
}

fn spawn_plugin(plugin_dir: &Path, manifest: &PluginManifest, envs: &[(&str, &str)]) -> Child {
    let entrypoint = plugin_dir.join(&manifest.extension.entrypoint);
    assert!(
        entrypoint.exists(),
        "entrypoint does not exist: {}",
        entrypoint.display()
    );
    let mut cmd = Command::new(&entrypoint);
    cmd.current_dir(plugin_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    cmd.spawn()
        .unwrap_or_else(|e| panic!("failed to spawn {}: {e}", entrypoint.display()))
}

fn rpc_roundtrip(
    stdin: &mut impl Write,
    stdout: &mut BufReader<impl std::io::Read>,
    id: u64,
    method: &str,
    params: Value,
) -> PluginRpcResponse {
    let req = PluginRpcRequest::new(RpcId::Number(id), method, params);
    let line = serde_json::to_string(&req).expect("serialize rpc request");
    writeln!(stdin, "{line}").expect("write rpc request");
    stdin.flush().expect("flush rpc request");

    let mut resp_line = String::new();
    let bytes = stdout
        .read_line(&mut resp_line)
        .expect("read rpc response line");
    assert!(bytes > 0, "unexpected EOF from plugin for method {method}");
    serde_json::from_str::<PluginRpcResponse>(resp_line.trim())
        .unwrap_or_else(|e| panic!("invalid JSON-RPC response '{resp_line}': {e}"))
}

#[test]
fn all_seven_manifests_parse_cleanly() {
    let expected = [
        (
            "calc-convert",
            "org.krystal.calc-convert",
            PluginSlot::KRunnerProvider,
        ),
        (
            "quick-notes",
            "org.krystal.quick-notes",
            PluginSlot::KRunnerProvider,
        ),
        (
            "system-toggle",
            "org.krystal.system-toggle",
            PluginSlot::KRunnerProvider,
        ),
        (
            "batch-image-opt",
            "org.krystal.batch-image-opt",
            PluginSlot::FilesAction,
        ),
        (
            "ai-summarize-rename",
            "org.krystal.ai-summarize-rename",
            PluginSlot::FilesAction,
        ),
        (
            "lyrics-story",
            "org.krystal.lyrics-story",
            PluginSlot::AmarokPanel,
        ),
        (
            "auto-playlist-mood",
            "org.krystal.auto-playlist-mood",
            PluginSlot::AmarokPanel,
        ),
    ];

    for (dir_name, expected_id, expected_slot) in expected {
        let (dir, manifest) = load_manifest(dir_name);
        assert_eq!(manifest.plugin.id, expected_id);
        assert_eq!(manifest.extension.slot, expected_slot);
        assert_eq!(manifest.extension.runtime, PluginRuntime::Process);
        assert!(
            dir.join(&manifest.extension.entrypoint).exists(),
            "missing entrypoint for {dir_name}"
        );
    }
}

#[test]
fn smoke_test_calc_convert() {
    let (dir, manifest) = load_manifest("calc-convert");
    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let math = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "krunner.query",
        json!({ "query": "2 + 3 * 4" }),
    );
    let matches = math.result.expect("math result")["matches"]
        .as_array()
        .expect("matches array")
        .clone();
    assert_eq!(matches[0]["title"], "14");

    let unit = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        2,
        "krunner.query",
        json!({ "query": "10 km to m" }),
    );
    assert_eq!(
        unit.result.expect("unit result")["matches"][0]["title"],
        "10000 m"
    );

    let curr = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        3,
        "krunner.query",
        json!({ "query": "100 usd em brl" }),
    );
    assert!(
        curr.result.expect("currency result")["matches"][0]["title"]
            .as_str()
            .unwrap()
            .ends_with("BRL")
    );

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}

#[test]
fn smoke_test_quick_notes() {
    let (dir, manifest) = load_manifest("quick-notes");
    let temp_dir = std::env::temp_dir().join(format!("krystal-quick-notes-{}", std::process::id()));
    let notes_file = temp_dir.join("notes.md");
    let _ = std::fs::remove_dir_all(&temp_dir);

    let notes_str = notes_file.to_string_lossy().to_string();
    let mut child = spawn_plugin(&dir, &manifest, &[("KRYSTAL_NOTES_FILE", &notes_str)]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let q = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "krunner.query",
        json!({ "query": "nota: test krystal note" }),
    );
    let matches = q.result.expect("query result")["matches"]
        .as_array()
        .expect("matches")
        .clone();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["note_text"], "test krystal note");

    let run = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        2,
        "krunner.run",
        json!({ "query": "nota: test krystal note" }),
    );
    assert_eq!(run.result.expect("run result")["saved"], true);

    let content = std::fs::read_to_string(&notes_file).expect("read notes.md");
    assert!(content.contains("test krystal note"));

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn smoke_test_system_toggle() {
    let (dir, manifest) = load_manifest("system-toggle");
    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let all = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "krunner.query",
        json!({ "query": "" }),
    );
    let matches = all.result.expect("all result")["matches"]
        .as_array()
        .expect("matches")
        .clone();
    let categories: Vec<&str> = matches
        .iter()
        .filter_map(|m| m["category"].as_str())
        .collect();
    for required in [
        "wifi",
        "bluetooth",
        "brightness",
        "night_light",
        "theme_switch",
    ] {
        assert!(
            categories.contains(&required),
            "missing category {required}"
        );
    }

    let run = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        2,
        "krunner.run",
        json!({ "action_id": "theme-switch:frutiger-aero", "dry_run": true }),
    );
    let res = run.result.expect("run result");
    assert_eq!(res["executed"], true);
    assert_eq!(res["ipc"]["params"]["theme_id"], "frutiger-aero");

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}

#[test]
fn smoke_test_batch_image_opt() {
    let (dir, manifest) = load_manifest("batch-image-opt");
    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let resp = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "files.action.propose",
        json!({
            "root_path": "/tmp/photos",
            "paths": ["/tmp/photos/a.png", "/tmp/photos/b.jpg", "/tmp/photos/readme.txt"],
            "format": "webp",
            "max_width": 1280,
            "quality": 80
        }),
    );
    let res = resp.result.expect("propose result");
    assert_eq!(res["requires_confirmation"], true);
    assert!(res["confirmation_token"].is_null());
    assert_eq!(res["previews"].as_array().unwrap().len(), 2);
    assert_eq!(res["operations"].as_array().unwrap().len(), 3);

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}

#[test]
fn smoke_test_ai_summarize_rename() {
    let (dir, manifest) = load_manifest("ai-summarize-rename");
    let temp_dir = std::env::temp_dir().join(format!("krystal-aisum-{}", std::process::id()));
    std::fs::create_dir_all(&temp_dir).expect("mkdir temp");
    let sample_file = temp_dir.join("Quarterly Report Final.txt");
    std::fs::write(&sample_file, "Q4 revenue summary and roadmap.\n").expect("write sample");

    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let resp = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "files.action.propose",
        json!({
            "root_path": temp_dir.to_string_lossy(),
            "paths": [sample_file.to_string_lossy()],
            "style": "kebab"
        }),
    );
    let res = resp.result.expect("propose result");
    assert_eq!(res["requires_confirmation"], true);
    assert!(res["confirmation_token"].is_null());
    assert_eq!(res["summaries"].as_array().unwrap().len(), 1);
    let ops = res["operations"].as_array().unwrap();
    assert_eq!(ops.len(), 1);
    assert_eq!(ops[0]["op"], "rename");
    assert!(
        ops[0]["to"]
            .as_str()
            .unwrap()
            .ends_with("quarterly-report-final.txt")
    );

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn smoke_test_lyrics_story() {
    let (dir, manifest) = load_manifest("lyrics-story");
    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let resp = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "amarok.panel.render",
        json!({
            "track": {
                "title": "Digital Love",
                "artist": "Daft Punk",
                "album": "Discovery"
            }
        }),
    );
    let widget_val = resp.result.expect("render result")["widget"].clone();
    let widget: WidgetNode = serde_json::from_value(widget_val).expect("deserialize WidgetNode");
    match widget {
        WidgetNode::Column { children, .. } => assert!(!children.is_empty()),
        other => panic!("expected Column WidgetNode, got {other:?}"),
    }

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}

#[test]
fn smoke_test_auto_playlist_mood() {
    let (dir, manifest) = load_manifest("auto-playlist-mood");
    let mut child = spawn_plugin(&dir, &manifest, &[]);
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));

    let mood_resp = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        1,
        "amarok.playlist.propose_mood",
        json!({ "mood": "chill", "max_tracks": 15, "replace_queue": true }),
    );
    let mood_res = mood_resp.result.expect("mood result");
    assert_eq!(mood_res["mood"], "chill");
    assert!(!mood_res["library_queries"].as_array().unwrap().is_empty());
    assert_eq!(
        mood_res["ai_hub_tool_call"]["name"],
        "app_amarok.playlist.queue_mood"
    );

    let render_resp = rpc_roundtrip(
        &mut stdin,
        &mut stdout,
        2,
        "amarok.panel.render",
        json!({ "mood": "focus" }),
    );
    let widget_val = render_resp.result.expect("render result")["widget"].clone();
    let _widget: WidgetNode = serde_json::from_value(widget_val).expect("deserialize WidgetNode");

    drop(stdin);
    let status = child.wait().expect("wait child");
    assert!(status.success());
}
