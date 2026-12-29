use std::process::ExitCode;

use kde35_cli::{CliContext, run};

fn main() -> ExitCode {
    let ctx = match CliContext::from_env() {
        Ok(ctx) => ctx,
        Err(err) => {
            eprintln!("error: {err:#}");
            return ExitCode::FAILURE;
        }
    };

    match run(std::env::args().skip(1), &ctx) {
        Ok(output) => {
            if !output.is_empty() {
                println!("{output}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}
