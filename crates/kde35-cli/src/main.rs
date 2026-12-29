mod utils;

use std::env;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        println!("kde35-rs cli");
        return;
    }

    if let Err(err) = utils::run_cli_args(&args) {
        eprintln!("error: {err}");
        process::exit(1);
    }
}
