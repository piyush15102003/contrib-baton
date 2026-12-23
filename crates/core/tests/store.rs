//! Store behaviour through the public API (LLD §12, HLD §8 Phase 0 / S-49).

use chrono::{TimeZone, Utc};
use contrib_baton_core::store::{RunStatus, Store};
use rusqlite::Connection;

/// The schema version a fresh cache is created at (one per shipped migration).
const NEWEST: u32 = 3;

fn table_count(path: &std::path::Path) -> u32 {
    let conn = Connection::open(path).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('runs','seen_items','latency_samples','repo_policy','repo_stats')",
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
    assert_eq!(store.schema_version().unwrap(), NEWEST);
    drop(store);
    assert_eq!(table_count(&path), 5);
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
    assert_eq!(store.schema_version().unwrap(), NEWEST);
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
    assert_eq!(store.schema_version().unwrap(), NEWEST);
    assert!(dir.path().join("cache.db.bak").exists(), "old file kept");
    drop(store);
    assert_eq!(table_count(&path), 5, "the fresh file has our tables");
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
    assert_eq!(store.schema_version().unwrap(), NEWEST);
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

// ---- Phase 1 additions: change markers and approval samples ---------------------------------

mod seen_and_samples {
    use chrono::{DateTime, TimeZone, Utc};
    use contrib_baton_core::model::ItemKey;
    use contrib_baton_core::report_model::Change;
    use contrib_baton_core::store::{RunStatus, Store};

    fn t(day: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, 9, 0, 0).unwrap()
    }

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("cache.db"));
        (dir, store)
    }

    fn key(n: u32) -> ItemKey {
        ItemKey::github("a/x", n)
    }

    #[test]
    fn nothing_is_new_on_the_first_ever_run() {
        let (_dir, store) = store();
        let run = store.begin_run(t(1)).unwrap();
        let changes = store
            .record_seen(run, &[(key(1), "their:awaiting_review".into())])
            .unwrap();
        assert_eq!(changes[&key(1)], Change::Same);
    }

    #[test]
    fn a_new_state_and_a_new_item_are_marked_on_a_later_run() {
        let (_dir, store) = store();
        let r1 = store.begin_run(t(1)).unwrap();
        store
            .record_seen(r1, &[(key(1), "their:awaiting_review".into())])
            .unwrap();
        store
            .finish_run(r1, RunStatus::Complete, 0, &[], t(1))
            .unwrap();

        let r2 = store.begin_run(t(2)).unwrap();
        let changes = store
            .record_seen(
                r2,
                &[
                    (key(1), "your:conflict".into()),
                    (key(2), "their:awaiting_review".into()),
                ],
            )
            .unwrap();

        assert_eq!(changes[&key(1)], Change::StateChanged);
        assert_eq!(changes[&key(2)], Change::New);
    }

    #[test]
    fn an_unchanged_item_is_same() {
        let (_dir, store) = store();
        let r1 = store.begin_run(t(1)).unwrap();
        store
            .record_seen(r1, &[(key(1), "their:awaiting_review".into())])
            .unwrap();
        store
            .finish_run(r1, RunStatus::Partial, 0, &[], t(1))
            .unwrap();
        let r2 = store.begin_run(t(2)).unwrap();
        let changes = store
            .record_seen(r2, &[(key(1), "their:awaiting_review".into())])
            .unwrap();
        assert_eq!(changes[&key(1)], Change::Same);
    }

    #[test]
    fn a_failed_earlier_run_does_not_count_as_an_earlier_run() {
        let (_dir, store) = store();
        let r1 = store.begin_run(t(1)).unwrap();
        store
            .finish_run(r1, RunStatus::Failed, 0, &[], t(1))
            .unwrap();
        let r2 = store.begin_run(t(2)).unwrap();
        let changes = store.record_seen(r2, &[(key(1), "x".into())]).unwrap();
        assert_eq!(changes[&key(1)], Change::Same);
    }

    #[test]
    fn a_pending_approval_keeps_the_first_time_it_was_seen() {
        let (_dir, store) = store();
        store.upsert_pending("CS_1", "a/x", 1, t(3), t(4)).unwrap();
        store.upsert_pending("CS_1", "a/x", 1, t(3), t(9)).unwrap(); // seen again, later
        let pending = store.pending_approvals().unwrap();
        assert_eq!(pending.len(), 1, "no duplicate row");
        assert_eq!(pending[0].started_at, t(3));
    }

    #[test]
    fn resolving_removes_it_from_pending_and_cannot_be_overwritten() {
        let (_dir, store) = store();
        store.upsert_pending("CS_1", "a/x", 1, t(3), t(4)).unwrap();
        store.resolve_approval("CS_1", 6.0, t(5)).unwrap();
        store.resolve_approval("CS_1", 99.0, t(6)).unwrap(); // second call must be a no-op
        assert!(store.pending_approvals().unwrap().is_empty());
        // Four more make five samples; if 99 had overwritten 6, the median would differ.
        for (i, h) in [2.0, 4.0, 8.0, 10.0].into_iter().enumerate() {
            let id = format!("CS_{}", i + 2);
            store.upsert_pending(&id, "a/x", 1, t(3), t(4)).unwrap();
            store.resolve_approval(&id, h, t(5)).unwrap();
        }
        let wait = store.approval_median("a/x").unwrap().unwrap();
        assert_eq!(wait.median_hours, 6.0);
    }

    #[test]
    fn a_negative_wait_is_stored_as_zero() {
        let (_dir, store) = store();
        for i in 0..5 {
            let id = format!("CS_{i}");
            store.upsert_pending(&id, "a/x", 1, t(3), t(4)).unwrap();
            store.resolve_approval(&id, -3.0, t(5)).unwrap();
        }
        assert_eq!(
            store.approval_median("a/x").unwrap().unwrap().median_hours,
            0.0
        );
    }

    #[test]
    fn four_samples_give_no_median_and_five_give_the_middle_one() {
        let (_dir, store) = store();
        for (i, h) in [30.0, 2.0, 10.0, 4.0].into_iter().enumerate() {
            let id = format!("CS_{i}");
            store.upsert_pending(&id, "a/x", 1, t(3), t(4)).unwrap();
            store.resolve_approval(&id, h, t(5)).unwrap();
        }
        assert_eq!(
            store.approval_median("a/x").unwrap(),
            None,
            "4 samples is too few"
        );

        store.upsert_pending("CS_4", "a/x", 1, t(3), t(4)).unwrap();
        store.resolve_approval("CS_4", 7.0, t(5)).unwrap();
        let wait = store.approval_median("a/x").unwrap().unwrap();
        assert_eq!(wait.median_hours, 7.0, "sorted: 2, 4, 7, 10, 30");
        assert_eq!(wait.samples, 5);
    }

    #[test]
    fn an_even_number_of_samples_averages_the_two_middle_ones() {
        let (_dir, store) = store();
        for (i, h) in [1.0, 2.0, 4.0, 8.0, 16.0, 32.0].into_iter().enumerate() {
            let id = format!("CS_{i}");
            store.upsert_pending(&id, "a/x", 1, t(3), t(4)).unwrap();
            store.resolve_approval(&id, h, t(5)).unwrap();
        }
        assert_eq!(
            store.approval_median("a/x").unwrap().unwrap().median_hours,
            6.0
        );
    }

    #[test]
    fn medians_are_per_repo_and_pending_rows_do_not_count() {
        let (_dir, store) = store();
        for i in 0..5 {
            let id = format!("A_{i}");
            store.upsert_pending(&id, "a/x", 1, t(3), t(4)).unwrap();
            store.resolve_approval(&id, 5.0, t(5)).unwrap();
        }
        for i in 0..5 {
            store
                .upsert_pending(&format!("B_{i}"), "b/y", 1, t(3), t(4))
                .unwrap(); // never resolved
        }
        assert!(store.approval_median("a/x").unwrap().is_some());
        assert_eq!(store.approval_median("b/y").unwrap(), None);
        assert_eq!(store.approval_median("nobody/nothing").unwrap(), None);
    }

    #[test]
    fn at_most_a_hundred_pending_suites_are_returned_newest_first() {
        let (_dir, store) = store();
        for i in 0..120i64 {
            let started = t(1) + chrono::Duration::hours(i);
            store
                .upsert_pending(&format!("CS_{i}"), "a/x", 1, started, t(20))
                .unwrap();
        }
        let pending = store.pending_approvals().unwrap();
        assert_eq!(pending.len(), 100);
        assert_eq!(pending[0].suite_id, "CS_119", "newest first");
    }
}

