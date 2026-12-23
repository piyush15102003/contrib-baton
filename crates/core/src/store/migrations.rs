//! Schema migrations. **Append-only**: never edit a migration that has shipped,
//! add a new one at the end. `PRAGMA user_version` holds how many have been applied,
//! so migration `i` (0-based) upgrades the database from version `i` to `i + 1`.
//!
//! Everything here is a *cache*: every row can be fetched from GitHub again.
//! That is why the store may delete the file when it is corrupt (LLD §5, HLD §4).

pub const MIGRATIONS: &[&str] = &[
    // v1
    "
    CREATE TABLE runs (
      id                  INTEGER PRIMARY KEY AUTOINCREMENT,
      started_at          TEXT    NOT NULL,                 -- RFC 3339 UTC
      finished_at         TEXT,
      status              TEXT    NOT NULL CHECK (status IN ('running','complete','partial','failed')),
      graphql_cost        INTEGER NOT NULL DEFAULT 0,
      incomplete_sections TEXT    NOT NULL DEFAULT '[]',    -- JSON array of section names
      tool_version        TEXT    NOT NULL
    );

    CREATE TABLE seen_items (
      item_key       TEXT    PRIMARY KEY,                   -- 'github:owner/name#123'
      kind           TEXT    NOT NULL CHECK (kind IN ('pr','issue')),
      first_seen_run INTEGER NOT NULL REFERENCES runs(id),
      last_seen_run  INTEGER NOT NULL REFERENCES runs(id),
      last_state     TEXT    NOT NULL                       -- e.g. 'your:changes_requested'
    );

    CREATE TABLE latency_samples (
      kind        TEXT    NOT NULL CHECK (kind IN ('first_review','ci_approval')),
      subject_id  TEXT    NOT NULL,     -- check-suite node ID for ci_approval
      repo        TEXT    NOT NULL,
      pr_number   INTEGER NOT NULL,
      started_at  TEXT    NOT NULL,     -- suite created_at
      hours       REAL,                 -- NULL = still waiting; set once approval is observed
      observed_at TEXT    NOT NULL,
      PRIMARY KEY (kind, subject_id)
    );
    CREATE INDEX idx_latency_repo ON latency_samples (repo, kind) WHERE hours IS NOT NULL;
    ",
    // v2: AI-policy verdicts (Phase 2). One row per repo.
    //   fingerprint = rules fingerprint + the sorted `path:blob-oid` of every policy file.
    //   The HLD sketched a single `blob_oid` column; a repo has several policy files, and a
    //   change to the rules must also invalidate the verdict, so the key is a fingerprint.
    //   detail = the whole verdict as JSON (quote, source, rule labels, files read).
    "
    CREATE TABLE repo_policy (
      repo        TEXT PRIMARY KEY,                -- 'owner/name'
      level       TEXT NOT NULL CHECK (level IN ('ban','restrict','disclose','permit','unknown')),
      quote       TEXT,
      source_url  TEXT,
      fingerprint TEXT NOT NULL,
      detail      TEXT NOT NULL,                   -- JSON
      fetched_at  TEXT NOT NULL                    -- RFC 3339 UTC
    );
    ",
    // v3: score inputs per candidate repo (Phase 3, LLD issue-finder D9). Cached 24 h.
    //   detail = score::RepoStats as JSON (push time, merge hours, outsider counts).
    "
    CREATE TABLE repo_stats (
      repo       TEXT PRIMARY KEY,                 -- 'owner/name'
      detail     TEXT NOT NULL,                    -- JSON
      fetched_at TEXT NOT NULL                     -- RFC 3339 UTC
    );
    ",
];
