//! Store behaviour through the public API (LLD §12, HLD §8 Phase 0 / S-49).

use chrono::{TimeZone, Utc};
use contrib_baton_core::store::{RunStatus, Store};
use rusqlite::Connection;

fn table_count(path: &std::path::Path) -> u32 {
    let conn = Connection::open(path).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('runs','seen_items','latency_samples')",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn a_fresh_file_is_created_at_the_newest_schema_with_all_tables() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");

    let store = Store::open(&path);

    assert!(store.recovery.is_none(), "{:?}", store.recovery);
    assert_eq!(store.schema_version().unwrap(), 1);
    drop(store);
    assert_eq!(table_count(&path), 3);
}

#[test]
fn the_folder_is_created_when_missing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a").join("b").join("cache.db");
    let store = Store::open(&path);
    assert!(store.recovery.is_none(), "{:?}", store.recovery);
    assert!(path.exists());
}

#[test]
fn a_database_at_version_zero_is_migrated_forward_and_keeps_its_other_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (x INTEGER); INSERT INTO unrelated VALUES (7);")
            .unwrap();
    }

    let store = Store::open(&path);

    assert!(store.recovery.is_none(), "{:?}", store.recovery);
    assert_eq!(store.schema_version().unwrap(), 1);
    drop(store);
    let conn = Connection::open(&path).unwrap();
    let x: i64 = conn
        .query_row("SELECT x FROM unrelated", [], |r| r.get(0))
        .unwrap();
    assert_eq!(x, 7);
}

#[test]
fn opening_twice_keeps_the_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    {
        let store = Store::open(&path);
        store.begin_run(now).unwrap();
    }
    let store = Store::open(&path);
    assert!(store.recovery.is_none());
    assert_eq!(store.run_count().unwrap(), 1);
}

#[test]
fn a_newer_schema_is_moved_aside_and_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE from_the_future (x INTEGER);")
            .unwrap();
        conn.pragma_update(None, "user_version", 99u32).unwrap();
    }

    let store = Store::open(&path);

    let note = store.recovery.clone().expect("recovery must be reported");
    assert!(note.contains("newer"), "{note}");
    assert_eq!(store.schema_version().unwrap(), 1);
    assert!(dir.path().join("cache.db.bak").exists(), "old file kept");
    drop(store);
    assert_eq!(table_count(&path), 3, "the fresh file has our tables");
}

#[test]
fn a_garbage_file_is_moved_aside_and_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    std::fs::write(
        &path,
        b"this is definitely not a sqlite database, just bytes",
    )
    .unwrap();

    let store = Store::open(&path);

    assert!(store.recovery.is_some());
    let backup = std::fs::read(dir.path().join("cache.db.bak")).unwrap();
    assert!(
        backup.starts_with(b"this is definitely"),
        "garbage preserved for inspection"
    );
    // The new store is fully usable.
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    store.begin_run(now).unwrap();
    assert_eq!(store.run_count().unwrap(), 1);
}

#[test]
fn a_second_recovery_replaces_the_older_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    std::fs::write(&path, b"first garbage").unwrap();
    drop(Store::open(&path));
    // Corrupt the (now valid) file again.
    std::fs::write(&path, b"second garbage").unwrap();
    drop(Store::open(&path));

    let backup = std::fs::read(dir.path().join("cache.db.bak")).unwrap();
    assert_eq!(backup, b"second garbage");
}

#[test]
fn an_unusable_location_falls_back_to_memory_and_still_works() {
    let dir = tempfile::tempdir().unwrap();
    // The "folder" the cache should live in is actually a regular file, so it can never
    // be created. This fails the same way on Linux, macOS and Windows.
    let blocker = dir.path().join("not-a-folder");
    std::fs::write(&blocker, b"x").unwrap();
    let path = blocker.join("cache.db");

    let store = Store::open(&path);

    let note = store.recovery.clone().expect("fallback must be reported");
    assert!(note.contains("in-memory"), "{note}");
    assert_eq!(store.schema_version().unwrap(), 1);
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    store.begin_run(now).unwrap();
    assert_eq!(store.run_count().unwrap(), 1);
}

#[test]
fn run_lifecycle_round_trips_and_lists_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("cache.db"));
    let t1 = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    let t2 = Utc.with_ymd_and_hms(2026, 12, 25, 9, 0, 0).unwrap();

    let first = store.begin_run(t1).unwrap();
    store
        .finish_run(first, RunStatus::Complete, 30, &[], t1)
        .unwrap();
    let second = store.begin_run(t2).unwrap();
    store
        .finish_run(
            second,
            RunStatus::Partial,
            12,
            &["Their turn".to_string()],
            t2,
        )
        .unwrap();
    // A run that was started and never finished (e.g. a crash) stays 'running'.
    let third = store.begin_run(t2).unwrap();

    let runs = store.last_runs(5).unwrap();
    let ids: Vec<_> = runs.iter().map(|r| r.id).collect();
    assert_eq!(ids, vec![third, second, first], "newest first");
    assert_eq!(runs[0].status, RunStatus::Running);
    assert_eq!(runs[0].finished_at, None);
    assert_eq!(runs[1].status, RunStatus::Partial);
    assert_eq!(runs[1].graphql_cost, 12);
    assert_eq!(runs[1].incomplete_sections, vec!["Their turn".to_string()]);
    assert_eq!(runs[1].started_at, t2);
    assert_eq!(runs[2].status, RunStatus::Complete);
    assert_eq!(runs[2].tool_version, env!("CARGO_PKG_VERSION"));
}

#[test]
fn last_runs_respects_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("cache.db"));
    let now = Utc.with_ymd_and_hms(2026, 12, 24, 9, 0, 0).unwrap();
    for _ in 0..7 {
        store.begin_run(now).unwrap();
    }
    assert_eq!(store.last_runs(5).unwrap().len(), 5);
    assert_eq!(store.last_runs(0).unwrap().len(), 0);
}

#[test]
fn a_file_database_uses_wal() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    drop(Store::open(&path));
    let conn = Connection::open(&path).unwrap();
    let mode: String = conn
        .pragma_query_value(None, "journal_mode", |r| r.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}
