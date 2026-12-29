//! End-to-end workspace integration tests for `krystal`.
//!
//! Exercises `krystal-cli` together with `theme-engine`, `plugin-host`, `ai-hub`,
//! `app-files`, `app-amarok`, and `compositor` contracts in isolated temporary
//! directories without requiring a live Wayland display or host binaries.

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use ai_hub::{
    InMemoryDesktopDispatcher, McpServer, MockProvider, ProviderKind, ProviderRouter,
    ServiceDispatcher,
};
use app_amarok::db::{MusicLibrary, Track};
use app_amarok::ui::{AmarokPluginSlot, AmarokUiState};
use app_files::ai_diff::{
    ActionKind, BatchProposal, DiffError, DiffPreviewModal, FileDiffEntry, FilesContextMenuBuilder,
    execute_proposal,
};
use compositor::tiling::{Rect, TilingAlgorithm, TilingEngine};
use krystal_cli::utils::{
    CommandOutput as UtilCommandOutput, CommandRunner, FirstRunSetup, SetupPaths, UtilError,
    WebAppBuilder,
};
use krystal_cli::{CliContext, run};
use krystal_protocol::{ToolResult, ToolsListResponse};
use plugin_host::{PluginRegistry, PluginSlot, WidgetNode};
use serde_json::Value;
use theme_engine::{ThemeLoader, ThemeManifest};

static E2E_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempWorkspace {
    root: PathBuf,
    ctx: CliContext,
}

impl TempWorkspace {
    fn new(label: &str) -> Self {
        let seq = E2E_SEQ.fetch_add(1, Ordering::Relaxed);
        let root =
            std::env::temp_dir().join(format!("krystal-e2e-{label}-{}-{seq}", std::process::id()));
        if root.exists() {
            let _ = fs::remove_dir_all(&root);
        }

        let themes_dir = root.join("themes");
        let config_dir = root.join("config");
        let data_dir = root.join("data");
        let plugins_dir = root.join("plugins");
        let snapshots_dir = root.join("snapshots");
        let runtime_dir = root.join("runtime");

        for dir in [
            &themes_dir,
            &config_dir,
            &data_dir,
            &plugins_dir,
            &snapshots_dir,
            &runtime_dir,
        ] {
            fs::create_dir_all(dir).expect("create temp workspace directory");
        }

        Self {
            root,
            ctx: CliContext {
                themes_dir,
                config_dir,
                data_dir,
                plugins_dir,
                snapshots_dir,
                runtime_dir,
            },
        }
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .to_path_buf()
}

fn copy_workspace_themes(dst_themes_dir: &Path) {
    let src_themes_dir = repo_root().join("themes");
    for entry in fs::read_dir(&src_themes_dir).expect("read workspace themes/") {
        let entry = entry.expect("theme dir entry");
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("toml") {
            let file_name = path.file_name().expect("theme filename");
            fs::copy(&path, dst_themes_dir.join(file_name)).expect("copy theme preset");
        }
    }
}

fn spawn_ipc_collector(
    socket_path: PathBuf,
    expected_messages: usize,
) -> thread::JoinHandle<Vec<Value>> {
    if let Some(parent) = socket_path.parent() {
        fs::create_dir_all(parent).expect("create runtime dir");
    }
    if socket_path.exists() {
        let _ = fs::remove_file(&socket_path);
    }
    let listener = UnixListener::bind(&socket_path).expect("bind mock IPC socket");
    thread::spawn(move || {
        let mut received = Vec::with_capacity(expected_messages);
        for _ in 0..expected_messages {
            let (stream, _) = listener.accept().expect("accept IPC connection");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            if reader.read_line(&mut line).expect("read IPC line") > 0 {
                let parsed: Value =
                    serde_json::from_str(line.trim()).expect("parse IPC JSON notification");
                received.push(parsed);
            }
        }
        received
    })
}

struct MockCommandRunner {
    available: Vec<&'static str>,
}

impl CommandRunner for MockCommandRunner {
    fn run(
        &self,
        program: &str,
        _args: &[&str],
        _stdin: Option<&[u8]>,
    ) -> Result<UtilCommandOutput, UtilError> {
        Ok(UtilCommandOutput {
            status_code: 0,
            stdout: format!("mock:{program}").into_bytes(),
            stderr: Vec::new(),
        })
    }

