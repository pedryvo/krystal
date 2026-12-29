//! Opinionated command-line parser for `krystal`.

use std::path::PathBuf;

use krystal_protocol::domain::{PluginSlot, TileDirection};
use thiserror::Error;

/// Errors produced while parsing `krystal` CLI arguments.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum CliParseError {
    #[error("missing command; run `krystal --help` for usage")]
    MissingCommand,

    #[error("unknown flag '{0}'")]
    UnknownFlag(String),

    #[error("unknown command '{0}'; run `krystal --help` for usage")]
    UnknownCommand(String),

    #[error("missing required argument '{0}'")]
    MissingArgument(&'static str),

    #[error("invalid value '{value}' for '{flag}': {reason}")]
    InvalidValue {
        flag: &'static str,
        value: String,
        reason: String,
    },

    #[error("unexpected positional argument '{0}'")]
    UnexpectedArgument(String),
}

/// Result of parsing CLI arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome {
    /// Execute the parsed command.
    Run(CliArgs),
    /// Print help text and exit 0.
    Help(String),
    /// Print version string and exit 0.
    Version(String),
}

/// Top-level parsed arguments for `krystal`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    pub json: bool,
    pub command: Command,
}

/// Top-level `krystal` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Theme(ThemeCommand),
    Plugin(PluginCommand),
    Window(WindowCommand),
    Workspace(WorkspaceCommand),
    Dispatch {
        action: String,
        args: Vec<String>,
    },
    Ai(AiCommand),
    Dictation(DictationCommand),
    Control {
        section: Option<String>,
        dry_run: bool,
    },
    Update {
        dry_run: bool,
    },
    Snapshot {
        dir: Option<PathBuf>,
        list: bool,
    },
    Rollback {
        id: Option<String>,
        dir: Option<PathBuf>,
    },
    Doctor,
}

/// `krystal theme` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThemeCommand {
    List,
    Set { preset: String },
}

/// `krystal plugin` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginCommand {
    List { slot: Option<PluginSlot> },
    Install { source: String, enable: bool },
}

/// `krystal window` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowCommand {
    List {
        workspace: Option<u32>,
    },
    Tile {
        window_id: Option<u64>,
        direction: TileDirection,
    },
}

/// `krystal workspace` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkspaceCommand {
    Switch { workspace: u32 },
    Anim { animation: String },
}

/// `krystal ai` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiCommand {
    Ask { prompt: String },
}

/// `krystal dictation` subcommands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DictationCommand {
    Start,
    Stop,
    Toggle,
    Status,
    Read,
    Transcribe { file: PathBuf },
}

/// Returns the formatted `--help` text for `krystal`.
#[must_use]
pub fn help_text() -> String {
    format!(
        "krystal {version} — KDE 3.5-inspired Wayland desktop CLI\n\
         \n\
         USAGE:\n\
         \x20 krystal [GLOBAL FLAGS] <COMMAND> [ARGS]\n\
         \n\
         GLOBAL FLAGS:\n\
         \x20 -h, --help       Print this help message\n\
         \x20 -V, --version    Print version information\n\
         \x20     --json       Emit machine-readable JSON output\n\
         \n\
         COMMANDS:\n\
         \x20 theme list                       List available theme presets\n\
         \x20 theme set <preset>               Validate preset, sync external configs, and notify IPC\n\
         \x20 plugin list [--slot <slot>]      List installed plugins\n\
         \x20 plugin install <path-or-repo>    Validate plugin.toml and install plugin\n\
         \x20 window list [--workspace <n>]    List open windows via compositor IPC\n\
         \x20 workspace switch <n>             Switch active virtual desktop\n\
         \x20 workspace anim <style>           Set desktop switch animation (slide|cube|fade|zoom|instant)\n\
         \x20 window tile [<id>] <direction>   Tile window (left|right|up|down|grid|master_stack)\n\
         \x20 dispatch <action> [args...]      Dispatch a compositor action over IPC\n\
         \x20 ai ask \"<prompt>\"                Send a prompt to ai-hub over IPC/MCP\n\
         \x20 dictation <subcommand>           Control Superwhisper dictation (start|stop|toggle|status|read|transcribe <file>)\n\
         \x20 control [section] [--dry-run]    Launch Krystal Control Center (optionally at section)\n\
         \x20 update [--dry-run]               Orchestrate system, plugin, and theme updates\n\
         \x20 snapshot [--dir <path>] [--list] Create or list config & theme snapshots\n\
         \x20 rollback [id] [--dir <path>]     Restore a snapshot (defaults to latest)\n\
         \x20 doctor                           Run system health diagnostics (DRM, IPC, PipeWire, fonts)\n\
         \x20 init                             Initialize default config, theme, and keybindings\n\
         \x20 webapp create <name> <url>       Create a standalone desktop web app (.desktop)\n\
         \x20 shot <area|window|full>          Capture a screenshot and copy it to the clipboard\n\
         \x20 record <start|stop|gif>          Record screen video or GIF\n",
        version = env!("CARGO_PKG_VERSION")
    )
}

