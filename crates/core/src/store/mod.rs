//! Local SQLite cache (LLD §5, §7.4).
//!
//! **The cache is disposable.** Everything in it can be fetched again, so a corrupt or
//! unrecognisable file is never a reason to stop: [`Store::open`] moves it aside to
//! `*.bak`, starts a fresh file, and records what happened in [`Store::recovery`].
//! If even a fresh file cannot be created (read-only disk, bad path) it falls back to an
//! in-memory database. A run is never blocked by its cache.

mod migrations;

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};

use crate::model::ItemKey;
use crate::policy::Verdict;
use crate::report_model::{Change, ObservedWait};

pub use migrations::MIGRATIONS;

/// How many approval waits a repo needs before we show a median. Fewer than this is noise.
const MIN_APPROVAL_SAMPLES: usize = 5;
/// Most pending check suites looked up per run. A cap, so a long-dead suite list cannot grow
/// the query (and its cost) without bound.
const MAX_PENDING: u32 = 100;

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

/// A check suite we saw waiting for a maintainer's approval and have not seen resolved.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    pub suite_id: String,
    pub repo: String,
    pub pr_number: u32,
    /// When the suite was created, i.e. when the wait began.
    pub started_at: DateTime<Utc>,
}

/// A stored AI-policy verdict and what it was computed from.
#[derive(Debug, Clone, PartialEq)]
pub struct CachedPolicy {
    pub verdict: Verdict,
    pub fingerprint: String,
    pub fetched_at: DateTime<Utc>,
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

    /// Remember each PR's state and say how it differs from last time (LLD §7.5).
    ///
    /// * `New`: never seen before, **and** an earlier run finished. On the very first run
    ///   nothing is marked new, otherwise every PR would be.
    /// * `StateChanged`: the stored state code differs.
    ///
    /// "An earlier run finished" means `complete` or `partial`, not merely "a run row
    /// exists": a first run that died on a bad token must not make every PR "new" on the
    /// next, successful one.
    pub fn record_seen(
        &self,
        run: RunId,
        rows: &[(ItemKey, String)],
    ) -> rusqlite::Result<HashMap<ItemKey, Change>> {
        self.record_seen_kind(run, rows, "pr")
    }

    /// Same as [`Store::record_seen`] for recommended issues. `first_seen_run` is what the
    /// PRD goal "median age at first sight < 24h" will be measured from.
    pub fn record_seen_issues(
        &self,
        run: RunId,
        rows: &[(ItemKey, String)],
    ) -> rusqlite::Result<HashMap<ItemKey, Change>> {
        self.record_seen_kind(run, rows, "issue")
    }

