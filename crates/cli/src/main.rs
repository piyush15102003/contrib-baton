//! contrib-baton: a thin shell around `contrib-baton-core` (HLD §4: no business logic here).
//!
//! Exit codes (LLD §9): 0 = all fine, 1 = partial report (Phase 1), 2 = config, token or
//! environment problem.

mod args;
mod config;
mod doctor;
mod paths;
mod render;
mod run_cmd;
mod token;

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::Parser;

use args::{Args, Command};

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    init_logging(args.verbose);

    let result = match args.command {
        Some(Command::Doctor) => doctor::run(&args).await,
        // `run` is the default: no subcommand, or `run` itself.
        Some(Command::Run(_)) | None => run_cmd::run(&args).await,
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

/// Logs go to stderr, and only with `--verbose` (otherwise just warnings). The token is
/// wrapped in a type that prints `Token(***)`, so logging it by accident cannot leak it.
fn init_logging(verbose: bool) {
    let level = if verbose {
        tracing::Level::DEBUG
    } else {
        tracing::Level::WARN
    };
    tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
}
