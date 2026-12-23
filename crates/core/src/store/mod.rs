//! Local SQLite cache (LLD §5, §7.4).
//!
//! **The cache is disposable.** Everything in it can be fetched again, so a corrupt or
//! unrecognisable file is never a reason to stop: [`Store::open`] moves it aside to
//! `*.bak`, starts a fresh file, and records what happened in [`Store::recovery`].
//! If even a fresh file cannot be created (read-only disk, bad path) it falls back to an
//! in-memory database. A run is never blocked by its cache.

mod migrations;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, params};

pub use migrations::MIGRATIONS;

pub type RunId = i64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Running,
    Complete,
    Partial,
    Failed,
}

impl RunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Complete => "complete",
            RunStatus::Partial => "partial",
            RunStatus::Failed => "failed",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s {
            "running" => Some(RunStatus::Running),
            "complete" => Some(RunStatus::Complete),
            "partial" => Some(RunStatus::Partial),
            "failed" => Some(RunStatus::Failed),
            _ => None,
        }
    }
}

/// One row of the `runs` table, as shown by `doctor` (LLD §7.9).
#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub id: RunId,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: RunStatus,
    pub graphql_cost: u32,
    pub incomplete_sections: Vec<String>,
    pub tool_version: String,
}

#[derive(Debug)]
pub struct Store {
    conn: Connection,
    /// `Some(message)` when the cache had to be reset or replaced by an in-memory one.
    /// The caller shows it as a warning; it is never an error.
    pub recovery: Option<String>,
}

impl Store {
    /// Open (creating and migrating if needed) the cache at `path`.
    /// Infallible by design: see the module docs.
    pub fn open(path: &Path) -> Store {
        Self::open_with(path, MIGRATIONS)
    }

    /// Same as [`Store::open`] with an explicit migration list, so tests can exercise
    /// multi-step upgrades that the single shipped migration cannot.
    fn open_with(path: &Path, migrations: &[&str]) -> Store {
        match open_connection(path, migrations) {
            Ok(conn) => Store {
                conn,
                recovery: None,
            },
            Err(reason) => {
                tracing::warn!(%reason, "cache unusable, resetting it");
                reset(path, &reason, migrations)
            }
        }
    }

    pub fn schema_version(&self) -> rusqlite::Result<u32> {
        self.conn
            .pragma_query_value(None, "user_version", |row| row.get(0))
    }

    pub fn run_count(&self) -> rusqlite::Result<u32> {
        self.conn
            .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))
    }

    pub fn begin_run(&self, now: DateTime<Utc>) -> rusqlite::Result<RunId> {
        self.conn.execute(
            "INSERT INTO runs (started_at, status, tool_version) VALUES (?1, 'running', ?2)",
            params![now, env!("CARGO_PKG_VERSION")],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn finish_run(
        &self,
        id: RunId,
        status: RunStatus,
        graphql_cost: u32,
        incomplete_sections: &[String],
        now: DateTime<Utc>,
    ) -> rusqlite::Result<()> {
        let sections = serde_json::to_string(incomplete_sections)
            .expect("a list of strings always serialises to JSON");
        self.conn.execute(
            "UPDATE runs
                SET finished_at = ?1, status = ?2, graphql_cost = ?3, incomplete_sections = ?4
              WHERE id = ?5",
            params![now, status.as_str(), graphql_cost, sections, id],
        )?;
        Ok(())
    }

    /// The most recent `n` runs, newest first.
    pub fn last_runs(&self, n: usize) -> rusqlite::Result<Vec<RunSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, started_at, finished_at, status, graphql_cost, incomplete_sections, tool_version
               FROM runs ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([n as i64], |row| {
            let status: String = row.get(3)?;
            let sections: String = row.get(5)?;
            Ok(RunSummary {
                id: row.get(0)?,
                started_at: row.get(1)?,
                finished_at: row.get(2)?,
                status: RunStatus::parse(&status)
                    .ok_or_else(|| conversion_error(3, format!("unknown run status {status:?}")))?,
                graphql_cost: row.get(4)?,
                incomplete_sections: serde_json::from_str(&sections).map_err(|e| {
                    conversion_error(5, format!("incomplete_sections is not a JSON list: {e}"))
                })?,
                tool_version: row.get(6)?,
            })
        })?;
        rows.collect()
    }
}

fn conversion_error(column: usize, message: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(column, rusqlite::types::Type::Text, message.into())
}

/// Turn a SQLite error into the plain-text reason we show to people.
fn db_err(e: rusqlite::Error) -> String {
    e.to_string()
}