    fn record_seen_kind(
        &self,
        run: RunId,
        rows: &[(ItemKey, String)],
        kind: &str,
    ) -> rusqlite::Result<HashMap<ItemKey, Change>> {
        let tx = self.conn.unchecked_transaction()?;
        let has_earlier_run: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM runs WHERE id < ?1 AND status IN ('complete','partial'))",
            [run],
            |r| r.get(0),
        )?;
        let mut changes = HashMap::new();
        for (key, state) in rows {
            let id = key.to_string();
            let previous: Option<String> = tx
                .query_row(
                    "SELECT last_state FROM seen_items WHERE item_key = ?1",
                    [&id],
                    |r| r.get(0),
                )
                .map(Some)
                .or_else(|e| match e {
                    rusqlite::Error::QueryReturnedNoRows => Ok(None),
                    other => Err(other),
                })?;
            let change = match previous {
                None if has_earlier_run => Change::New,
                None => Change::Same,
                Some(prev) if &prev != state => Change::StateChanged,
                Some(_) => Change::Same,
            };
            tx.execute(
                "INSERT INTO seen_items (item_key, kind, first_seen_run, last_seen_run, last_state)
                 VALUES (?1, ?4, ?2, ?2, ?3)
                 ON CONFLICT(item_key) DO UPDATE
                   SET last_seen_run = excluded.last_seen_run, last_state = excluded.last_state",
                params![id, run, state, kind],
            )?;
            changes.insert(key.clone(), change);
        }
        tx.commit()?;
        Ok(changes)
    }

    /// Note that `suite_id` is waiting for approval. Already-known suites are left alone, so
    /// `started_at` keeps the first time we saw the wait.
    pub fn upsert_pending(
        &self,
        suite_id: &str,
        repo: &str,
        pr_number: u32,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO latency_samples
               (kind, subject_id, repo, pr_number, started_at, hours, observed_at)
             VALUES ('ci_approval', ?1, ?2, ?3, ?4, NULL, ?5)",
            params![suite_id, repo, pr_number, started_at, now],
        )?;
        Ok(())
    }

    /// Suites still waiting (no recorded wait length yet), newest first, at most 100.
    pub fn pending_approvals(&self) -> rusqlite::Result<Vec<PendingApproval>> {
        let mut stmt = self.conn.prepare(
            "SELECT subject_id, repo, pr_number, started_at FROM latency_samples
              WHERE kind = 'ci_approval' AND hours IS NULL
              ORDER BY started_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map([MAX_PENDING], |row| {
            Ok(PendingApproval {
                suite_id: row.get(0)?,
                repo: row.get(1)?,
                pr_number: row.get(2)?,
                started_at: row.get(3)?,
            })
        })?;
        rows.collect()
    }

    /// A pending suite was approved: record how long it waited. Only fills a still-open
    /// row, so a repeated call cannot overwrite a recorded wait.
    pub fn resolve_approval(
        &self,
        suite_id: &str,
        hours: f64,
        now: DateTime<Utc>,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE latency_samples SET hours = ?1, observed_at = ?2
              WHERE kind = 'ci_approval' AND subject_id = ?3 AND hours IS NULL",
            params![hours.max(0.0), now, suite_id],
        )?;
        Ok(())
    }

    /// Median observed approval wait for `repo`, or `None` below 5 samples. Computed in Rust:
    /// SQLite has no median function.
    ///
    /// **Biased:** a suite is only measured if a run saw it waiting, so waits shorter than the
    /// gap between two runs are never sampled. The report words this as "observed waits".
    pub fn approval_median(&self, repo: &str) -> rusqlite::Result<Option<ObservedWait>> {
        let mut stmt = self.conn.prepare(
            "SELECT hours FROM latency_samples
              WHERE kind = 'ci_approval' AND repo = ?1 AND hours IS NOT NULL",
        )?;
        let mut hours: Vec<f64> = stmt
            .query_map([repo], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        if hours.len() < MIN_APPROVAL_SAMPLES {
            return Ok(None);
        }
        hours.sort_by(f64::total_cmp);
        let mid = hours.len() / 2;
        let median = if hours.len() % 2 == 1 {
            hours[mid]
        } else {
            (hours[mid - 1] + hours[mid]) / 2.0
        };
        Ok(Some(ObservedWait {
            median_hours: median,
            samples: hours.len() as u32,
        }))
    }

    /// The cached policy verdict for `repo`, if any.
    /// Cached score inputs for `repo`, with when they were fetched. An unreadable row is a miss.
    pub fn stats_get(
        &self,
        repo: &str,
    ) -> rusqlite::Result<Option<(crate::score::RepoStats, DateTime<Utc>)>> {
        let row = self
            .conn
            .query_row(
                "SELECT detail, fetched_at FROM repo_stats WHERE repo = ?1",
                [repo],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, DateTime<Utc>>(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(detail, at)| {
            serde_json::from_str::<crate::score::RepoStats>(&detail)
                .ok()
                .map(|s| (s, at))
        }))
    }

    pub fn stats_put(
        &self,
        repo: &str,
        stats: &crate::score::RepoStats,
        now: DateTime<Utc>,
    ) -> rusqlite::Result<()> {
        let detail = serde_json::to_string(stats)
            .map_err(|e| conversion_error(0, format!("cannot encode repo stats: {e}")))?;
        self.conn.execute(
            "INSERT OR REPLACE INTO repo_stats (repo, detail, fetched_at) VALUES (?1, ?2, ?3)",
            params![repo, detail, now],
        )?;
        Ok(())
    }

    pub fn policy_get(&self, repo: &str) -> rusqlite::Result<Option<CachedPolicy>> {
        let row = self
            .conn
            .query_row(
                "SELECT detail, fingerprint, fetched_at FROM repo_policy WHERE repo = ?1",
                [repo],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, DateTime<Utc>>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((detail, fingerprint, fetched_at)) = row else {
            return Ok(None);
        };
        // A row we cannot read (written by a different version) is a cache miss, not an error.
        match serde_json::from_str::<Verdict>(&detail) {
            Ok(verdict) => Ok(Some(CachedPolicy {
                verdict,
                fingerprint,
                fetched_at,
            })),
            Err(e) => {
                tracing::warn!(repo, error = %e, "ignoring an unreadable cached policy");
                Ok(None)
            }
        }
    }

    pub fn policy_put(
        &self,
        repo: &str,
        verdict: &Verdict,
        fingerprint: &str,
        now: DateTime<Utc>,
    ) -> rusqlite::Result<()> {
        let detail = serde_json::to_string(verdict)
            .map_err(|e| conversion_error(0, format!("cannot encode the verdict: {e}")))?;
        self.conn.execute(
            "INSERT OR REPLACE INTO repo_policy
               (repo, level, quote, source_url, fingerprint, detail, fetched_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                repo,
                verdict.level.as_str(),
                verdict.quote,
                verdict.source_url,
                fingerprint,
                detail,
                now
            ],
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
