//! Where the config file and the cache live (LLD §6.3).
//!
//! Each OS has its own convention, so we use the `dirs` crate instead of hard-coding
//! `~/.config`: Linux `~/.config` and `~/.cache`, macOS `~/Library/...`, Windows
//! `%APPDATA%` and `%LOCALAPPDATA%`. `CONTRIB_BATON_HOME` overrides both (handy for
//! tests, and for keeping everything in one folder).
//!
//! Environment variables are read through an injected closure, not `std::env` directly:
//! in Rust 2024 *changing* the environment from a test is `unsafe`, and this project
//! forbids `unsafe`. A closure is also trivially testable.

use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    /// Optional local rule overrides, next to the config file (`rules.toml`).
    pub rules_file: PathBuf,
    pub cache_db: PathBuf,
}

const APP_DIR: &str = "contrib-baton";

pub fn resolve(
    config_override: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Paths, String> {
    let home = env("CONTRIB_BATON_HOME").filter(|h| !h.is_empty());
    let (default_config, cache_db) = match home {
        Some(home) => {
            let home = PathBuf::from(home);
            (home.join("config.toml"), home.join("cache.db"))
        }
        None => {
            let config_dir = dirs::config_dir().ok_or(CANNOT_FIND_DIRS)?;
            let cache_dir = dirs::cache_dir().ok_or(CANNOT_FIND_DIRS)?;
            (
                config_dir.join(APP_DIR).join("config.toml"),
                cache_dir.join(APP_DIR).join("cache.db"),
            )
        }
    };
    let config_file = config_override
        .map(Path::to_path_buf)
        .unwrap_or(default_config);
    let rules_file = config_file.with_file_name("rules.toml");
    Ok(Paths {
        config_file,
        rules_file,
        cache_db,
    })
}

const CANNOT_FIND_DIRS: &str = "could not work out your config and cache folders; set CONTRIB_BATON_HOME to a folder to use instead";

#[cfg(test)]
mod tests {
    use super::*;

    fn no_env(_: &str) -> Option<String> {
        None
    }

    #[test]
    fn home_override_puts_both_files_in_one_folder() {
        let env = |k: &str| (k == "CONTRIB_BATON_HOME").then(|| "/data/cb".to_string());
        let p = resolve(None, &env).unwrap();
        assert_eq!(p.config_file, PathBuf::from("/data/cb/config.toml"));
        assert_eq!(p.cache_db, PathBuf::from("/data/cb/cache.db"));
    }

    #[test]
    fn an_empty_home_variable_is_ignored() {
        let env = |k: &str| (k == "CONTRIB_BATON_HOME").then(String::new);
        let p = resolve(None, &env).unwrap();
        assert!(
            p.cache_db.ends_with("contrib-baton/cache.db")
                || p.cache_db.ends_with("contrib-baton\\cache.db")
        );
    }

    #[test]
    fn without_an_override_the_platform_folders_are_used() {
        let p = resolve(None, &no_env).unwrap();
        assert_eq!(
            p.config_file,
            dirs::config_dir()
                .unwrap()
                .join("contrib-baton")
                .join("config.toml")
        );
        assert_eq!(
            p.cache_db,
            dirs::cache_dir()
                .unwrap()
                .join("contrib-baton")
                .join("cache.db")
        );
    }

    #[test]
    fn the_config_flag_overrides_only_the_config_file() {
        let env = |k: &str| (k == "CONTRIB_BATON_HOME").then(|| "/data/cb".to_string());
        let p = resolve(Some(Path::new("/elsewhere/my.toml")), &env).unwrap();
        assert_eq!(p.config_file, PathBuf::from("/elsewhere/my.toml"));
        assert_eq!(p.cache_db, PathBuf::from("/data/cb/cache.db"));
    }
}