/// Returns the `--version` string for `krystal`.
#[must_use]
pub fn version_text() -> String {
    format!("krystal {}", env!("CARGO_PKG_VERSION"))
}

/// Parses an iterator of CLI arguments (excluding `argv[0]`).
pub fn parse_args<I, S>(args: I) -> Result<ParseOutcome, CliParseError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let raw: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut json = false;
    let mut positionals = Vec::new();
    let mut i = 0;

    // Extract global flags that may appear anywhere before/around commands,
    // while preserving subcommand-specific flags in `positionals`.
    while i < raw.len() {
        match raw[i].as_str() {
            "-h" | "--help" => return Ok(ParseOutcome::Help(help_text())),
            "-V" | "--version" => return Ok(ParseOutcome::Version(version_text())),
            "--json" => json = true,
            _ => positionals.push(raw[i].clone()),
        }
        i += 1;
    }

    if positionals.is_empty() {
        return Err(CliParseError::MissingCommand);
    }

    let cmd_name = positionals[0].as_str();
    let rest = &positionals[1..];

    let command = match cmd_name {
        "theme" => Command::Theme(parse_theme(rest)?),
        "plugin" => Command::Plugin(parse_plugin(rest)?),
        "window" => Command::Window(parse_window(rest)?),
        "workspace" => Command::Workspace(parse_workspace(rest)?),
        "dispatch" => parse_dispatch(rest)?,
        "ai" => Command::Ai(parse_ai(rest)?),
        "dictation" => Command::Dictation(parse_dictation(rest)?),
        "control" => parse_control(rest)?,
        "update" => parse_update(rest)?,
        "snapshot" => parse_snapshot(rest)?,
        "rollback" => parse_rollback(rest)?,
        "doctor" => {
            ensure_no_extra(rest)?;
            Command::Doctor
        }
        other if other.starts_with('-') => {
            return Err(CliParseError::UnknownFlag(other.to_string()));
        }
        other => return Err(CliParseError::UnknownCommand(other.to_string())),
    };

    Ok(ParseOutcome::Run(CliArgs { json, command }))
}

fn parse_theme(args: &[String]) -> Result<ThemeCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument(
            "theme subcommand (list|set)",
        ));
    };
    match sub {
        "list" => {
            ensure_no_extra(&args[1..])?;
            Ok(ThemeCommand::List)
        }
        "set" => {
            let Some(preset) = args.get(1) else {
                return Err(CliParseError::MissingArgument("preset"));
            };
            if preset.starts_with('-') {
                return Err(CliParseError::UnknownFlag(preset.clone()));
            }
            ensure_no_extra(&args[2..])?;
            Ok(ThemeCommand::Set {
                preset: preset.clone(),
            })
        }
        other => Err(CliParseError::UnknownCommand(format!("theme {other}"))),
    }
}

