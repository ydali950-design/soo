//! Durable, single-process traffic queue. Unknown sends are never replayed.

use crate::model::Traffic;
use fs2::FileExt;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    path::Path,
};
use thiserror::Error;

#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum JournalError {
    #[error("journal_storage")]
    Storage,
    #[error("journal_locked")]
    Locked,
    #[error("journal_scope")]
    Scope,
    #[error("journal_input")]
    Input,
    #[error("journal_state")]
    State,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Batch {
    pub id: i64,
    pub traffic: Vec<Traffic>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Summary {
    /// Batches that have never entered the sending state.
    pub pending: u64,
    /// Batches requiring manual reconciliation; never returned by pending().
    pub quarantined: u64,
}

pub struct Journal {
    // Field order closes SQLite before releasing the process lock.
    connection: Connection,
    _lock: File,
}

impl Journal {
    pub fn open(path: &Path, scope: &str) -> Result<Self, JournalError> {
        if scope.is_empty() || scope.len() > 4096 || scope.chars().any(char::is_control) {
            return Err(JournalError::Scope);
        }
        let name = path
            .file_name()
            .filter(|name| *name != ":memory:")
            .ok_or(JournalError::Input)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent).map_err(|_| JournalError::Storage)?;
        let mut resolved = parent
            .canonicalize()
            .map_err(|_| JournalError::Storage)?
            .join(name);
        if resolved.exists() {
            resolved = resolved.canonicalize().map_err(|_| JournalError::Storage)?;
        }
        let mut lock_name = resolved.as_os_str().to_os_string();
        lock_name.push(".lock");
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(lock_name).map_err(|_| JournalError::Storage)?;
        FileExt::try_lock_exclusive(&lock).map_err(|_| JournalError::Locked)?;
        // Restrict newly created database files before SQLite opens them.
        drop(options.open(&resolved).map_err(|_| JournalError::Storage)?);
        let mut connection = Connection::open(&resolved).map_err(storage)?;
        // Reject an unexpected mode without rewriting an unrelated database's header.
        let mode: String = connection
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .map_err(storage)?;
        if mode != "delete" {
            return Err(JournalError::Storage);
        }
        connection
            .execute_batch(
                "PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA secure_delete=ON;",
            )
            .map_err(storage)?;
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(storage)?;
        if version != 0 && version != 1 {
            return Err(JournalError::Storage);
        }
        let objects: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*'",
                [],
                |row| row.get(0),
            )
            .map_err(storage)?;
        if version == 0 && objects != 0 {
            return Err(JournalError::Storage);
        }
        if version == 1 {
            let tables:i64=connection.query_row("SELECT COUNT(*) FROM sqlite_schema WHERE type='table' AND name IN ('identity','batches','traffic')",[],|row|row.get(0)).map_err(storage)?;
            if tables != 3 || objects != 3 {
                return Err(JournalError::Storage);
            }
        }
        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if version == 0 {
            tx.execute_batch("CREATE TABLE identity (id INTEGER PRIMARY KEY CHECK(id=1), scope TEXT NOT NULL);
                CREATE TABLE batches (id INTEGER PRIMARY KEY AUTOINCREMENT, state TEXT NOT NULL CHECK(state IN ('pending','sending','quarantined')));
                CREATE TABLE traffic (batch_id INTEGER NOT NULL REFERENCES batches(id) ON DELETE CASCADE, user_id INTEGER NOT NULL CHECK(user_id>0), u INTEGER NOT NULL CHECK(u>=0), d INTEGER NOT NULL CHECK(d>=0), PRIMARY KEY(batch_id,user_id));").map_err(storage)?;
        }
        let stored: Option<String> = tx
            .query_row("SELECT scope FROM identity WHERE id=1", [], |row| {
                row.get(0)
            })
            .optional()
            .map_err(storage)?;
        match stored {
            Some(stored) if stored != scope => return Err(JournalError::Scope),
            None if version == 0 => {
                tx.execute("INSERT INTO identity(id,scope) VALUES(1,?1)", [scope])
                    .map_err(storage)?;
            }
            None => return Err(JournalError::Scope),
            _ => {}
        }
        tx.execute(
            "UPDATE batches SET state='quarantined' WHERE state='sending'",
            [],
        )
        .map_err(storage)?;
        tx.execute_batch("PRAGMA user_version=1;")
            .map_err(storage)?;
        tx.commit().map_err(storage)?;
        Ok(Self {
            connection,
            _lock: lock,
        })
    }

    pub fn stage(&mut self, traffic: &[Traffic]) -> Result<i64, JournalError> {
        let mut ids = HashSet::new();
        if traffic.is_empty()
            || traffic.iter().any(|t| {
                t.user_id == 0
                    || t.user_id > i64::MAX as u64
                    || t.u > i64::MAX as u64
                    || t.d > i64::MAX as u64
                    || !ids.insert(t.user_id)
            })
        {
            return Err(JournalError::Input);
        }
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute("INSERT INTO batches(state) VALUES('pending')", [])
            .map_err(storage)?;
        let id = tx.last_insert_rowid();
        {
            let mut insert = tx
                .prepare("INSERT INTO traffic(batch_id,user_id,u,d) VALUES(?1,?2,?3,?4)")
                .map_err(storage)?;
            for row in traffic {
                insert
                    .execute(params![id, row.user_id as i64, row.u as i64, row.d as i64])
                    .map_err(storage)?;
            }
        }
        tx.commit().map_err(storage)?;
        Ok(id)
    }

    pub fn pending(&self) -> Result<Vec<Batch>, JournalError> {
        let mut select = self
            .connection
            .prepare("SELECT id FROM batches WHERE state='pending' ORDER BY id")
            .map_err(storage)?;
        let ids = select
            .query_map([], |row| row.get::<_, i64>(0))
            .map_err(storage)?;
        let mut batches = Vec::new();
        let mut rows = self
            .connection
            .prepare("SELECT user_id,u,d FROM traffic WHERE batch_id=?1 ORDER BY user_id")
            .map_err(storage)?;
        for id in ids {
            let id = id.map_err(storage)?;
            let values = rows
                .query_map([id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let traffic = values
                .into_iter()
                .map(|(user_id, u, d)| {
                    if user_id <= 0 {
                        return Err(JournalError::Storage);
                    }
                    Ok(Traffic {
                        user_id: unsigned(user_id)?,
                        u: unsigned(u)?,
                        d: unsigned(d)?,
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            if traffic.is_empty() {
                return Err(JournalError::Storage);
            }
            batches.push(Batch { id, traffic });
        }
        Ok(batches)
    }

    pub fn mark_sending(&mut self, id: i64) -> Result<(), JournalError> {
        self.transition(
            "UPDATE batches SET state='sending' WHERE id=?1 AND state='pending'",
            id,
        )
    }

    pub fn acknowledge(&mut self, id: i64) -> Result<(), JournalError> {
        self.transition("DELETE FROM batches WHERE id=?1 AND state='sending'", id)
    }

    pub fn quarantine(&mut self, id: i64) -> Result<(), JournalError> {
        self.transition(
            "UPDATE batches SET state='quarantined' WHERE id=?1 AND state='sending'",
            id,
        )
    }

    /// Isolate canceled or interrupted sends without releasing the process lock.
    /// Call only after all send tasks have stopped using this journal.
    pub fn quarantine_inflight(&mut self) -> Result<(), JournalError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        tx.execute(
            "UPDATE batches SET state='quarantined' WHERE state='sending'",
            [],
        )
        .map_err(storage)?;
        tx.commit().map_err(storage)
    }

    fn transition(&mut self, sql: &str, id: i64) -> Result<(), JournalError> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        if tx.execute(sql, [id]).map_err(storage)? != 1 {
            return Err(JournalError::State);
        }
        tx.commit().map_err(storage)
    }

    pub fn summary(&self) -> Result<Summary, JournalError> {
        let pending = unsigned(
            self.connection
                .query_row(
                    "SELECT COUNT(*) FROM batches WHERE state='pending'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(storage)?,
        )?;
        let quarantined = unsigned(
            self.connection
                .query_row(
                    "SELECT COUNT(*) FROM batches WHERE state='quarantined'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(storage)?,
        )?;
        Ok(Summary {
            pending,
            quarantined,
        })
    }
}

fn storage(_: rusqlite::Error) -> JournalError {
    JournalError::Storage
}

fn unsigned(value: i64) -> Result<u64, JournalError> {
    u64::try_from(value).map_err(|_| JournalError::Storage)
}