/// Open the file at `path` and bring it to the newest schema.
/// Returns `Err(reason)` for anything that should trigger recovery.
fn open_connection(path: &Path, migrations: &[&str]) -> Result<Connection, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create the folder {}: {e}", dir.display()))?;
    }
    let conn = Connection::open(path)
        .map_err(|e| format!("cannot open {}: {}", path.display(), db_err(e)))?;
    // `conn` is passed *by value*. If `prepare` fails, the connection is dropped, which
    // closes the file, so recovery can rename it even on Windows.
    prepare(conn, migrations, true)
}

fn prepare(mut conn: Connection, migrations: &[&str], on_disk: bool) -> Result<Connection, String> {
    conn.busy_timeout(Duration::from_millis(5000))
        .map_err(db_err)?;
    if on_disk {
        // WAL lets a second run read while the first writes. The pragma returns a row
        // (the mode actually in force), so it goes through `_and_check`.
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get::<_, String>(0))
            .map_err(db_err)?;
    }
    conn.pragma_update(None, "foreign_keys", true)
        .map_err(db_err)?;
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(db_err)?;
    if check != "ok" {
        return Err(format!("integrity check failed: {check}"));
    }
    migrate(&mut conn, migrations)?;
    Ok(conn)
}

/// Apply every migration the file has not seen, in **one transaction** together with the
/// `user_version` bump, so a crash can never leave a half-migrated cache.
fn migrate(conn: &mut Connection, migrations: &[&str]) -> Result<(), String> {
    let current: u32 = conn
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(db_err)?;
    let target = migrations.len() as u32;
    if current > target {
        return Err(format!(
            "it was written by a newer contrib-baton (schema v{current}, this build knows v{target})"
        ));
    }
    if current == target {
        return Ok(());
    }
    let tx = conn.transaction().map_err(db_err)?;
    for (i, step) in migrations.iter().enumerate().skip(current as usize) {
        tx.execute_batch(step)
            .map_err(|e| format!("migration to v{} failed: {}", i + 1, db_err(e)))?;
    }
    tx.pragma_update(None, "user_version", target)
        .map_err(db_err)?;
    tx.commit().map_err(db_err)
}

/// `path` + `suffix`, e.g. `cache.db` -> `cache.db-wal`.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s: OsString = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Rename the database and its WAL side files to `*.bak`, replacing older backups.
fn move_aside(path: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let file = with_suffix(path, suffix);
        if !file.exists() {
            continue;
        }
        let backup = with_suffix(&file, ".bak");
        let _ = fs::remove_file(&backup);
        if let Err(e) = fs::rename(&file, &backup) {
            tracing::warn!(file = %file.display(), error = %e, "could not move the old cache aside");
        }
    }
}

fn reset(path: &Path, reason: &str, migrations: &[&str]) -> Store {
    move_aside(path);
    match open_connection(path, migrations) {
        Ok(conn) => Store {
            conn,
            recovery: Some(format!("cache was reset: {reason}")),
        },
        Err(second) => {
            let conn = Connection::open_in_memory()
                .map_err(db_err)
                .and_then(|c| prepare(c, migrations, false))
                .expect("an in-memory SQLite database can always be opened and migrated");
            Store {
                conn,
                recovery: Some(format!(
                    "cache unavailable ({second}); using an in-memory cache, nothing will be remembered between runs"
                )),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two fake migrations, so the multi-step upgrade path can be tested.
    const V2: &[&str] = &["CREATE TABLE a (x INTEGER);", "CREATE TABLE b (y INTEGER);"];

    fn table_exists(conn: &Connection, name: &str) -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
            [name],
            |r| r.get::<_, u32>(0),
        )
        .unwrap()
            == 1
    }

    #[test]
    fn upgrades_through_several_migrations_in_one_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        // A database that already applied only the first migration.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(V2[0]).unwrap();
            conn.pragma_update(None, "user_version", 1u32).unwrap();
        }
        let store = Store::open_with(&path, V2);
        assert!(store.recovery.is_none());
        assert_eq!(store.schema_version().unwrap(), 2);
        assert!(table_exists(&store.conn, "a"), "v1 data must survive");
        assert!(table_exists(&store.conn, "b"), "v2 must be applied");
    }

    #[test]
    fn a_failing_migration_rolls_back_completely() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cache.db");
        let bad = ["CREATE TABLE ok (x INTEGER);", "THIS IS NOT SQL;"];
        let mut conn = Connection::open(&path).unwrap();
        let err = migrate(&mut conn, &bad).unwrap_err();
        assert!(err.contains("migration to v2 failed"), "{err}");
        // Neither the good first step nor the version bump may stick.
        assert!(!table_exists(&conn, "ok"));
        let v: u32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, 0);
    }
}
