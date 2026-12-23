//! Command-line arguments (LLD §6.1).
//!
//! `run` is the default command: `contrib-baton --out x.html` and `contrib-baton run --out
//! x.html` mean the same thing. The run options therefore exist both at the top level and
//! under `run`; [`Args::run_args`] merges them.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser, Debug)]
#[command(
    name = "contrib-baton",
    version,
    about = "Whose turn is it on your open-source PRs? Read-only: it never posts or changes anything on GitHub."
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,

    #[command(flatten)]
    pub run: RunArgs,

    /// Use this config file instead of the default location.
    #[arg(long, global = true, value_name = "PATH")]
    pub config: Option<PathBuf>,

    /// Print diagnostic logs to stderr.
    #[arg(long, short = 'v', global = true)]
    pub verbose: bool,
}

#[derive(clap::Args, Debug, Default, Clone)]
pub struct RunArgs {
    /// Where to write the report (default: report.html in the current folder).
    #[arg(long, value_name = "PATH")]
    pub out: Option<PathBuf>,

    /// GitHub login to report on (default: the owner of the token).
    #[arg(long, value_name = "LOGIN")]
    pub login: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Fetch your open PRs and write the report. This is the default command.
    Run(RunArgs),
    /// Check the token, its scopes, the API rate limit and the local cache.
    Doctor,
}

impl Args {
    /// The run options, whether they were given before or after `run`. After wins.
    pub fn run_args(&self) -> RunArgs {
        match &self.command {
            Some(Command::Run(sub)) => RunArgs {
                out: sub.out.clone().or_else(|| self.run.out.clone()),
                login: sub.login.clone().or_else(|| self.run.login.clone()),
            },
            _ => self.run.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::try_parse_from(std::iter::once("contrib-baton").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn no_arguments_means_run_with_defaults() {
        let a = parse(&[]);
        assert!(a.command.is_none());
        assert!(a.run_args().out.is_none() && a.run_args().login.is_none());
    }

    #[test]
    fn options_work_with_or_without_the_run_word() {
        for args in [
            ["--out", "r.html"].as_slice(),
            ["run", "--out", "r.html"].as_slice(),
        ] {
            assert_eq!(parse(args).run_args().out, Some(PathBuf::from("r.html")));
        }
    }

    #[test]
    fn options_after_run_win_over_options_before_it() {
        let a = parse(&["--out", "a.html", "run", "--out", "b.html", "--login", "me"]);
        let r = a.run_args();
        assert_eq!(r.out, Some(PathBuf::from("b.html")));
        assert_eq!(r.login.as_deref(), Some("me"));
    }

    #[test]
    fn global_flags_work_after_the_subcommand() {
        let a = parse(&["doctor", "--config", "c.toml", "-v"]);
        assert!(matches!(a.command, Some(Command::Doctor)));
        assert_eq!(a.config, Some(PathBuf::from("c.toml")));
        assert!(a.verbose);
    }
}
