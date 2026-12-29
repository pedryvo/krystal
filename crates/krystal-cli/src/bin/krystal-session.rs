//! `krystal-session` binary entrypoint: launches and supervises a `krystal` Wayland session.

use std::process::ExitCode;

use krystal_cli::session::{
    SessionConfig, SessionExitReason, SessionParseOutcome, SessionSupervisor,
    install_signal_handlers,
};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let config = match SessionConfig::parse_args(args) {
        Ok(SessionParseOutcome::Help(text)) | Ok(SessionParseOutcome::Version(text)) => {
            println!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(SessionParseOutcome::Run(cfg)) => *cfg,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::FAILURE;
        }
    };

    let supervisor = SessionSupervisor::new(config);
    if supervisor.config().dry_run {
        match supervisor.format_dry_run() {
            Ok(plan) => {
                print!("{plan}");
                return ExitCode::SUCCESS;
            }
            Err(err) => {
                eprintln!("error: {err:#}");
                return ExitCode::FAILURE;
            }
        }
    }

    install_signal_handlers();

    match supervisor.run() {
        Ok(outcome) => match outcome.reason {
            SessionExitReason::SignalReceived => ExitCode::SUCCESS,
            SessionExitReason::CompositorExited(Some(code)) if code != 0 => {
                ExitCode::from(u8::try_from(code).unwrap_or(1))
            }
            SessionExitReason::CompositorExited(_) => ExitCode::SUCCESS,
        },
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
