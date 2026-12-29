//! `kde35-apps` — unified launcher for `app-utils` mini-utilities and micro-games.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use app_utils::registry::{LaunchConfig, format_app_list, format_help, launch_app_by_name};

#[derive(Debug, PartialEq)]
enum CliCommand {
    Help,
    List,
    Launch(LaunchConfig),
}

fn parse_args<I>(args: I) -> Result<CliCommand>
where
    I: IntoIterator<Item = String>,
{
    let mut iter = args.into_iter();
    let mut app_name: Option<String> = None;
    let mut headless = false;
    let mut scale = 1.0_f32;
    let mut theme_path: Option<PathBuf> = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliCommand::Help),
            "-l" | "--list" => return Ok(CliCommand::List),
            "--headless" => headless = true,
            "--scale" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--scale requires a numeric argument"))?;
                scale = raw
                    .parse::<f32>()
                    .map_err(|e| anyhow::anyhow!("invalid --scale value '{raw}': {e}"))?;
            }
            "--theme" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--theme requires a file path argument"))?;
                theme_path = Some(PathBuf::from(raw));
            }
            other if other.starts_with('-') => {
                bail!("unknown flag '{other}'. Run `kde35-apps --help` for usage.");
            }
            positional => {
                if app_name.is_some() {
                    if app_name.as_deref() == Some("view") {
                        // Accept optional file path argument for `kde35-apps view <path>`.
                        continue;
                    }
                    bail!(
                        "unexpected extra argument '{positional}'. Run `kde35-apps --help` for usage."
                    );
                }
                app_name = Some(positional.to_string());
            }
        }
    }

    let Some(app_name) = app_name else {
        return Ok(CliCommand::Help);
    };

    Ok(CliCommand::Launch(LaunchConfig {
        app_name,
        headless,
        scale,
        theme_path,
    }))
}

fn run() -> Result<()> {
    let args = std::env::args().skip(1);
    match parse_args(args)? {
        CliCommand::Help => {
            print!("{}", format_help());
            Ok(())
        }
        CliCommand::List => {
            print!("{}", format_app_list());
            Ok(())
        }
        CliCommand::Launch(config) => launch_app_by_name(&config),
    }
}

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt().try_init();

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("kde35-apps: {err}");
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
    fn parse_help_and_list() {
        assert_eq!(parse_args(vec_args(&[])).unwrap(), CliCommand::Help);
        assert_eq!(
            parse_args(vec_args(&["--help"])).unwrap(),
            CliCommand::Help
        );
        assert_eq!(
            parse_args(vec_args(&["--list"])).unwrap(),
            CliCommand::List
        );
        assert_eq!(parse_args(vec_args(&["-l"])).unwrap(), CliCommand::List);
    }

    #[test]
    fn parse_launch_with_flags() {
        let cmd = parse_args(vec_args(&[
            "calc",
            "--headless",
            "--scale",
            "1.5",
            "--theme",
            "themes/plastik.toml",
        ]))
        .unwrap();

        assert_eq!(
            cmd,
            CliCommand::Launch(LaunchConfig {
                app_name: "calc".to_string(),
                headless: true,
                scale: 1.5,
                theme_path: Some(PathBuf::from("themes/plastik.toml")),
            })
        );
    }

    #[test]
    fn parse_rejects_unknown_flag_and_missing_values() {
        assert!(parse_args(vec_args(&["--bogus"])).is_err());
        assert!(parse_args(vec_args(&["calc", "--scale"])).is_err());
        assert!(parse_args(vec_args(&["calc", "--scale", "abc"])).is_err());
        assert!(parse_args(vec_args(&["calc", "--theme"])).is_err());
        assert!(parse_args(vec_args(&["calc", "extra"])).is_err());
    }
}
