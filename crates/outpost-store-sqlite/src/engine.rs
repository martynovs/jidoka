use std::collections::BTreeSet;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use jidoka_domain::command::{Claim, CommandId, Outcome, Outpost, WorkerId};
use jidoka_outpost_store::{Error, Event, Known, OutpostStore};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS known (
    id INTEGER PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS applied (id INTEGER PRIMARY KEY);
CREATE TABLE IF NOT EXISTS seen (worker TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS agents (worker TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS exits (terminal TEXT NOT NULL, worker TEXT NOT NULL, PRIMARY KEY (terminal, worker));
CREATE TABLE IF NOT EXISTS cursors (name TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS secrets (
    name TEXT PRIMARY KEY, key TEXT NOT NULL, wrapped BLOB NOT NULL, nonce BLOB NOT NULL, ciphertext BLOB NOT NULL, last_four TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_done_events ON events (seq) WHERE kind = 'agent_done';
CREATE UNIQUE INDEX IF NOT EXISTS project_install_events ON events (
    body ->> 'attempt', body ->> 'tool', body ->> 'version', COALESCE(body ->> 'file', '')
) WHERE kind = 'provisioned' AND body ->> 'attempt' IS NOT NULL;
CREATE TABLE IF NOT EXISTS sessions (
    worker TEXT PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, source_path TEXT NOT NULL, byte_offset INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS session_chunks (
    worker TEXT NOT NULL, seq INTEGER NOT NULL, at INTEGER NOT NULL, content TEXT NOT NULL, PRIMARY KEY (worker, seq)
);
";

#[expect(
    clippy::needless_pass_by_value,
    reason = "a function path for `map_err`, which hands the error over by value"
)]
pub(crate) fn storage(error: rusqlite::Error) -> Error {
    Error::Storage(error.to_string())
}

fn unsigned(value: i64) -> Result<u64, Error> {
    u64::try_from(value)
        .map_err(|error| Error::Storage(format!("negative number {value}: {error}")))
}

fn signed(value: u64) -> Result<i64, Error> {
    i64::try_from(value)
        .map_err(|error| Error::Storage(format!("number {value} out of range: {error}")))
}

/// The Outpost's store in one SQLite database.
pub struct Sqlite {
    connection: Mutex<Connection>,
}

impl Sqlite {
    /// A store in memory, which is gone when it is dropped.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database cannot be made.
    pub fn memory() -> Result<Self, Error> {
        Self::with(Connection::open_in_memory().map_err(storage)?)
    }

    /// A store in the file at `path`, made if it is not there.
    ///
    /// # Errors
    /// [`Error::Storage`] when the file cannot be opened.
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::with(Connection::open(path).map_err(storage)?)
    }

    fn with(connection: Connection) -> Result<Self, Error> {
        // Another process of the same user may write the file.
        connection
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;")
            .map_err(storage)?;
        connection.execute_batch(SCHEMA).map_err(storage)?;
        Ok(Self {
            connection: Mutex::new(connection),
        })
    }

    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Connection>, Error> {
        self.connection
            .lock()
            .map_err(|error| Error::Storage(format!("the connection lock is poisoned: {error}")))
    }

    /// Run `body` in one transaction: it commits when `body` succeeds and is undone when it fails.
    pub(crate) fn transact<T>(
        &self,
        body: impl FnOnce(&Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut connection = self.lock()?;
        // Immediate: it takes the write lock when it begins, so another writer is waited for (`busy_timeout`) and not refused when this one
        // reads first and writes after.
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(storage)?;
        let value = body(&transaction)?;
        transaction.commit().map_err(storage)?;
        Ok(value)
    }
}

fn column<T: rusqlite::types::FromSql, V: Ord>(
    connection: &Connection,
    sql: &str,
    wrap: impl Fn(T) -> V,
) -> Result<BTreeSet<V>, Error> {
    let mut statement = connection.prepare(sql).map_err(storage)?;
    let rows = statement
        .query_map([], |row| row.get::<_, T>(0))
        .map_err(storage)?;
    rows.map(|row| row.map(&wrap).map_err(storage)).collect()
}

fn workers(connection: &Connection, table: &str) -> Result<BTreeSet<WorkerId>, Error> {
    column(connection, &format!("SELECT worker FROM {table}"), WorkerId)
}

fn commands(connection: &Connection, table: &str) -> Result<BTreeSet<CommandId>, Error> {
    let numbers: BTreeSet<i64> = column(connection, &format!("SELECT id FROM {table}"), |n| n)?;
    numbers
        .into_iter()
        .map(|n| unsigned(n).map(CommandId))
        .collect()
}

/// What the Outpost keeps, as the domain machine.
fn load(connection: &Connection) -> Result<Outpost, Error> {
    Ok(Outpost::restore(
        commands(connection, "known")?,
        commands(connection, "applied")?,
        workers(connection, "seen")?,
        workers(connection, "agents")?,
    ))
}

fn cursor(connection: &Connection, name: &str) -> Result<u64, Error> {
    let value: Option<i64> = connection
        .query_row(
            "SELECT value FROM cursors WHERE name = ?1",
            params![name],
            |row| row.get(0),
        )
        .map(Some)
        .or_else(|error| match error {
            rusqlite::Error::QueryReturnedNoRows => Ok(None),
            other => Err(other),
        })
        .map_err(storage)?;
    value.map_or(Ok(0), unsigned)
}

fn set_cursor(transaction: &Transaction<'_>, name: &str, value: u64) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO cursors (name, value) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET value = MAX(value, excluded.value)",
            params![name, signed(value)?],
        )
        .map_err(storage)?;
    Ok(())
}

fn event(transaction: &Transaction<'_>, at: i64, kind: &str, body: &str) -> Result<u64, Error> {
    transaction
        .execute(
            "INSERT INTO events (at, kind, body) VALUES (?1, ?2, ?3)",
            params![at, kind, body],
        )
        .map_err(storage)?;
    unsigned(transaction.last_insert_rowid())
}

impl OutpostStore for Sqlite {
    fn record_commands(&self, commands: &[Known], scanned_through: u64) -> Result<(), Error> {
        self.transact(|transaction| {
            for known in commands {
                transaction
                    .execute(
                        "INSERT OR IGNORE INTO known (id, issue, role, worker) VALUES (?1, ?2, ?3, ?4)",
                        params![signed(known.id.0)?, known.issue, known.role, known.worker.0],
                    )
                    .map_err(storage)?;
            }
            set_cursor(transaction, "commands", scanned_through)
        })
    }

    fn commands_cursor(&self) -> Result<u64, Error> {
        cursor(&*self.lock()?, "commands")
    }

    fn unapplied(&self) -> Result<Vec<Known>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT id, issue, role, worker FROM known WHERE id NOT IN (SELECT id FROM applied) ORDER BY id",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(storage)?;
        let mut unapplied = Vec::new();
        for row in rows {
            let (id, issue, role, worker) = row.map_err(storage)?;
            unapplied.push(Known {
                id: CommandId(unsigned(id)?),
                issue,
                role,
                worker: WorkerId(worker),
            });
        }
        Ok(unapplied)
    }

    fn receive(&self, claim: &Claim, at: i64) -> Result<Outcome, Error> {
        self.transact(|transaction| {
            let mut outpost = load(transaction)?;
            let outcome = outpost.receive(claim);
            let body =
                serde_json::json!({"worker": claim.worker.0, "command": claim.id.0}).to_string();
            match outcome {
                Outcome::Started => {
                    transaction
                        .execute(
                            "INSERT INTO applied (id) VALUES (?1)",
                            params![signed(claim.id.0)?],
                        )
                        .map_err(storage)?;
                    transaction
                        .execute(
                            "INSERT OR IGNORE INTO agents (worker) VALUES (?1)",
                            params![claim.worker.0],
                        )
                        .map_err(storage)?;
                    event(transaction, at, "worker_started", &body)?;
                }
                Outcome::Superseded => {
                    event(transaction, at, "grant_dropped", &body)?;
                }
                Outcome::Duplicate | Outcome::Refused => {}
            }
            Ok(outcome)
        })
    }

    fn reconcile(
        &self,
        superseded: &[(u64, WorkerId)],
        at: i64,
    ) -> Result<BTreeSet<WorkerId>, Error> {
        self.transact(|transaction| {
            let mut outpost = load(transaction)?;
            let named: BTreeSet<WorkerId> = superseded
                .iter()
                .map(|(_, worker)| worker.clone())
                .collect();
            let stopped = outpost.reconcile(&named);
            for worker in &named {
                transaction
                    .execute(
                        "INSERT OR IGNORE INTO seen (worker) VALUES (?1)",
                        params![worker.0],
                    )
                    .map_err(storage)?;
                transaction
                    .execute("DELETE FROM agents WHERE worker = ?1", params![worker.0])
                    .map_err(storage)?;
            }
            for worker in &stopped {
                let body = serde_json::json!({"worker": worker.0}).to_string();
                event(transaction, at, "worker_stopped", &body)?;
            }
            if let Some(last) = superseded.iter().map(|(seq, _)| *seq).max() {
                set_cursor(transaction, "superseded", last)?;
            }
            Ok(stopped)
        })
    }

    fn superseded_cursor(&self) -> Result<u64, Error> {
        cursor(&*self.lock()?, "superseded")
    }

    fn seen(&self) -> Result<BTreeSet<WorkerId>, Error> {
        workers(&*self.lock()?, "seen")
    }

    fn record_exit(
        &self,
        terminal: &str,
        worker: &WorkerId,
        body: &str,
        at: i64,
    ) -> Result<bool, Error> {
        self.transact(|transaction| {
            let fresh = transaction
                .execute(
                    "INSERT OR IGNORE INTO exits (terminal, worker) VALUES (?1, ?2)",
                    params![terminal, worker.0],
                )
                .map_err(storage)?;
            if fresh == 0 {
                return Ok(false);
            }
            // The Agent has ended: a supersession after this stops nothing.
            transaction
                .execute("DELETE FROM agents WHERE worker = ?1", params![worker.0])
                .map_err(storage)?;
            event(transaction, at, "worker_exited", body)?;
            Ok(true)
        })
    }

    fn running(&self) -> Result<Vec<Known>, Error> {
        let connection = self.lock()?;
        let mut statement = connection
            .prepare(
                "SELECT id, issue, role, worker FROM known
                 WHERE id IN (SELECT id FROM applied) AND worker IN (SELECT worker FROM agents) ORDER BY id",
            )
            .map_err(storage)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .map_err(storage)?;
        let mut running = Vec::new();
        for row in rows {
            let (id, issue, role, worker) = row.map_err(storage)?;
            running.push(Known {
                id: CommandId(unsigned(id)?),
                issue,
                role,
                worker: WorkerId(worker),
            });
        }
        Ok(running)
    }

    fn exited(&self) -> Result<BTreeSet<WorkerId>, Error> {
        workers(&*self.lock()?, "exits")
    }

    fn agents(&self) -> Result<BTreeSet<WorkerId>, Error> {
        workers(&*self.lock()?, "agents")
    }

    fn record_event(&self, kind: &str, body: &str, at: i64) -> Result<u64, Error> {
        self.transact(|transaction| {
            // Even an ignored insert can advance SQLite's AUTOINCREMENT and leave a gap.
            if kind == "provisioned"
                && let Some(seq) = transaction
                    .query_row(
                        "SELECT seq FROM events WHERE kind = 'provisioned'
                         AND body ->> 'attempt' IS NOT NULL
                         AND body ->> 'attempt' = ?1 ->> 'attempt'
                         AND body ->> 'tool' = ?1 ->> 'tool'
                         AND body ->> 'version' = ?1 ->> 'version'
                         AND COALESCE(body ->> 'file', '') = COALESCE(?1 ->> 'file', '')",
                        [body],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(storage)?
            {
                return unsigned(seq);
            }
            event(transaction, at, kind, body)
        })
    }

    fn events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        read_events(
            &*self.lock()?,
            "SELECT seq, at, kind, body FROM events WHERE seq > ?1 ORDER BY seq LIMIT ?2",
            after,
            limit,
        )
    }

    fn done_events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        read_events(
            &*self.lock()?,
            "SELECT seq, at, kind, body FROM events
             WHERE kind = 'agent_done' AND seq > ?1 ORDER BY seq LIMIT ?2",
            after,
            limit,
        )
    }
}

fn read_events(
    connection: &Connection,
    sql: &str,
    after: u64,
    limit: u32,
) -> Result<Vec<Event>, Error> {
    let mut statement = connection.prepare(sql).map_err(storage)?;
    let rows = statement
        .query_map(params![signed(after)?, limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(storage)?;
    rows.map(|row| {
        let (seq, at, kind, body) = row.map_err(storage)?;
        Ok(Event {
            seq: unsigned(seq)?,
            at,
            kind,
            body,
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn storage_error<T>(result: &Result<T, Error>) -> bool {
        matches!(result, Err(Error::Storage(_)))
    }

    fn known() -> Known {
        Known {
            id: CommandId(1),
            issue: "i1".to_owned(),
            role: "developer".to_owned(),
            worker: WorkerId("w1".to_owned()),
        }
    }

    fn grant() -> Claim {
        Claim {
            id: CommandId(1),
            worker: WorkerId("w1".to_owned()),
            granted: true,
        }
    }

    /// Every call, each answering whether it failed with a storage error.
    fn failures(store: &Sqlite) -> Vec<bool> {
        vec![
            storage_error(&store.commands_cursor()),
            storage_error(&store.unapplied()),
            storage_error(&store.superseded_cursor()),
            storage_error(&store.agents()),
            storage_error(&store.events_after(0, 10)),
            storage_error(&store.record_commands(&[known()], 1)),
            storage_error(&store.receive(&grant(), 1)),
            storage_error(&store.reconcile(&[(1, WorkerId("w1".to_owned()))], 1)),
            storage_error(&store.record_event("working", "{}", 1)),
        ]
    }

    #[test]
    fn a_missing_table_is_a_storage_error() {
        for table in ["known", "applied", "seen", "agents", "cursors", "events"] {
            let store = Sqlite::memory().unwrap();
            store
                .lock()
                .unwrap()
                .execute_batch(&format!("DROP TABLE {table}"))
                .unwrap();
            assert!(failures(&store).contains(&true), "{table}");
        }
    }

    #[test]
    fn a_row_that_cannot_be_read_back_is_a_storage_error() {
        for (table, row) in [
            ("applied", "INSERT INTO applied (id) VALUES (-1)"),
            (
                "known",
                "INSERT INTO known (id, issue, role, worker) VALUES (-1, 'i', 'r', 'w')",
            ),
            (
                "cursors",
                "INSERT INTO cursors (name, value) VALUES ('commands', -1)",
            ),
        ] {
            let store = Sqlite::memory().unwrap();
            store.lock().unwrap().execute(row, []).unwrap();
            assert!(failures(&store).contains(&true), "{table}");
        }
        unsigned(-1).unwrap_err();
        signed(u64::MAX).unwrap_err();
    }

    #[test]
    fn a_poisoned_lock_is_a_storage_error() {
        let store = Arc::new(Sqlite::memory().unwrap());
        let other = Arc::clone(&store);
        drop(
            std::thread::spawn(move || {
                let _guard = other.connection.lock().unwrap();
                panic!("a thread dies holding the lock");
            })
            .join(),
        );
        assert!(storage_error(&store.agents()));
    }
}
