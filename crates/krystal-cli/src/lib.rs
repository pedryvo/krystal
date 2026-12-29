//! `krystal` CLI library: argument parsing, command dispatch, IPC, and snapshot management.

pub mod cli;
pub mod commands;
pub mod doctor;
pub mod session;
pub mod utils;

use anyhow::Result;

pub use cli::{
    AiCommand, CliArgs, CliParseError, Command, DictationCommand, ParseOutcome, PluginCommand,
    ThemeCommand, WindowCommand, help_text, parse_args, version_text,
};
pub use commands::{CliContext, CommandOutput, execute};
pub use doctor::{CheckStatus, DoctorCheck, DoctorReport};

/// Parses CLI arguments and executes the command against `ctx`, returning formatted output.
pub fn run<I, S>(args: I, ctx: &CliContext) -> Result<String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    match parse_args(args)? {
        ParseOutcome::Help(text) | ParseOutcome::Version(text) => Ok(text),
        ParseOutcome::Run(parsed) => {
            let output = execute(&parsed, ctx)?;
            if parsed.json {
                Ok(serde_json::to_string_pretty(&output)?)
            } else {
                Ok(output.format_human())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;

    use krystal_protocol::domain::{PluginSlot, TileDirection};
    use krystal_protocol::ipc::{IpcNotification, IpcRequest, IpcResponse};
    use serde_json::json;
    use theme_engine::ThemeManifest;

    use super::*;

    static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempEnv {
        root: PathBuf,
        ctx: CliContext,
    }

    impl TempEnv {
        fn new(name: &str) -> Self {
            let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "krystal-cli-test-{name}-{}-{seq}",
                std::process::id()
            ));
            if root.exists() {
                let _ = fs::remove_dir_all(&root);
            }
            let themes_dir = root.join("themes");
            let config_dir = root.join("config");
            let data_dir = root.join("data");
            let plugins_dir = root.join("plugins");
            let snapshots_dir = root.join("snapshots");
            let runtime_dir = root.join("runtime");

            for d in [
                &themes_dir,
                &config_dir,
                &data_dir,
                &plugins_dir,
                &snapshots_dir,
                &runtime_dir,
            ] {
                fs::create_dir_all(d).expect("create temp dir");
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

    impl Drop for TempEnv {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn make_preset(id: &str, name: &str) -> ThemeManifest {
        let mut manifest = ThemeManifest::plastik_2026();
        manifest.id = id.to_string();
        manifest.name = name.to_string();
        manifest.preset = id.to_string();
        manifest
    }

    fn write_preset(dir: &Path, manifest: &ThemeManifest) {
        let toml = manifest.to_toml_string().expect("serialize theme");
        fs::write(dir.join(format!("{}.toml", manifest.id)), toml).expect("write preset");
    }

    #[test]
    fn parse_help_and_version() {
        let help = parse_args(["--help"]).expect("parse --help");
        match help {
            ParseOutcome::Help(text) => {
                assert!(text.contains("krystal"));
                assert!(text.contains("theme set <preset>"));
                assert!(text.contains("plugin install"));
                assert!(text.contains("snapshot"));
                assert!(text.contains("rollback"));
            }
            other => panic!("expected Help, got {other:?}"),
        }

        let short_help = parse_args(["-h"]).expect("parse -h");
        assert!(matches!(short_help, ParseOutcome::Help(_)));

        let version = parse_args(["--version"]).expect("parse --version");
        match version {
            ParseOutcome::Version(v) => assert!(v.starts_with("krystal ")),
            other => panic!("expected Version, got {other:?}"),
        }
    }

    #[test]
    fn parse_all_subcommands() {
        let theme_set = parse_args(["--json", "theme", "set", "frutiger-aero"]).unwrap();
        assert_eq!(
            theme_set,
            ParseOutcome::Run(CliArgs {
                json: true,
                command: Command::Theme(ThemeCommand::Set {
                    preset: "frutiger-aero".to_string()
                }),
            })
        );

        let plugin_list = parse_args(["plugin", "list", "--slot", "kicker-applet"]).unwrap();
        assert_eq!(
            plugin_list,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Plugin(PluginCommand::List {
                    slot: Some(PluginSlot::KickerApplet)
                }),
            })
        );

        let window_tile = parse_args(["window", "tile", "42", "master_stack"]).unwrap();
        assert_eq!(
            window_tile,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Window(WindowCommand::Tile {
                    window_id: Some(42),
                    direction: TileDirection::MasterStack
                }),
            })
        );

        let ai_ask = parse_args(["ai", "ask", "tile my windows"]).unwrap();
        assert_eq!(
            ai_ask,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Ai(AiCommand::Ask {
                    prompt: "tile my windows".to_string()
                }),
            })
        );

        let update = parse_args(["update", "--dry-run"]).unwrap();
        assert_eq!(
            update,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Update { dry_run: true },
            })
        );

        let snap = parse_args(["snapshot"]).unwrap();
        assert_eq!(
            snap,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Snapshot {
                    dir: None,
                    list: false
                },
            })
        );

        let rollback = parse_args(["rollback", "20261229T041500Z-000"]).unwrap();
        assert_eq!(
            rollback,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Rollback {
                    id: Some("20261229T041500Z-000".to_string()),
                    dir: None
                },
            })
        );
    }

    #[test]
    fn parse_errors_on_invalid_inputs() {
        assert_eq!(
            parse_args::<[&str; 0], &str>([]),
            Err(CliParseError::MissingCommand)
        );
        assert!(matches!(
            parse_args(["unknown"]),
            Err(CliParseError::UnknownCommand(_))
        ));
        assert!(matches!(
            parse_args(["theme", "set"]),
            Err(CliParseError::MissingArgument("preset"))
        ));
        assert!(matches!(
            parse_args(["window", "tile", "diagonal"]),
            Err(CliParseError::InvalidValue { .. })
        ));
    }

    #[test]
    fn theme_set_syncs_external_configs_and_notifies_ipc() {
        let env = TempEnv::new("theme-set");
        let plastik = ThemeManifest::plastik_2026();
        let aero = make_preset("frutiger-aero", "Frutiger Aero");
        write_preset(&env.ctx.themes_dir, &plastik);
        write_preset(&env.ctx.themes_dir, &aero);

        let sock_path = env.ctx.runtime_dir.join("compositor.sock");
        let listener = UnixListener::bind(&sock_path).expect("bind mock compositor socket");
        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept notification");
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read notification");
            serde_json::from_str::<IpcNotification>(line.trim()).expect("parse IpcNotification")
        });

        let out =
            run(["--json", "theme", "set", "frutiger-aero"], &env.ctx).expect("theme set succeeds");
        let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON output");
        assert_eq!(parsed["kind"], "theme_set");
        assert_eq!(parsed["theme_id"], "frutiger-aero");
        assert!(
            env.ctx
                .config_dir
                .join("alacritty/krystal-theme.toml")
                .is_file()
        );
        assert!(env.ctx.config_dir.join("gtk-4.0/gtk.css").is_file());
        assert!(env.ctx.config_dir.join("krystal/wallpaper.toml").is_file());

        let notif = handle.join().expect("mock listener thread");
        assert_eq!(notif.method, "theme.reloaded");
        assert_eq!(notif.params.as_ref().unwrap()["theme_id"], "frutiger-aero");
    }

    #[test]
    fn plugin_install_validates_manifest() {
        let env = TempEnv::new("plugin-install");

        // Valid plugin directory
        let valid_src = env.root.join("src-valid-plugin");
        fs::create_dir_all(&valid_src).unwrap();
        fs::write(
            valid_src.join("plugin.toml"),
            r#"
[plugin]
id = "org.krystal.clock"
name = "Analog Clock"
version = "0.2.0"
icon = "clock"
description = "Classic KDE 3.5 clock applet"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./clock-applet"
"#,
        )
        .unwrap();

        let out = run(["plugin", "install", valid_src.to_str().unwrap()], &env.ctx)
            .expect("valid plugin install succeeds");
        assert!(out.contains("org.krystal.clock"));
        assert!(
            env.ctx
                .plugins_dir
                .join("org.krystal.clock/plugin.toml")
                .is_file()
        );

        let list_out = run(["--json", "plugin", "list"], &env.ctx).expect("plugin list");
        let list_json: serde_json::Value = serde_json::from_str(&list_out).unwrap();
        assert_eq!(list_json["plugins"].as_array().unwrap().len(), 1);

        // Invalid plugin.toml (empty plugin.id)
        let invalid_src = env.root.join("src-invalid-plugin");
        fs::create_dir_all(&invalid_src).unwrap();
        fs::write(
            invalid_src.join("plugin.toml"),
            r#"
[plugin]
id = ""
name = "Broken"
version = "0.1.0"
icon = "error"
description = "Invalid id"

[extension]
slot = "kicker_applet"
runtime = "process"
entrypoint = "./broken"
"#,
        )
        .unwrap();

        let err = run(
            ["plugin", "install", invalid_src.to_str().unwrap()],
            &env.ctx,
        )
        .expect_err("invalid plugin.toml must be rejected");
        assert!(err.to_string().contains("invalid plugin.toml"));
    }

    #[test]
    fn window_ipc_and_ai_ask_round_trip() {
        let env = TempEnv::new("ipc-round-trip");

        // Mock compositor.sock
        let comp_sock = env.ctx.runtime_dir.join("compositor.sock");
        let comp_listener = UnixListener::bind(&comp_sock).unwrap();
        let comp_thread = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = comp_listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: IpcRequest = serde_json::from_str(line.trim()).unwrap();
                let resp = match req.method.as_str() {
                    "compositor.window.list" => IpcResponse::ok(
                        req.id,
                        json!({
                            "windows": [{
                                "id": 7,
                                "app_id": "alacritty",
                                "title": "Terminal",
                                "workspace": 1,
                                "focused": true,
                                "floating": false,
                                "x": 0,
                                "y": 0,
                                "width": 1280,
                                "height": 720,
                                "scale_factor": 1.0
                            }]
                        }),
                    ),
                    "compositor.window.tile" => IpcResponse::ok(
                        req.id,
                        json!({
                            "tiled": true
                        }),
                    ),
                    other => panic!("unexpected method {other}"),
                };
                let payload = serde_json::to_string(&resp).unwrap();
                writeln!(stream, "{payload}").unwrap();
            }
        });

        let list_out = run(["--json", "window", "list"], &env.ctx).unwrap();
        let list_json: serde_json::Value = serde_json::from_str(&list_out).unwrap();
        assert_eq!(list_json["windows"][0]["id"], 7);

        let tile_out = run(["window", "tile", "7", "left"], &env.ctx).unwrap();
        assert!(tile_out.contains("Window 7 tile Left: ok"));
        comp_thread.join().unwrap();

        // Mock ai-hub.sock
        let ai_sock = env.ctx.runtime_dir.join("ai-hub.sock");
        let ai_listener = UnixListener::bind(&ai_sock).unwrap();
        let ai_thread = thread::spawn(move || {
            let (mut stream, _) = ai_listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: IpcRequest = serde_json::from_str(line.trim()).unwrap();
            assert_eq!(req.method, "ai.ask");
            assert_eq!(req.params["prompt"], "summarize desktop");
            let resp = IpcResponse::ok(req.id, json!({ "answer": "All services healthy." }));
            writeln!(stream, "{}", serde_json::to_string(&resp).unwrap()).unwrap();
        });

        let ai_out = run(["ai", "ask", "summarize desktop"], &env.ctx).unwrap();
        assert_eq!(ai_out, "All services healthy.");
        ai_thread.join().unwrap();
    }

    #[test]
    fn snapshot_and_rollback_round_trip() {
        let env = TempEnv::new("snapshot-rollback");
        let plastik = ThemeManifest::plastik_2026();
        let aero = make_preset("frutiger-aero", "Frutiger Aero");
        write_preset(&env.ctx.themes_dir, &plastik);
        write_preset(&env.ctx.themes_dir, &aero);

        // Apply initial theme `plastik`
        run(["theme", "set", "plastik"], &env.ctx).expect("set plastik");
        let alacritty_cfg = env.ctx.config_dir.join("alacritty/krystal-theme.toml");
        let initial_alacritty = fs::read_to_string(&alacritty_cfg).unwrap();
        assert!(initial_alacritty.contains("plastik"));

        // Take snapshot
        let snap_json = run(["--json", "snapshot"], &env.ctx).expect("create snapshot");
        let snap_val: serde_json::Value = serde_json::from_str(&snap_json).unwrap();
        let snap_id = snap_val["id"].as_str().unwrap().to_string();
        assert_eq!(snap_val["active_theme"], "plastik-2026");

        // Switch theme to `frutiger-aero` (mutating config & active-theme.json)
        run(["theme", "set", "frutiger-aero"], &env.ctx).expect("set aero");
        let modified_alacritty = fs::read_to_string(&alacritty_cfg).unwrap();
        assert!(modified_alacritty.contains("frutiger-aero"));
        assert_ne!(initial_alacritty, modified_alacritty);

        // Rollback by ID
        let rb_json = run(["--json", "rollback", &snap_id], &env.ctx).expect("rollback");
        let rb_val: serde_json::Value = serde_json::from_str(&rb_json).unwrap();
        assert_eq!(rb_val["snapshot_id"], snap_id);
        assert_eq!(rb_val["active_theme"], "plastik-2026");

        let restored_alacritty = fs::read_to_string(&alacritty_cfg).unwrap();
        assert_eq!(restored_alacritty, initial_alacritty);

        // Also verify `theme list` sees `plastik-2026` as active again
        let themes_json = run(["--json", "theme", "list"], &env.ctx).unwrap();
        let themes_val: serde_json::Value = serde_json::from_str(&themes_json).unwrap();
        assert_eq!(themes_val["active_theme"], "plastik-2026");
    }

    #[test]
    fn update_dry_run_plans_steps() {
        let env = TempEnv::new("update-dry-run");
        let plastik = ThemeManifest::plastik_2026();
        write_preset(&env.ctx.themes_dir, &plastik);
        run(["theme", "set", "plastik"], &env.ctx).unwrap();

        let out = run(["--json", "update", "--dry-run"], &env.ctx).unwrap();
        let val: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(val["dry_run"], true);
        let steps = val["steps"].as_array().unwrap();
        assert!(
            steps
                .iter()
                .any(|s| s["target"] == "theme:plastik-2026" && s["status"] == "planned")
        );
    }

    #[test]
    fn dictation_cli_parsing_supports_all_subcommands() {
        assert_eq!(
            parse_args(["dictation", "start"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dictation(DictationCommand::Start),
            })
        );
        assert_eq!(
            parse_args(["dictation", "stop"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dictation(DictationCommand::Stop),
            })
        );
        assert_eq!(
            parse_args(["dictation", "toggle"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dictation(DictationCommand::Toggle),
            })
        );
        assert_eq!(
            parse_args(["--json", "dictation", "status"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: true,
                command: Command::Dictation(DictationCommand::Status),
            })
        );
        assert_eq!(
            parse_args(["dictation", "read"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dictation(DictationCommand::Read),
            })
        );
        assert_eq!(
            parse_args(["dictation", "transcribe", "/tmp/voice.wav"]).unwrap(),
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dictation(DictationCommand::Transcribe {
                    file: PathBuf::from("/tmp/voice.wav"),
                }),
            })
        );

        assert!(matches!(
            parse_args(["dictation"]).unwrap_err(),
            CliParseError::MissingArgument(_)
        ));
        assert!(matches!(
            parse_args(["dictation", "transcribe"]).unwrap_err(),
            CliParseError::MissingArgument("file")
        ));
    }

    #[test]
    fn dictation_execute_with_mock_client_covers_all_actions() {
        use ai_hub::dictation::{DictationPhase, MockDictationRunner, SuperwhisperClient};
        use std::sync::Arc;

        let runner = Arc::new(MockDictationRunner::stateful(
            DictationPhase::Idle,
            Some("hello world"),
        ));
        let client = SuperwhisperClient::with_runner(runner);

        let st = commands::execute_dictation_with_client(&DictationCommand::Status, &client)
            .expect("status");
        assert!(st.format_human().contains("phase=idle"));

        let tog = commands::execute_dictation_with_client(&DictationCommand::Toggle, &client)
            .expect("toggle");
        assert!(tog.format_human().contains("phase=recording"));

        let read = commands::execute_dictation_with_client(&DictationCommand::Read, &client)
            .expect("read");
        assert_eq!(read.format_human(), "hello world");

        let tr = commands::execute_dictation_with_client(
            &DictationCommand::Transcribe {
                file: PathBuf::from("/tmp/clip.wav"),
            },
            &client,
        )
        .expect("transcribe");
        assert_eq!(
            tr.format_human(),
            "/tmp/clip.wav: transcribed:/tmp/clip.wav"
        );
    }

    #[test]
    fn dictation_plugin_run_py_renders_valid_widget_node() {
        use std::io::Write;
        use std::process::{Command as ProcCommand, Stdio};

        let plugin_dir =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dictation-superwhisper");
        let manifest_str =
            fs::read_to_string(plugin_dir.join("plugin.toml")).expect("read plugin.toml");
        let manifest =
            plugin_host::PluginManifest::from_toml_str(&manifest_str).expect("valid plugin.toml");
        assert_eq!(
            manifest.extension.slot,
            plugin_host::PluginSlot::KickerApplet
        );

        let mut child = ProcCommand::new("python3")
            .arg(plugin_dir.join("run.py"))
            .env("SUPERWHISPER_BIN", "/nonexistent/superwhisper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn run.py");

        {
            let stdin = child.stdin.as_mut().expect("stdin");
            writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"render"}}"#).unwrap();
        }
        let output = child.wait_with_output().expect("wait run.py");
        assert!(output.status.success());

        let stdout = String::from_utf8_lossy(&output.stdout);
        let resp: serde_json::Value =
            serde_json::from_str(stdout.trim()).expect("jsonrpc response");
        assert_eq!(resp["id"], 1);
        let widget: plugin_host::WidgetNode =
            serde_json::from_value(resp["result"].clone()).expect("valid WidgetNode");
        match widget {
            plugin_host::WidgetNode::Row { children, .. } => {
                assert_eq!(children.len(), 3);
            }
            other => panic!("expected Row WidgetNode, got {other:?}"),
        }
    }

    #[test]
    fn parse_control_command_and_dry_run() {
        let parsed = parse_args(["control", "appearance"]).expect("parse control appearance");
        assert_eq!(
            parsed,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Control {
                    section: Some("appearance".to_string()),
                    dry_run: false,
                },
            })
        );

        let parsed_default = parse_args(["control"]).expect("parse control without section");
        assert_eq!(
            parsed_default,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Control {
                    section: None,
                    dry_run: false,
                },
            })
        );

        let env = TempEnv::new("control-dry-run");
        let output = run(["--json", "control", "appearance", "--dry-run"], &env.ctx)
            .expect("run control dry-run");
        let json: serde_json::Value = serde_json::from_str(&output).expect("valid json");
        assert_eq!(json["kind"], "control_launch");
        assert_eq!(json["section"], "appearance");
        assert_eq!(json["dry_run"], true);
        assert_eq!(json["args"], json!(["--section", "appearance"]));
    }

    #[test]
    fn dispatch_ipc_round_trip() {
        let env = TempEnv::new("dispatch-ipc");
        let comp_sock = env.ctx.runtime_dir.join("compositor.sock");
        let comp_listener = UnixListener::bind(&comp_sock).unwrap();

        let comp_thread = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = comp_listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let req: IpcRequest = serde_json::from_str(line.trim()).unwrap();
                assert_eq!(req.method, "compositor.dispatch");
                let action = req.params["action"].as_str().unwrap().to_string();
                let args = req.params["args"].clone();
                let resp = IpcResponse::ok(
                    req.id,
                    json!({
                        "dispatched": true,
                        "action": action,
                        "args": args,
                        "visible": true,
                    }),
                );
                let payload = serde_json::to_string(&resp).unwrap();
                writeln!(stream, "{payload}").unwrap();
            }
        });

        let human_out = run(["dispatch", "toggle_scratchpad"], &env.ctx).unwrap();
        assert_eq!(human_out, "Dispatched 'toggle_scratchpad': ok");

        let json_out = run(["--json", "dispatch", "workspace", "4"], &env.ctx).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json_out).unwrap();
        assert_eq!(parsed["kind"], "dispatch");
        assert_eq!(parsed["action"], "workspace");
        assert_eq!(parsed["args"], json!(["4"]));
        assert_eq!(parsed["result"]["dispatched"], true);

        comp_thread.join().unwrap();
    }

    #[test]
    fn parse_and_run_doctor_json() {
        let parsed = parse_args(["doctor"]).expect("parse doctor");
        assert_eq!(
            parsed,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Doctor,
            })
        );

        let env = TempEnv::new("doctor-json");
        let output = run(["doctor", "--json"], &env.ctx).expect("run doctor --json");
        let json: serde_json::Value = serde_json::from_str(&output).expect("valid doctor json");
        assert_eq!(json["kind"], "doctor");
        assert!(json["overall_status"].is_string());
        let checks = json["checks"].as_array().expect("checks array");
        assert_eq!(checks.len(), 7);
        for check in checks {
            assert!(check["id"].is_string());
            assert!(matches!(
                check["status"].as_str(),
                Some("ok" | "warn" | "fail")
            ));
        }
    }
}
