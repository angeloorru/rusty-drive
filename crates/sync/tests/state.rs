use rusty_drive_sync::model::{BaselineRow, LocalStat, RemoteStat};
use rusty_drive_sync::state::*;

fn row(rel: &[&str], missing: u32) -> BaselineRow {
    BaselineRow {
        rel: rel.iter().map(|s| s.to_string()).collect(),
        local: LocalStat {
            is_dir: false,
            size: 5,
            mtime_ms: 1000,
        },
        remote: RemoteStat {
            uid: "u1".into(),
            is_dir: false,
            fingerprint: "5:2026-01-01T00:00:00.000Z".into(),
            claimed_mtime: None,
        },
        remote_missing: missing,
    }
}

/// Open a fresh on-disk database; the temp dir keeps it alive.
fn open_temp() -> (tempfile::TempDir, StateDb) {
    let dir = tempfile::tempdir().unwrap();
    let db = StateDb::open(&dir.path().join("state.db")).unwrap();
    (dir, db)
}

#[test]
fn roundtrip_and_counters() {
    let (_tmp, mut db) = open_temp();
    assert!(db.rows().unwrap().is_empty());

    db.upsert_row(&row(&["docs", "a.txt"], 0)).unwrap();
    assert_eq!(db.rows().unwrap().len(), 1);

    let rel = vec!["docs".to_string(), "a.txt".to_string()];
    db.bump_remote_missing(&rel).unwrap();
    db.bump_remote_missing(&rel).unwrap();
    let rows = db.rows().unwrap();
    assert_eq!(rows[&rel].remote_missing, 2);

    db.reset_remote_missing(&rel).unwrap();
    assert_eq!(db.rows().unwrap()[&rel].remote_missing, 0);

    db.delete_row(&rel).unwrap();
    assert!(db.rows().unwrap().is_empty());
}

#[test]
fn clear_drops_all_rows() {
    let (_tmp, mut db) = open_temp();
    db.upsert_row(&row(&["a.txt"], 0)).unwrap();
    db.clear().unwrap();
    assert!(db.rows().unwrap().is_empty());
}

#[test]
fn transaction_commits_all_or_nothing() {
    let (_tmp, mut db) = open_temp();
    let rel_a = vec!["a.txt".to_string()];
    let rel_b = vec!["b.txt".to_string()];
    db.upsert_row(&row(&["a.txt"], 0)).unwrap();
    db.upsert_row(&row(&["b.txt"], 0)).unwrap();

    // Happy path: both bumps commit together.
    db.transaction(|db| {
        db.bump_remote_missing(&rel_a)?;
        db.bump_remote_missing(&rel_b)?;
        Ok(())
    })
    .unwrap();
    let rows = db.rows().unwrap();
    assert_eq!(rows[&rel_a].remote_missing, 1);
    assert_eq!(rows[&rel_b].remote_missing, 1);

    // Failure: everything rolls back, including the earlier bump.
    let res = db.transaction::<()>(|db| {
        db.bump_remote_missing(&rel_a)?;
        db.delete_row(&rel_b)?;
        Err(StateError::Corrupt("boom".into()))
    });
    assert!(res.is_err());
    let rows = db.rows().unwrap();
    assert_eq!(rows[&rel_a].remote_missing, 1, "bump rolled back");
    assert!(rows.contains_key(&rel_b), "delete rolled back");
}

#[test]
fn corrupt_rel_json_reads_as_error() {
    let (_tmp, db) = open_temp();
    db.conn
        .execute(
            "INSERT INTO baseline (rel, local_is_dir, local_size, local_mtime_ms,
                    remote_uid, remote_is_dir, remote_fingerprint, remote_missing)
             VALUES ('not-json', 0, 0, 0, 'u1', 0, '0:0', 0)",
            [],
        )
        .unwrap();
    assert!(db.rows().is_err(), "unparseable rel must error, not crash");
}

#[test]
fn open_sets_schema_version_and_rejects_newer_databases() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("state.db");
    let db = StateDb::open(&path).unwrap();
    let version: i64 = db
        .conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 1, "fresh database gets schema version 1");
    let mode: String = db
        .conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(mode.to_lowercase(), "wal");
    db.conn.execute_batch("PRAGMA user_version = 2").unwrap();
    drop(db);

    let err = match StateDb::open(&path) {
        Ok(_) => panic!("newer schema version must be rejected"),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("newer version"),
        "unexpected error: {err}"
    );
}
