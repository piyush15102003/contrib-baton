//! `config.toml` (LLD §6.3). A missing file means all defaults. Every key is optional.
//! Unknown keys are a *warning*, not an error, so a config written for a newer version
//! still works on an older one. Invalid TOML is an error that names the line and column.

use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct Config {
    #[serde(default)]
    pub github: GithubConfig,
    #[serde(default)]
    pub report: ReportConfig,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct GithubConfig {
    /// Required when the token isn't a user token (e.g. inside GitHub Actions).
    pub login: Option<String>,
}

#[derive(Debug, Default, Deserialize, PartialEq)]
pub struct ReportConfig {
    pub out: Option<PathBuf>,
}

#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    /// `false` when there was no file and defaults are in use.
    pub found: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum ConfigError {
    Read {
        path: PathBuf,
        error: std::io::Error,
    },
    Parse {
        path: PathBuf,
        error: toml::de::Error,
    },
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Read { path, error } => {
                write!(f, "cannot read {}: {error}", path.display())
            }
            // toml's own message already includes the line, the column and the offending text.
            ConfigError::Parse { path, error } => {
                write!(f, "invalid config file {}:\n{error}", path.display())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

const KNOWN_SECTIONS: &[(&str, &[&str])] = &[("github", &["login"]), ("report", &["out"])];

pub fn load(path: &Path) -> Result<Loaded, ConfigError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Loaded {
                config: Config::default(),
                found: false,
                warnings: Vec::new(),
            });
        }
        Err(error) => {
            return Err(ConfigError::Read {
                path: path.to_path_buf(),
                error,
            });
        }
    };
    parse(&text, path)
}

fn parse(text: &str, path: &Path) -> Result<Loaded, ConfigError> {
    let config: Config = toml::from_str(text).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        error,
    })?;
    // The typed parse above ignores keys it doesn't know. Parse again as a loose table
    // purely to *tell the user* about them.
    let table: toml::Table = toml::from_str(text).map_err(|error| ConfigError::Parse {
        path: path.to_path_buf(),
        error,
    })?;
    Ok(Loaded {
        config,
        found: true,
        warnings: unknown_keys(&table),
    })
}

fn unknown_keys(table: &toml::Table) -> Vec<String> {
    let mut out = Vec::new();
    for (key, value) in table {
        match KNOWN_SECTIONS.iter().find(|(name, _)| name == key) {
            None => out.push(format!("unknown config key `{key}` ignored")),
            Some((_, known)) => {
                if let Some(inner) = value.as_table() {
                    for inner_key in inner.keys() {
                        if !known.contains(&inner_key.as_str()) {
                            out.push(format!("unknown config key `{key}.{inner_key}` ignored"));
                        }
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> &'static Path {
        Path::new("config.toml")
    }

    #[test]
    fn an_empty_file_is_all_defaults() {
        let loaded = parse("", p()).unwrap();
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.found && loaded.warnings.is_empty());
    }

    #[test]
    fn known_keys_are_read() {
        let loaded = parse(
            "[github]\nlogin = \"octocat\"\n[report]\nout = \"r.html\"\n",
            p(),
        )
        .unwrap();
        assert_eq!(loaded.config.github.login.as_deref(), Some("octocat"));
        assert_eq!(loaded.config.report.out, Some(PathBuf::from("r.html")));
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn unknown_keys_warn_but_do_not_fail() {
        let loaded = parse(
            "colour = 1\n[github]\nlogn = \"typo\"\n[future]\nx = 1\n",
            p(),
        )
        .unwrap();
        let mut w = loaded.warnings;
        w.sort();
        assert_eq!(
            w,
            vec![
                "unknown config key `colour` ignored",
                "unknown config key `future` ignored",
                "unknown config key `github.logn` ignored",
            ]
        );
    }

    #[test]
    fn invalid_toml_names_the_line() {
        let err = parse("[github\nlogin = 1", p()).unwrap_err().to_string();
        assert!(err.contains("config.toml"), "{err}");
        assert!(err.contains("line 1") || err.contains("1 |"), "{err}");
    }

    #[test]
    fn a_wrong_type_is_an_error_not_a_default() {
        assert!(parse("[github]\nlogin = 5\n", p()).is_err());
    }

    #[test]
    fn a_missing_file_means_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let loaded = load(&dir.path().join("nope.toml")).unwrap();
        assert!(!loaded.found);
        assert_eq!(loaded.config, Config::default());
    }
}