fn parse_plugin(args: &[String]) -> Result<PluginCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument(
            "plugin subcommand (list|install)",
        ));
    };
    match sub {
        "list" => {
            let mut slot = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--slot" => {
                        let val = args
                            .get(i + 1)
                            .ok_or(CliParseError::MissingArgument("--slot <slot>"))?;
                        slot = Some(parse_plugin_slot(val)?);
                        i += 2;
                    }
                    other if other.starts_with('-') => {
                        return Err(CliParseError::UnknownFlag(other.to_string()));
                    }
                    other => {
                        return Err(CliParseError::UnexpectedArgument(other.to_string()));
                    }
                }
            }
            Ok(PluginCommand::List { slot })
        }
        "install" => {
            let mut source: Option<String> = None;
            let mut enable = true;
            for arg in &args[1..] {
                match arg.as_str() {
                    "--disable" => enable = false,
                    other if other.starts_with('-') => {
                        return Err(CliParseError::UnknownFlag(other.to_string()));
                    }
                    other => {
                        if source.is_some() {
                            return Err(CliParseError::UnexpectedArgument(other.to_string()));
                        }
                        source = Some(other.to_string());
                    }
                }
            }
            let source = source.ok_or(CliParseError::MissingArgument("path-or-repo"))?;
            Ok(PluginCommand::Install { source, enable })
        }
        other => Err(CliParseError::UnknownCommand(format!("plugin {other}"))),
    }
}

fn parse_window(args: &[String]) -> Result<WindowCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument(
            "window subcommand (list|tile)",
        ));
    };
    match sub {
        "list" => {
            let mut workspace = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--workspace" => {
                        let val = args
                            .get(i + 1)
                            .ok_or(CliParseError::MissingArgument("--workspace <n>"))?;
                        let parsed =
                            val.parse::<u32>()
                                .map_err(|e| CliParseError::InvalidValue {
                                    flag: "--workspace",
                                    value: val.clone(),
                                    reason: e.to_string(),
                                })?;
                        workspace = Some(parsed);
                        i += 2;
                    }
                    other if other.starts_with('-') => {
                        return Err(CliParseError::UnknownFlag(other.to_string()));
                    }
                    other => {
                        return Err(CliParseError::UnexpectedArgument(other.to_string()));
                    }
                }
            }
            Ok(WindowCommand::List { workspace })
        }
        "tile" => {
            let rest = &args[1..];
            for arg in rest {
                if arg.starts_with('-') {
                    return Err(CliParseError::UnknownFlag(arg.clone()));
                }
            }
            match rest {
                [] => Err(CliParseError::MissingArgument("direction")),
                [dir] => Ok(WindowCommand::Tile {
                    window_id: None,
                    direction: parse_tile_direction(dir)?,
                }),
                [id_str, dir] => {
                    let window_id =
                        id_str
                            .parse::<u64>()
                            .map_err(|e| CliParseError::InvalidValue {
                                flag: "window_id",
                                value: id_str.clone(),
                                reason: e.to_string(),
                            })?;
                    Ok(WindowCommand::Tile {
                        window_id: Some(window_id),
                        direction: parse_tile_direction(dir)?,
                    })
                }
                [_, _, extra, ..] => Err(CliParseError::UnexpectedArgument(extra.clone())),
            }
        }
        other => Err(CliParseError::UnknownCommand(format!("window {other}"))),
    }
}

fn parse_ai(args: &[String]) -> Result<AiCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument("ai subcommand (ask)"));
    };
    match sub {
        "ask" => {
            let prompt_parts: Vec<&str> = args[1..].iter().map(String::as_str).collect();
            if prompt_parts.is_empty() {
                return Err(CliParseError::MissingArgument("prompt"));
            }
            if let Some(flag) = prompt_parts.iter().find(|s| s.starts_with('-')) {
                return Err(CliParseError::UnknownFlag((*flag).to_string()));
            }
            Ok(AiCommand::Ask {
                prompt: prompt_parts.join(" "),
            })
        }
        other => Err(CliParseError::UnknownCommand(format!("ai {other}"))),
    }
}