    fn spawn(&self, _program: &str, _args: &[&str]) -> Result<u32, UtilError> {
        Ok(4242)
    }

    fn command_exists(&self, program: &str) -> bool {
        self.available.contains(&program)
    }
}

#[test]
fn e2e_theme_set_hot_reload_and_external_sync_all_four_presets() {
    let ws = TempWorkspace::new("themes");
    copy_workspace_themes(&ws.ctx.themes_dir);

    let loaded = ThemeLoader::load_preset_dir(&ws.ctx.themes_dir).expect("load 4 presets");
    assert!(
        loaded.len() >= 4,
        "expected at least 4 built-in theme presets"
    );

    let presets = [
        "plastik",
        "liquid-glass",
        "aqua-fruit-2000",
        "frutiger-aero",
    ];
    let comp_handle =
        spawn_ipc_collector(ws.ctx.runtime_dir.join("compositor.sock"), presets.len());
    let theme_handle =
        spawn_ipc_collector(ws.ctx.runtime_dir.join("theme-engine.sock"), presets.len());

    for (idx, preset) in presets.iter().enumerate() {
        let out = run(["--json", "theme", "set", preset], &ws.ctx)
            .unwrap_or_else(|e| panic!("theme set {preset} failed: {e:#}"));
        let parsed: Value = serde_json::from_str(&out).expect("parse theme set JSON");

        assert_eq!(parsed["kind"], "theme_set");
        assert_eq!(parsed["theme_id"], *preset);
        assert_eq!(parsed["revision"], (idx + 1) as u64);

        let synced = parsed["synced_files"]
            .as_array()
            .expect("synced_files array");
        assert!(
            synced.len() >= 7,
            "expected >=7 external sync files for {preset}, got {}",
            synced.len()
        );
        for file_val in synced {
            let path = PathBuf::from(file_val.as_str().expect("synced path string"));
            assert!(path.is_file(), "synced file missing: {}", path.display());
        }

        let notified = parsed["notified_services"]
            .as_array()
            .expect("notified_services");
        assert!(
            notified.iter().any(|v| v == "compositor"),
            "compositor not notified for {preset}"
        );
        assert!(
            notified.iter().any(|v| v == "theme-engine"),
            "theme-engine not notified for {preset}"
        );
    }

    let comp_msgs = comp_handle.join().expect("join compositor IPC listener");
    let theme_msgs = theme_handle.join().expect("join theme-engine IPC listener");
    assert_eq!(comp_msgs.len(), presets.len());
    assert_eq!(theme_msgs.len(), presets.len());
    for (msg, preset) in comp_msgs.iter().zip(presets.iter()) {
        assert_eq!(msg["method"], "theme.reloaded");
        assert_eq!(msg["params"]["theme_id"], *preset);
    }
}

#[test]
fn e2e_plugin_install_and_registry_loads_all_eleven_plugins() {
    let ws = TempWorkspace::new("plugins");
    let workspace_plugins_dir = repo_root().join("plugins");

    // Direct PluginRegistry load from repo plugins/
    let direct_registry =
        PluginRegistry::load_from_dir(&workspace_plugins_dir).expect("load repo plugins");
    assert_eq!(
        direct_registry.list().len(),
        13,
        "expected 13 built-in plugins in plugins/"
    );

    // Install each of the 13 plugins via `krystal plugin install`
    let mut plugin_dirs: Vec<PathBuf> = fs::read_dir(&workspace_plugins_dir)
        .expect("read plugins/")
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir() && p.join("plugin.toml").is_file())
        .collect();
    plugin_dirs.sort();
    assert_eq!(plugin_dirs.len(), 13);

