//! Persistent baseline store (SQLite).
//!
//! One row per synced rel path, recording what both sides looked like
//! after the last verified operation. The row also carries the
//! `remote_missing` safety counter: consecutive complete remote scans in
//! which the remote side of this row was absent.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::OptionalExtension;

use crate::model::{BaselineRow, LocalStat, RelPath, RemoteStat};

#[derive(Debug, thiserror::Error)]
pub enum StateError {
    #[error("state db: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("state db: corrupt rel path: {0}")]
    Corrupt(String),
}

pub type Result<T> = std::result::Result<T, StateError>;

pub struct StateDb {
    conn: rusqlite::Connection,
}

impl StateDb {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS baseline (
                rel TEXT PRIMARY KEY,
                local_is_dir INTEGER NOT NULL,
                local_size INTEGER NOT NULL,
                local_mtime_ms INTEGER NOT NULL,
                remote_uid TEXT NOT NULL,
                remote_is_dir INTEGER NOT NULL,
                remote_fingerprint TEXT NOT NULL,
                remote_missing INTEGER NOT NULL DEFAULT 0
            );",
        )?;
        Ok(Self { conn })
    }

    /// Open an in-memory database (tests).
    pub fn in_memory() -> Result<Self> {
        let conn = rusqlite::Connection::open_in_memory()?;
        let this = Self { conn };
        this.conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
            CREATE TABLE baseline (
                rel TEXT PRIMARY KEY,
                local_is_dir INTEGER NOT NULL,
                local_size INTEGER NOT NULL,
                local_mtime_ms INTEGER NOT NULL,
                remote_uid TEXT NOT NULL,
                remote_is_dir INTEGER NOT NULL,
                remote_fingerprint TEXT NOT NULL,
                remote_missing INTEGER NOT NULL DEFAULT 0
            );",
        )?;
        Ok(this)
    }

    /// Identity of the configured local↔remote pair. Guards against the
    /// local root being pointed at a different remote folder.
    pub fn pair_uuid(&self) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = 'pair_uuid'", [], |r| {
                r.get(0)
            })
            .optional()?)
    }

    pub fn set_pair_uuid(&mut self, uuid: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta (key, value) VALUES ('pair_uuid', ?1)
             ON CONFLICT(key) DO UPDATE SET value = ?1",
            [uuid],
        )?;
        Ok(())
    }

    /// All baseline rows.
    pub fn rows(&self) -> Result<HashMap<RelPath, BaselineRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT rel, local_is_dir, local_size, local_mtime_ms,
                    remote_uid, remote_is_dir, remote_fingerprint, remote_missing
             FROM baseline",
        )?;
        let iter = stmt.query_map([], |r| {
            let rel_json: String = r.get(0)?;
            let rel: RelPath = serde_json::from_str(&rel_json).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            Ok((
                rel,
                BaselineRow {
                    rel: Vec::new(), // patched below
                    local: LocalStat {
                        is_dir: r.get::<_, i64>(1)? != 0,
                        size: r.get::<_, i64>(2)? as u64,
                        mtime_ms: r.get(3)?,
                    },
                    remote: RemoteStat {
                        uid: r.get(4)?,
                        is_dir: r.get::<_, i64>(5)? != 0,
                        fingerprint: r.get(6)?,
                    },
                    remote_missing: r.get(7)?,
                },
            ))
        })?;
        let mut out = HashMap::new();
        for entry in iter {
            let (rel, mut row) = entry?;
            row.rel = rel.clone();
            out.insert(rel, row);
        }
        Ok(out)
    }

    pub fn upsert_row(&mut self, row: &BaselineRow) -> Result<()> {
        let rel_json =
            serde_json::to_string(&row.rel).map_err(|e| StateError::Corrupt(e.to_string()))?;
        self.conn.execute(
            "INSERT INTO baseline
                (rel, local_is_dir, local_size, local_mtime_ms,
                 remote_uid, remote_is_dir, remote_fingerprint, remote_missing)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(rel) DO UPDATE SET
                local_is_dir = ?2, local_size = ?3, local_mtime_ms = ?4,
                remote_uid = ?5, remote_is_dir = ?6, remote_fingerprint = ?7,
                remote_missing = ?8",
            rusqlite::params![
                rel_json,
                row.local.is_dir as i64,
                row.local.size as i64,
                row.local.mtime_ms,
                row.remote.uid,
                row.remote.is_dir as i64,
                row.remote.fingerprint,
                row.remote_missing,
            ],
        )?;
        Ok(())
    }

    pub fn delete_row(&mut self, rel: &RelPath) -> Result<()> {
        let rel_json =
            serde_json::to_string(rel).map_err(|e| StateError::Corrupt(e.to_string()))?;
        self.conn
            .execute("DELETE FROM baseline WHERE rel = ?1", [rel_json])?;
        Ok(())
    }

    /// Increment the remote-missing counter for one row.
    pub fn bump_remote_missing(&mut self, rel: &RelPath) -> Result<()> {
        let rel_json =
            serde_json::to_string(rel).map_err(|e| StateError::Corrupt(e.to_string()))?;
        self.conn.execute(
            "UPDATE baseline SET remote_missing = remote_missing + 1 WHERE rel = ?1",
            [rel_json],
        )?;
        Ok(())
    }

    /// Reset the remote-missing counter (the remote side was seen again).
    pub fn reset_remote_missing(&mut self, rel: &RelPath) -> Result<()> {
        let rel_json =
            serde_json::to_string(rel).map_err(|e| StateError::Corrupt(e.to_string()))?;
        self.conn.execute(
            "UPDATE baseline SET remote_missing = 0 WHERE rel = ?1",
            [rel_json],
        )?;
        Ok(())
    }

    /// Drop the whole baseline (login/logout/pair change). Local files and
    /// the remote side are never touched.
    pub fn clear(&mut self) -> Result<()> {
        self.conn.execute("DELETE FROM baseline", [])?;
        self.conn
            .execute("DELETE FROM meta WHERE key = 'pair_uuid'", [])?;
        Ok(())
    }

    /// Run `f` inside one SQLite transaction: all writes commit together,
    /// or none do (a failed closure rolls back). Collapses per-row
    /// autocommit UPDATEs into a single commit.
    pub fn transaction<T>(&mut self, f: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match f(self) {
            Ok(value) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            },
            remote_missing: missing,
        }
    }

    #[test]
    fn roundtrip_and_counters() {
        let mut db = StateDb::in_memory().unwrap();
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
    fn pair_uuid_and_clear() {
        let mut db = StateDb::in_memory().unwrap();
        assert!(db.pair_uuid().unwrap().is_none());
        db.set_pair_uuid("pair-1").unwrap();
        assert_eq!(db.pair_uuid().unwrap().as_deref(), Some("pair-1"));

        db.upsert_row(&row(&["a.txt"], 0)).unwrap();
        db.clear().unwrap();
        assert!(db.rows().unwrap().is_empty());
        assert!(db.pair_uuid().unwrap().is_none());
    }

    #[test]
    fn transaction_commits_all_or_nothing() {
        let mut db = StateDb::in_memory().unwrap();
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
        let db = StateDb::in_memory().unwrap();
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
}
