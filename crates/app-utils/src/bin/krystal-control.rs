//! `krystal-control` — Classic KDE 3.5 KControl binary for `krystal`.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, bail};
use app_utils::control_center::{ControlCategory, ControlCenterApp};
use theme_engine::{ThemeManifest, WindowHost};

#[derive(Debug, PartialEq)]
struct ControlCliOptions {
    help: bool,
    headless: bool,
    section: Option<String>,
    scale: f32,
    theme_path: Option<PathBuf>,
}

impl Default for ControlCliOptions {
    fn default() -> Self {
        Self {
            help: false,
            headless: false,
            section: None,
            scale: 1.0,
            theme_path: None,
        }
    }
}

fn parse_args<I>(args: I) -> Result<ControlCliOptions>
where
    I: IntoIterator<Item = String>,
{
    let mut opts = ControlCliOptions::default();
    let mut iter = args.into_iter();

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                opts.help = true;
                return Ok(opts);
            }
            "--headless" => opts.headless = true,
            "--section" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--section requires a section name"))?;
                opts.section = Some(raw);
            }
            "--scale" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--scale requires a numeric argument"))?;
                opts.scale = raw
                    .parse::<f32>()
                    .map_err(|e| anyhow::anyhow!("invalid --scale value '{raw}': {e}"))?;
            }
            "--theme" => {
                let raw = iter
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("--theme requires a file path argument"))?;
                opts.theme_path = Some(PathBuf::from(raw));
            }
            other => {
                bail!("unknown argument '{other}'. Run `krystal-control --help` for usage.");
            }
        }
    }

    Ok(opts)
}

fn format_help() -> &'static str {
    "krystal-control — KDE 3.5 Control Center (KControl)\n\
     \n\
     USAGE:\n\
       krystal-control [OPTIONS]\n\
     \n\
     OPTIONS:\n\
       --headless            Render a single offscreen frame and exit\n\
       --section <name>      Open a specific module (appearance, desktops, sound, voice-ai, plugins, input, session, system)\n\
       --scale <f32>         HiDPI scale factor for headless rendering (default: 1.0)\n\
       --theme <path>        Path to a ThemeManifest TOML file\n\
       -h, --help            Print this help message\n"
}

fn load_manifest(theme_path: Option<&PathBuf>) -> Result<ThemeManifest> {
    if let Some(path) = theme_path {
        let raw = fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("failed to read theme {}: {e}", path.display()))?;
        let manifest = ThemeManifest::from_toml_str(&raw)
            .map_err(|e| anyhow::anyhow!("failed to parse theme {}: {e}", path.display()))?;
        Ok(manifest)
    } else {
        Ok(ThemeManifest::plastik_2026())
    }
}

fn run() -> Result<()> {
    let opts = parse_args(std::env::args().skip(1))?;
    if opts.help {
        print!("{}", format_help());
        return Ok(());
    }

    let manifest = load_manifest(opts.theme_path.as_ref())?;
    let mut app = ControlCenterApp::new(manifest);

    if let Some(section) = opts.section.as_deref() {
        let cat = ControlCategory::from_section_name(section).ok_or_else(|| {
            anyhow::anyhow!(
                "unknown --section '{section}'. Valid: appearance, desktops, sound, voice-ai, plugins, input, session, system"
            )
        })?;
        app.select_category(cat);
    }

    if opts.headless {
        let pixmap = WindowHost::render_once_headless(&mut app, 860, 560, opts.scale)
            .map_err(|e| anyhow::anyhow!("headless render failed: {e}"))?;
        println!(
            "krystal-control headless ok: {}x{} (scale {:.2}, section={:?})",
            pixmap.width(),
            pixmap.height(),
            opts.scale,
            app.selected_category()
        );
        Ok(())
    } else {
        WindowHost::run(app).map_err(|e| anyhow::anyhow!("window host failed: {e}"))
    }
}

fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt().try_init();

    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("krystal-control: {err}");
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
        let opts = parse_args(vec_args(&[
            "--headless",
            "--section",
            "voice-ai",
            "--scale",
            "1.5",
            "--theme",
            "themes/plastik.toml",
        ]))
        .unwrap();

        assert_eq!(
            opts,
            ControlCliOptions {
                help: false,
                headless: true,
                section: Some("voice-ai".to_string()),
                scale: 1.5,
                theme_path: Some(PathBuf::from("themes/plastik.toml")),
            }
        );
    }

    #[test]
    fn parse_rejects_invalid_flags() {
        assert!(parse_args(vec_args(&["--unknown"])).is_err());
        assert!(parse_args(vec_args(&["--section"])).is_err());
        assert!(parse_args(vec_args(&["--scale", "nan_abc"])).is_err());
        assert!(parse_args(vec_args(&["--theme"])).is_err());
    }
}