    for plugin_dir in &plugin_dirs {
        let src = plugin_dir.to_string_lossy().into_owned();
        let out = run(["--json", "plugin", "install", &src], &ws.ctx)
            .unwrap_or_else(|e| panic!("plugin install {} failed: {e:#}", plugin_dir.display()));
        let parsed: Value = serde_json::from_str(&out).expect("parse plugin install JSON");
        assert_eq!(parsed["kind"], "plugin_install");
        assert_eq!(parsed["enabled"], true);
    }

    // Verify PluginRegistry loads all 12 installed plugins from ctx.plugins_dir
    let installed_registry =
        PluginRegistry::load_from_dir(&ws.ctx.plugins_dir).expect("load installed plugins");
    assert_eq!(installed_registry.list().len(), 13);
    assert_eq!(
        installed_registry
            .list_by_slot(PluginSlot::KickerApplet)
            .len(),
        6
    );
    assert_eq!(
        installed_registry
            .list_by_slot(PluginSlot::KRunnerProvider)
            .len(),
        3
    );
    assert_eq!(
        installed_registry
            .list_by_slot(PluginSlot::FilesAction)
            .len(),
        2
    );
    assert_eq!(
        installed_registry
            .list_by_slot(PluginSlot::AmarokPanel)
            .len(),
        2
    );

    // Verify `krystal plugin list` reports all 13 installed plugins
    let list_out = run(["--json", "plugin", "list"], &ws.ctx).expect("plugin list");
    let list_json: Value = serde_json::from_str(&list_out).expect("parse plugin list JSON");
    assert_eq!(list_json["kind"], "plugin_list");
    assert_eq!(
        list_json["plugins"]
            .as_array()
            .expect("plugins array")
            .len(),
        13
    );
}

#[test]
fn e2e_snapshot_and_rollback_round_trip() {
    let ws = TempWorkspace::new("snapshot");
    copy_workspace_themes(&ws.ctx.themes_dir);

    // 1. Apply frutiger-aero
    run(["theme", "set", "frutiger-aero"], &ws.ctx).expect("set frutiger-aero");
    let active_before =
        fs::read_to_string(ws.ctx.data_dir.join("active-theme.json")).expect("read active theme");
    assert!(active_before.contains("frutiger-aero"));

    // 2. Create snapshot
    let snap_out = run(["--json", "snapshot"], &ws.ctx).expect("create snapshot");
    let snap_json: Value = serde_json::from_str(&snap_out).expect("parse snapshot JSON");
    assert_eq!(snap_json["kind"], "snapshot_create");
    assert_eq!(snap_json["active_theme"], "frutiger-aero");
    let snap_id = snap_json["id"].as_str().expect("snapshot id").to_string();

    // 3. List snapshots
    let list_out = run(["--json", "snapshot", "--list"], &ws.ctx).expect("list snapshots");
    let list_json: Value = serde_json::from_str(&list_out).expect("parse snapshot list JSON");
    let snapshots = list_json["snapshots"].as_array().expect("snapshots array");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0]["id"], snap_id);

    // 4. Switch to plastik (mutates active-theme.json & external configs)
    run(["theme", "set", "plastik"], &ws.ctx).expect("set plastik");
    let active_mutated =
        fs::read_to_string(ws.ctx.data_dir.join("active-theme.json")).expect("read active theme");
    assert!(active_mutated.contains("plastik"));

    // 5. Rollback to latest snapshot
    let rb_out = run(["--json", "rollback"], &ws.ctx).expect("rollback snapshot");
    let rb_json: Value = serde_json::from_str(&rb_out).expect("parse rollback JSON");
    assert_eq!(rb_json["kind"], "rollback");
    assert_eq!(rb_json["snapshot_id"], snap_id);
    assert_eq!(rb_json["active_theme"], "frutiger-aero");

    let active_restored =
        fs::read_to_string(ws.ctx.data_dir.join("active-theme.json")).expect("read restored theme");
    assert!(active_restored.contains("frutiger-aero"));
}