fn parse_dictation(args: &[String]) -> Result<DictationCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument(
            "dictation subcommand (start|stop|toggle|status|read|transcribe)",
        ));
    };
    match sub {
        "start" => {
            ensure_no_extra(&args[1..])?;
            Ok(DictationCommand::Start)
        }
        "stop" => {
            ensure_no_extra(&args[1..])?;
            Ok(DictationCommand::Stop)
        }
        "toggle" => {
            ensure_no_extra(&args[1..])?;
            Ok(DictationCommand::Toggle)
        }
        "status" => {
            ensure_no_extra(&args[1..])?;
            Ok(DictationCommand::Status)
        }
        "read" => {
            ensure_no_extra(&args[1..])?;
            Ok(DictationCommand::Read)
        }
        "transcribe" => {
            let Some(file) = args.get(1) else {
                return Err(CliParseError::MissingArgument("file"));
            };
            if file.starts_with('-') {
                return Err(CliParseError::UnknownFlag(file.clone()));
            }
            ensure_no_extra(&args[2..])?;
            Ok(DictationCommand::Transcribe {
                file: PathBuf::from(file),
            })
        }
        other => Err(CliParseError::UnknownCommand(format!("dictation {other}"))),
    }
}

fn parse_control(args: &[String]) -> Result<Command, CliParseError> {
    let mut section = None;
    let mut dry_run = false;
    for arg in args {
        match arg.as_str() {
            "--dry-run" | "-n" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(CliParseError::UnknownFlag(other.to_string()));
            }
            other => {
                if section.is_some() {
                    return Err(CliParseError::UnexpectedArgument(other.to_string()));
                }
                section = Some(other.to_string());
            }
        }
    }
    Ok(Command::Control { section, dry_run })
}

fn parse_update(args: &[String]) -> Result<Command, CliParseError> {
    let mut dry_run = false;
    for arg in args {
        match arg.as_str() {
            "--dry-run" | "-n" => dry_run = true,
            other if other.starts_with('-') => {
                return Err(CliParseError::UnknownFlag(other.to_string()));
            }
            other => return Err(CliParseError::UnexpectedArgument(other.to_string())),
        }
    }
    Ok(Command::Update { dry_run })
}

fn parse_snapshot(args: &[String]) -> Result<Command, CliParseError> {
    let mut dir = None;
    let mut list = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--list" => {
                list = true;
                i += 1;
            }
            "--dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or(CliParseError::MissingArgument("--dir <path>"))?;
                dir = Some(PathBuf::from(val));
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(CliParseError::UnknownFlag(other.to_string()));
            }
            other => return Err(CliParseError::UnexpectedArgument(other.to_string())),
        }
    }
    Ok(Command::Snapshot { dir, list })
}

fn parse_rollback(args: &[String]) -> Result<Command, CliParseError> {
    let mut id = None;
    let mut dir = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or(CliParseError::MissingArgument("--dir <path>"))?;
                dir = Some(PathBuf::from(val));
                i += 2;
            }
            other if other.starts_with('-') => {
                return Err(CliParseError::UnknownFlag(other.to_string()));
            }
            other => {
                if id.is_some() {
                    return Err(CliParseError::UnexpectedArgument(other.to_string()));
                }
                id = Some(other.to_string());
                i += 1;
            }
        }
    }
    Ok(Command::Rollback { id, dir })
}

fn ensure_no_extra(args: &[String]) -> Result<(), CliParseError> {
    if let Some(first) = args.first() {
        if first.starts_with('-') {
            return Err(CliParseError::UnknownFlag(first.clone()));
        }
        return Err(CliParseError::UnexpectedArgument(first.clone()));
    }
    Ok(())
}

