//! `kde35-terminal` — Konsole 3.5-inspired Wayland terminal emulator binary.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use app_utils::registry::resolve_theme_manifest;
use app_utils::terminal::KonsoleApp;
use theme_engine::{WindowApp, WindowHost};

#[derive(Debug, PartialEq)]
struct TerminalCli {
    headless: bool,
    cmd: Option<String>,
    scale: f32,
    theme_path: Option<PathBuf>,
    help: bool,
}

impl Default for TerminalCli {
    fn default() -> Self {
        Self {
            headless: false,
            cmd: None,
            scale: 1.0,
            theme_path: None,
            help: false,
        }
    }
}

fn parse_args<I>(args: I) -> Result<TerminalCli>
where
    I: IntoIterator<Item = String>,
{
    let mut cli = TerminalCli::default();
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                cli.help = true;
                return Ok(cli);
            }
            "--headless" => cli.headless = true,
            "--cmd" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--cmd requires a shell or command argument"))?;
                cli.cmd = Some(raw);
            }
            "--scale" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--scale requires a numeric argument"))?;
                let scale = raw
                    .parse::<f32>()
                    .map_err(|e| anyhow::anyhow!("invalid --scale value '{raw}': {e}"))?;
                if !scale.is_finite() || scale <= 0.0 {
                    bail!("invalid --scale value '{raw}': must be > 0.0");
                }
                cli.scale = scale;
            }
            "--theme" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--theme requires a file path argument"))?;
                cli.theme_path = Some(PathBuf::from(raw));
            }
            other => {
                bail!("unknown argument '{other}'. Run `kde35-terminal --help` for usage.");
            }
        }
    }

    Ok(cli)
}

fn format_help() -> &'static str {
    "kde35-terminal — Krystal Konsole 3.5-inspired Wayland terminal emulator\n\n\
     USAGE:\n\
     \tkde35-terminal [--headless] [--cmd <shell>] [--scale <f32>] [--theme <path>]\n\
     \tkde35-terminal --help\n\n\
     OPTIONS:\n\
     \t--headless       Render one frame offscreen and exit\n\
     \t--cmd <shell>    Shell or command to run inside the PTY (default: $SHELL or /bin/sh)\n\
     \t--scale <f32>    Display scale factor for headless mode (default: 1.0)\n\
     \t--theme <path>   Path to a theme-engine .toml manifest\n\
     \t-h, --help       Show this help message\n"
}

fn run() -> Result<()> {
    let cli = parse_args(std::env::args().skip(1))?;
    if cli.help {
        print!("{}", format_help());
        return Ok(());
    }

    let manifest = resolve_theme_manifest(cli.theme_path.as_ref())?;
    let mut app = KonsoleApp::new(manifest, cli.cmd);

    if cli.headless {
        let (w, h) = app.initial_size();
        let pixmap = WindowHost::render_once_headless(&mut app, w, h, cli.scale)?;
        println!(
            "kde35-terminal: Krystal Konsole [headless {}x{} scale={:.2}]",
            pixmap.width(),
            pixmap.height(),
            cli.scale
        );
        return Ok(());
    }

    WindowHost::run(app).map_err(|e| anyhow::anyhow!("{e}"))
}

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt().try_init();

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kde35-terminal: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parse_cli_flags() {
        let cli = parse_args(vec_args(&[
            "--headless",
            "--cmd",
            "/bin/sh",
            "--scale",
            "1.5",
            "--theme",
            "themes/plastik.toml",
        ]))
        .unwrap();

        assert_eq!(
            cli,
            TerminalCli {
                headless: true,
                cmd: Some("/bin/sh".to_string()),
                scale: 1.5,
                theme_path: Some(PathBuf::from("themes/plastik.toml")),
                help: false,
            }
        );
    }

    #[test]
    fn parse_rejects_invalid_flags() {
        assert!(parse_args(vec_args(&["--unknown"])).is_err());
        assert!(parse_args(vec_args(&["--cmd"])).is_err());
        assert!(parse_args(vec_args(&["--scale", "0"])).is_err());
        assert!(parse_args(vec_args(&["--theme"])).is_err());
    }
}