#[test]
fn e2e_webapp_create_and_init_verification() {
    let ws = TempWorkspace::new("utils");
    let runner = MockCommandRunner {
        available: vec!["chromium", "Xwayland"],
    };

    // 1. WebAppBuilder (`krystal webapp create`)
    let apps_dir = ws.root.join("applications");
    let (desktop_path, spec) = WebAppBuilder::new(&apps_dir)
        .create("Notion", "https://notion.so", &runner)
        .expect("create webapp desktop entry");

    assert!(desktop_path.is_file());
    assert_eq!(spec.wm_class, "krystal-webapp-notion");
    let desktop_content = fs::read_to_string(&desktop_path).expect("read .desktop file");
    assert!(desktop_content.contains("Name=Notion"));
    assert!(desktop_content.contains("StartupWMClass=krystal-webapp-notion"));
    assert!(desktop_content.contains("https://notion.so"));

    // 2. FirstRunSetup (`krystal init`) with synthetic 4K DRM output and pt_BR locale
    let sys_drm_dir = ws.root.join("sys/class/drm");
    let card_dir = sys_drm_dir.join("card0/device");
    let conn_dir = sys_drm_dir.join("card0-DP-1");
    fs::create_dir_all(&card_dir).expect("create card0/device");
    fs::create_dir_all(&conn_dir).expect("create card0-DP-1");
    fs::write(card_dir.join("vendor"), "0x1002\n").expect("write AMD vendor");
    fs::write(conn_dir.join("modes"), "3840x2160\n1920x1080\n").expect("write modes");

    let etc_dir = ws.root.join("etc");
    fs::create_dir_all(&etc_dir).expect("create etc dir");

    let init_config_dir = ws.root.join("init-config/krystal");
    let report = FirstRunSetup::new(SetupPaths {
        sys_drm_dir,
        etc_dir,
        config_dir: init_config_dir.clone(),
        locale_hint: Some("pt_BR.UTF-8".to_string()),
    })
    .run(&runner)
    .expect("run krystal init");

    assert_eq!(report.max_resolution, Some((3840, 2160)));
    assert!((report.scale_factor - 2.0).abs() < f32::EPSILON);
    assert_eq!(report.keyboard.layout, "br");
    assert_eq!(report.keyboard.variant, "abnt2");
    assert!(report.xwayland_available);
    assert!(report.krystal_config_path.is_file());
    assert!(report.theme_config_path.is_file());
    assert!(report.plugins_config_path.is_file());

    let krystal_toml = fs::read_to_string(&report.krystal_config_path).expect("read krystal.toml");
    assert!(krystal_toml.contains("scale_factor = 2.00"));
    assert!(krystal_toml.contains("layout = \"br\""));
    assert!(krystal_toml.contains("variant = \"abnt2\""));
}