mod policy_cache {
    use super::*;
    use contrib_baton_core::policy::{Level, Verdict};

    fn verdict(level: Level) -> Verdict {
        Verdict {
            level,
            quote: Some("We reject AI slop.".into()),
            source_path: Some("CONTRIBUTING.md".into()),
            source_url: Some("https://github.com/o/r/blob/HEAD/CONTRIBUTING.md".into()),
            rules: vec!["no low-effort or unreviewed AI output".into()],
            files: vec!["CONTRIBUTING.md".into()],
        }
    }

    fn at(day: u32) -> chrono::DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, day, 9, 0, 0).unwrap()
    }

    #[test]
    fn a_verdict_round_trips_with_its_fingerprint_and_time() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"));
        store
            .policy_put("o/r", &verdict(Level::Restrict), "fp1", at(1))
            .unwrap();

        let got = store.policy_get("o/r").unwrap().unwrap();
        assert_eq!(got.verdict, verdict(Level::Restrict));
        assert_eq!(got.fingerprint, "fp1");
        assert_eq!(got.fetched_at, at(1));
    }

    #[test]
    fn an_unknown_repo_is_a_miss() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"));
        assert!(store.policy_get("nobody/nothing").unwrap().is_none());
    }

    #[test]
    fn putting_again_replaces_the_old_row() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("c.db"));
        store
            .policy_put("o/r", &verdict(Level::Permit), "a", at(1))
            .unwrap();
        store
            .policy_put("o/r", &verdict(Level::Ban), "b", at(2))
            .unwrap();
        let got = store.policy_get("o/r").unwrap().unwrap();
        assert_eq!(
            (got.verdict.level, got.fingerprint.as_str(), got.fetched_at),
            (Level::Ban, "b", at(2))
        );
    }

    #[test]
    fn a_row_that_cannot_be_decoded_is_treated_as_a_miss_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        Store::open(&path)
            .policy_put("o/r", &verdict(Level::Ban), "a", at(1))
            .unwrap();
        Connection::open(&path)
            .unwrap()
            .execute("UPDATE repo_policy SET detail = 'not json'", [])
            .unwrap();
        assert!(Store::open(&path).policy_get("o/r").unwrap().is_none());
    }

    #[test]
    fn the_level_column_rejects_a_value_the_tool_does_not_know() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("c.db");
        drop(Store::open(&path));
        let err = Connection::open(&path).unwrap().execute(
            "INSERT INTO repo_policy VALUES ('o/r','maybe',NULL,NULL,'f','{}','2026-12-01T00:00:00Z')",
            [],
        );
        assert!(err.is_err());
    }
}

