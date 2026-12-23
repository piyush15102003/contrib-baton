//! Command-line arguments (LLD §6.1). Phase 0 ships `doctor`; `run` arrives in Phase 1.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "contrib-baton",
    version,
    about = "Whose turn is it on your open-source PRs? Read-only: it never posts or changes anything on GitHub.",
    arg_required_else_help = true
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,

    /// Use this config file instead of the default location.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Print diagnostic logs to stderr.
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Check the token, its scopes, the API rate limit and the local cache.
    Doctor,
}