#[tokio::test(flavor = "current_thread")]
async fn e2e_cross_crate_contracts_ai_hub_files_amarok_compositor() {
    // 1. PluginRegistry + app-files context menu integration
    let registry =
        PluginRegistry::load_from_dir(repo_root().join("plugins")).expect("load all 11 plugins");
    let files_menu = FilesContextMenuBuilder::from_registry(&registry);
    assert_eq!(files_menu.len(), 2, "expected 2 files_action plugins");

    // 2. Compositor tiling engine + theme-engine metrics hot-reload
    let aero_toml = fs::read_to_string(repo_root().join("themes/frutiger-aero.toml"))
        .expect("read frutiger-aero.toml");
    let aero = ThemeManifest::from_toml_str(&aero_toml).expect("parse frutiger-aero.toml");
    let plastik = ThemeManifest::plastik_2026();
    let mut engine = TilingEngine::new(Rect::new(0, 0, 1920, 1080), &aero.metrics);
    engine.set_workspace_algorithm(1, TilingAlgorithm::MasterStack);
    let _ = engine.toggle_workspace_tiling();
    let _ = engine.add_window(1, 1, Rect::new(20, 20, 800, 600), false);
    let _ = engine.add_window(2, 1, Rect::new(40, 40, 800, 600), false);

    let layouts = engine.apply_theme_metrics(&plastik.metrics);
    assert_eq!(layouts.len(), 2);
    assert!(!layouts[0].frame.intersects(layouts[1].frame));

    // 3. ai-hub MCP server contract + app-files mandatory DiffPreviewModal confirmation
    let dispatcher = Arc::new(InMemoryDesktopDispatcher::new());
    let mut router = ProviderRouter::with_defaults();
    router.register(Arc::new(MockProvider::with_response("e2e-ok")));
    let _ = router.set_default(ProviderKind::Mock);
    let mcp = McpServer::new(
        Arc::clone(&dispatcher) as Arc<dyn ServiceDispatcher>,
        Arc::new(router),
    );

    let tools_resp = mcp
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}"#)
        .await
        .expect("tools/list response");
    assert!(tools_resp.error.is_none());
    let tools_list: ToolsListResponse =
        serde_json::from_value(tools_resp.result.expect("tools/list result")).unwrap();
    assert!(
        tools_list
            .tools
            .iter()
            .any(|t| t.name == "app_files.batch.propose")
    );

    let propose_resp = mcp
        .handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"app_files.batch.propose","arguments":{"summary":"Rename photo","operations":[{"op":"rename","source":"/tmp/a.jpg","destination":"/tmp/b.jpg"}]}}}"#,
        )
        .await
        .expect("batch.propose response");
    assert!(propose_resp.error.is_none());
    let propose_result: ToolResult =
        serde_json::from_value(propose_resp.result.expect("propose result")).unwrap();
    assert!(!propose_result.is_error);

    let proposal = BatchProposal::new(
        "e2e-prop-1",
        Some("org.krystal.ai-summarize-rename".to_string()),
        "Rename photo",
        vec![FileDiffEntry::new(
            ActionKind::Rename,
            "/tmp/a.jpg",
            Some(PathBuf::from("/tmp/b.jpg")),
        )],
    );
    let mut modal = DiffPreviewModal::new(proposal);
    let unconfirmed = execute_proposal(&modal, None, |_| Ok(1));
    assert!(matches!(
        unconfirmed,
        Err(DiffError::ConfirmationRequired { .. })
    ));

    let token = modal.apply().expect("confirm diff modal");
    let confirmed = execute_proposal(&modal, Some(&token), |p| Ok(p.entries.len()))
        .expect("execute confirmed proposal");
    assert!(confirmed.applied);
    assert_eq!(confirmed.operations_completed, 1);

    // 4. app-amarok MusicLibrary + AmarokUiState + amarok_panel plugin slot
    let lib = MusicLibrary::open_in_memory().expect("open in-memory Amarok DB");
    lib.upsert_track(&Track {
        id: None,
        path: "/music/crystal_skies.flac".to_string(),
        title: "Crystal Skies".to_string(),
        artist: "Krystal Ensemble".to_string(),
        album: "Plastik Echoes".to_string(),
        genre: "Ambient".to_string(),
        year: Some(2005),
        track_number: Some(1),
        duration_secs: 215,
        cover_art_hash: None,
    })
    .expect("upsert track");
    let hits = lib.search_tracks("Crystal").expect("FTS5 search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Crystal Skies");

    let mut amarok_ui = AmarokUiState::with_default_demo(aero, 1.5);
    let amarok_plugin = registry
        .list_by_slot(PluginSlot::AmarokPanel)
        .into_iter()
        .next()
        .expect("at least one amarok_panel plugin");
    let slot = AmarokPluginSlot::from_manifest(
        &amarok_plugin.manifest,
        WidgetNode::Label {
            text: "Lyrics loaded".to_string(),
            muted: false,
            monospace: false,
        },
    )
    .expect("build AmarokPluginSlot");
    assert!(amarok_ui.register_plugin_panel(slot));
    let ctx = amarok_ui.render_context();
    let layout = amarok_ui.compute_layout(&ctx);
    assert!(layout.context_pane.width > 0 && layout.playlist_pane.width > 0);
    let _ = Duration::from_millis(1);
}