#[test]
fn repo_stats_round_trip_and_a_v2_cache_upgrades_to_v3() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    {
        // A Phase 2 cache: v2 with a policy table, no repo_stats yet.
        let conn = Connection::open(&path).unwrap();
        for m in &contrib_baton_core::store::MIGRATIONS[..2] {
            conn.execute_batch(m).unwrap();
        }
        conn.pragma_update(None, "user_version", 2u32).unwrap();
    }
    let store = Store::open(&path);
    assert!(store.recovery.is_none(), "{:?}", store.recovery);
    assert_eq!(store.schema_version().unwrap(), 3);

    let at = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
    assert_eq!(store.stats_get("acme/lib").unwrap(), None);
    let stats = contrib_baton_core::score::RepoStats {
        pushed_at: Some(at),
        merged_hours: vec![1.5, 30.0],
        outside_merged: 2,
        outside_closed_unmerged: 1,
    };
    store.stats_put("acme/lib", &stats, at).unwrap();
    assert_eq!(store.stats_get("acme/lib").unwrap(), Some((stats, at)));
}

#[test]
fn recommended_issues_are_recorded_as_issues() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cache.db");
    let store = Store::open(&path);
    let at = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
    let run = store.begin_run(at).unwrap();
    let key = contrib_baton_core::model::ItemKey::github("acme/lib", 5);
    store
        .record_seen_issues(run, &[(key, "free".to_string())])
        .unwrap();
    drop(store);
    let conn = Connection::open(&path).unwrap();
    let kind: String = conn
        .query_row(
            "SELECT kind FROM seen_items WHERE item_key = 'github:acme/lib#5'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kind, "issue");
}
