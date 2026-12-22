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
    #[error("state database is from a newer version")]
    NewerVersion,
}

pub type Result<T> = std::result::Result<T, StateError>;

pub struct StateDb {
    #[doc(hidden)]
    pub conn: rusqlite::Connection,
}

const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS meta (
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
);";

/// Current schema version stored in `PRAGMA user_version`.
const SCHEMA_VERSION: i64 = 1;

impl StateDb {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = rusqlite::Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")?;
        Self::init(conn)
    }

    /// Open an in-memory database (tests).
    pub fn in_memory() -> Result<Self> {
        let conn = rusqlite::Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        Self::init(conn)
    }

    fn init(conn: rusqlite::Connection) -> Result<Self> {
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StateError::NewerVersion);
        }
        conn.execute_batch(SCHEMA)?;
        if version == 0 {
            conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        Ok(Self { conn })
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