fn parse_plugin_slot(value: &str) -> Result<PluginSlot, CliParseError> {
    match value {
        "kicker-applet" | "kicker_applet" => Ok(PluginSlot::KickerApplet),
        "krunner-provider" | "krunner_provider" => Ok(PluginSlot::KrunnerProvider),
        "files-action" | "files_action" => Ok(PluginSlot::FilesAction),
        "amarok-panel" | "amarok_panel" => Ok(PluginSlot::AmarokPanel),
        _ => Err(CliParseError::InvalidValue {
            flag: "--slot",
            value: value.to_string(),
            reason: "expected kicker-applet, krunner-provider, files-action, or amarok-panel"
                .to_string(),
        }),
    }
}

fn parse_tile_direction(value: &str) -> Result<TileDirection, CliParseError> {
    match value {
        "left" => Ok(TileDirection::Left),
        "right" => Ok(TileDirection::Right),
        "up" => Ok(TileDirection::Up),
        "down" => Ok(TileDirection::Down),
        "grid" => Ok(TileDirection::Grid),
        "master_stack" | "master-stack" => Ok(TileDirection::MasterStack),
        _ => Err(CliParseError::InvalidValue {
            flag: "direction",
            value: value.to_string(),
            reason: "expected left, right, up, down, grid, or master_stack".to_string(),
        }),
    }
}

fn parse_workspace(args: &[String]) -> Result<WorkspaceCommand, CliParseError> {
    let Some(sub) = args.first().map(String::as_str) else {
        return Err(CliParseError::MissingArgument(
            "workspace subcommand (switch|anim)",
        ));
    };
    match sub {
        "switch" => {
            let Some(ws_str) = args.get(1) else {
                return Err(CliParseError::MissingArgument("<desktop>"));
            };
            let workspace = ws_str
                .parse::<u32>()
                .map_err(|_| CliParseError::InvalidValue {
                    flag: "workspace",
                    value: ws_str.clone(),
                    reason: "expected positive integer desktop number".to_string(),
                })?;
            ensure_no_extra(&args[2..])?;
            Ok(WorkspaceCommand::Switch { workspace })
        }
        "anim" => {
            let Some(anim) = args.get(1) else {
                return Err(CliParseError::MissingArgument(
                    "<slide|cube|fade|zoom|instant>",
                ));
            };
            if anim.starts_with('-') {
                return Err(CliParseError::UnknownFlag(anim.clone()));
            }
            ensure_no_extra(&args[2..])?;
            Ok(WorkspaceCommand::Anim {
                animation: anim.clone(),
            })
        }
        other if other.starts_with('-') => Err(CliParseError::UnknownFlag(other.to_string())),
        other => Err(CliParseError::UnknownCommand(format!("workspace {other}"))),
    }
}

fn parse_dispatch(args: &[String]) -> Result<Command, CliParseError> {
    let Some(action) = args.first() else {
        return Err(CliParseError::MissingArgument("<action> [args...]"));
    };
    if action.starts_with('-') {
        return Err(CliParseError::UnknownFlag(action.clone()));
    }
    Ok(Command::Dispatch {
        action: action.clone(),
        args: args[1..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dispatch_with_and_without_args() {
        let outcome = parse_args(["dispatch", "toggle_scratchpad"]).unwrap();
        assert_eq!(
            outcome,
            ParseOutcome::Run(CliArgs {
                json: false,
                command: Command::Dispatch {
                    action: "toggle_scratchpad".to_string(),
                    args: Vec::new(),
                },
            })
        );

        let outcome_with_args = parse_args(["--json", "dispatch", "workspace", "3"]).unwrap();
        assert_eq!(
            outcome_with_args,
            ParseOutcome::Run(CliArgs {
                json: true,
                command: Command::Dispatch {
                    action: "workspace".to_string(),
                    args: vec!["3".to_string()],
                },
            })
        );

        let missing = parse_args(["dispatch"]).unwrap_err();
        assert_eq!(
            missing,
            CliParseError::MissingArgument("<action> [args...]")
        );
    }
}
