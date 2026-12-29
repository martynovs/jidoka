use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard};

use jidoka_domain::command::{Claim, CommandId, Outcome, Outpost, WorkerId};
use jidoka_outpost_store::{Error, Event, Known, OutpostStore};
use postgres::{Client, NoTls, Transaction};

const TABLES: &str = "
CREATE TABLE IF NOT EXISTS known (
    id BIGINT PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, worker TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS applied (id BIGINT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS seen (worker TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS agents (worker TEXT PRIMARY KEY);
CREATE TABLE IF NOT EXISTS exits (terminal TEXT NOT NULL, worker TEXT NOT NULL, PRIMARY KEY (terminal, worker));
CREATE TABLE IF NOT EXISTS cursors (name TEXT PRIMARY KEY, value BIGINT NOT NULL);
CREATE TABLE IF NOT EXISTS secrets (
    name TEXT PRIMARY KEY, key TEXT NOT NULL, wrapped BYTEA NOT NULL, nonce BYTEA NOT NULL, ciphertext BYTEA NOT NULL, last_four TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS events (
    seq BIGINT PRIMARY KEY, at BIGINT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS agent_done_events ON events (seq) WHERE kind = 'agent_done';
CREATE UNIQUE INDEX IF NOT EXISTS project_install_events ON events (
    (body::jsonb ->> 'attempt'), (body::jsonb ->> 'tool'), (body::jsonb ->> 'version'),
    (COALESCE(body::jsonb ->> 'file', ''))
) WHERE kind = 'provisioned' AND body::jsonb ->> 'attempt' IS NOT NULL;
CREATE TABLE IF NOT EXISTS sessions (
    worker TEXT PRIMARY KEY, issue TEXT NOT NULL, role TEXT NOT NULL, source_path TEXT NOT NULL, byte_offset BIGINT NOT NULL, updated_at BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS session_chunks (
    worker TEXT NOT NULL, seq BIGINT NOT NULL, at BIGINT NOT NULL, content TEXT NOT NULL, PRIMARY KEY (worker, seq)
);
";

#[expect(
    clippy::needless_pass_by_value,
    reason = "a function path for `map_err`, which hands the error over by value"
)]
pub(crate) fn storage(error: postgres::Error) -> Error {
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

/// The Outpost's store in one Postgres schema.
pub struct Postgres {
    client: Mutex<Client>,
    url: String,
    schema: String,
}

impl Postgres {
    /// Connect to the database at `url` and use the schema `schema`, made if it is not there with its tables.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database cannot be reached or the schema made.
    pub fn connect(url: &str, schema: &str) -> Result<Self, Error> {
        if !schema
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(Error::Storage(format!("not a schema name: {schema}")));
        }
        Ok(Self {
            client: Mutex::new(open(url, schema)?),
            url: url.to_owned(),
            schema: schema.to_owned(),
        })
    }

    /// The connection, made again first if the database ended it (a restart, a failover, a proxy that dropped it): the call that found it
    /// gone failed, and the next one finds it back.
    pub(crate) fn lock(&self) -> Result<MutexGuard<'_, Client>, Error> {
        let mut client = self
            .client
            .lock()
            .map_err(|error| Error::Storage(format!("the connection lock is poisoned: {error}")))?;
        if client.is_closed() {
            *client = open(&self.url, &self.schema)?;
        }
        Ok(client)
    }

    /// Run `body` in one transaction: it commits when `body` succeeds and is undone when it fails.
    pub(crate) fn transact<T>(
        &self,
        body: impl FnOnce(&mut Transaction<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let mut client = self.lock()?;
        let mut transaction = client.transaction().map_err(storage)?;
        // One writer at a time: the Events are counted from 1 without a gap, which a sequence that survives a rollback cannot give.
        transaction
            .execute("SELECT pg_advisory_xact_lock(7281002)", &[])
            .map_err(storage)?;
        let value = body(&mut transaction)?;
        transaction.commit().map_err(storage)?;
        Ok(value)
    }

    fn column(&self, sql: &str) -> Result<Vec<String>, Error> {
        let mut client = self.lock()?;
        Ok(client
            .query(sql, &[])
            .map_err(storage)?
            .iter()
            .map(|row| row.get(0))
            .collect())
    }

    fn cursor(&self, name: &str) -> Result<u64, Error> {
        let mut client = self.lock()?;
        client
            .query_opt("SELECT value FROM cursors WHERE name = $1", &[&name])
            .map_err(storage)?
            .map_or(Ok(0), |row| unsigned(row.get(0)))
    }
}

fn load(transaction: &mut Transaction<'_>) -> Result<Outpost, Error> {
    let commands =
        |transaction: &mut Transaction<'_>, table: &str| -> Result<BTreeSet<CommandId>, Error> {
            transaction
                .query(&format!("SELECT id FROM {table}"), &[])
                .map_err(storage)?
                .iter()
                .map(|row| Ok(CommandId(unsigned(row.get(0))?)))
                .collect()
        };
    let workers =
        |transaction: &mut Transaction<'_>, table: &str| -> Result<BTreeSet<WorkerId>, Error> {
            Ok(transaction
                .query(&format!("SELECT worker FROM {table}"), &[])
                .map_err(storage)?
                .iter()
                .map(|row| WorkerId(row.get(0)))
                .collect())
        };
    Ok(Outpost::restore(
        commands(transaction, "known")?,
        commands(transaction, "applied")?,
        workers(transaction, "seen")?,
        workers(transaction, "agents")?,
    ))
}

fn set_cursor(transaction: &mut Transaction<'_>, name: &str, value: u64) -> Result<(), Error> {
    transaction
        .execute(
            "INSERT INTO cursors (name, value) VALUES ($1, $2)
             ON CONFLICT (name) DO UPDATE SET value = GREATEST(cursors.value, excluded.value)",
            &[&name, &signed(value)?],
        )
        .map_err(storage)?;
    Ok(())
}

fn event(transaction: &mut Transaction<'_>, at: i64, kind: &str, body: &str) -> Result<u64, Error> {
    let seq: i64 = transaction
        .query_one(
            "INSERT INTO events (seq, at, kind, body)
             SELECT COALESCE(MAX(seq), 0) + 1, $1, $2, $3 FROM events RETURNING seq",
            &[&at, &kind, &body],
        )
        .map_err(storage)?
        .get(0);
    unsigned(seq)
}

fn knowns(rows: &[postgres::Row]) -> Result<Vec<Known>, Error> {
    rows.iter()
        .map(|row| {
            Ok(Known {
                id: CommandId(unsigned(row.get(0))?),
                issue: row.get(1),
                role: row.get(2),
                worker: WorkerId(row.get(3)),
            })
        })
        .collect()
}

impl OutpostStore for Postgres {
    fn record_commands(&self, commands: &[Known], scanned_through: u64) -> Result<(), Error> {
        self.transact(|transaction| {
            for known in commands {
                transaction
                    .execute(
                        "INSERT INTO known (id, issue, role, worker) VALUES ($1, $2, $3, $4) ON CONFLICT DO NOTHING",
                        &[&signed(known.id.0)?, &known.issue, &known.role, &known.worker.0],
                    )
                    .map_err(storage)?;
            }
            set_cursor(transaction, "commands", scanned_through)
        })
    }

    fn commands_cursor(&self) -> Result<u64, Error> {
        self.cursor("commands")
    }

    fn unapplied(&self) -> Result<Vec<Known>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                "SELECT id, issue, role, worker FROM known WHERE id NOT IN (SELECT id FROM applied) ORDER BY id",
                &[],
            )
            .map_err(storage)?;
        knowns(&rows)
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
                            "INSERT INTO applied (id) VALUES ($1)",
                            &[&signed(claim.id.0)?],
                        )
                        .map_err(storage)?;
                    transaction
                        .execute(
                            "INSERT INTO agents (worker) VALUES ($1) ON CONFLICT DO NOTHING",
                            &[&claim.worker.0],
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
                        "INSERT INTO seen (worker) VALUES ($1) ON CONFLICT DO NOTHING",
                        &[&worker.0],
                    )
                    .map_err(storage)?;
                transaction
                    .execute("DELETE FROM agents WHERE worker = $1", &[&worker.0])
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
        self.cursor("superseded")
    }

    fn seen(&self) -> Result<BTreeSet<WorkerId>, Error> {
        Ok(self
            .column("SELECT worker FROM seen")?
            .into_iter()
            .map(WorkerId)
            .collect())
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
                    "INSERT INTO exits (terminal, worker) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                    &[&terminal, &worker.0],
                )
                .map_err(storage)?;
            if fresh == 0 {
                return Ok(false);
            }
            // The Agent has ended: a supersession after this stops nothing.
            transaction
                .execute("DELETE FROM agents WHERE worker = $1", &[&worker.0])
                .map_err(storage)?;
            event(transaction, at, "worker_exited", body)?;
            Ok(true)
        })
    }

    fn running(&self) -> Result<Vec<Known>, Error> {
        let mut client = self.lock()?;
        let rows = client
            .query(
                "SELECT id, issue, role, worker FROM known
                 WHERE id IN (SELECT id FROM applied) AND worker IN (SELECT worker FROM agents) ORDER BY id",
                &[],
            )
            .map_err(storage)?;
        knowns(&rows)
    }

    fn exited(&self) -> Result<BTreeSet<WorkerId>, Error> {
        Ok(self
            .column("SELECT worker FROM exits")?
            .into_iter()
            .map(WorkerId)
            .collect())
    }

    fn agents(&self) -> Result<BTreeSet<WorkerId>, Error> {
        Ok(self
            .column("SELECT worker FROM agents")?
            .into_iter()
            .map(WorkerId)
            .collect())
    }

    fn record_event(&self, kind: &str, body: &str, at: i64) -> Result<u64, Error> {
        self.transact(|transaction| {
            if kind == "provisioned"
                && let Some(row) = transaction
                    .query_opt(
                        "SELECT seq FROM events, (SELECT $1::text::jsonb AS incoming) AS report
                         WHERE kind = 'provisioned' AND body::jsonb ->> 'attempt' IS NOT NULL
                         AND body::jsonb ->> 'attempt' = incoming ->> 'attempt'
                         AND body::jsonb ->> 'tool' = incoming ->> 'tool'
                         AND body::jsonb ->> 'version' = incoming ->> 'version'
                         AND COALESCE(body::jsonb ->> 'file', '') = COALESCE(incoming ->> 'file', '')",
                        &[&body],
                    )
                    .map_err(storage)?
            {
                return unsigned(row.get(0));
            }
            event(transaction, at, kind, body)
        })
    }

    fn events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        read_events(
            &mut *self.lock()?,
            "SELECT seq, at, kind, body FROM events WHERE seq > $1 ORDER BY seq LIMIT $2",
            after,
            limit,
        )
    }

    fn done_events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        read_events(
            &mut *self.lock()?,
            "SELECT seq, at, kind, body FROM events
             WHERE kind = 'agent_done' AND seq > $1 ORDER BY seq LIMIT $2",
            after,
            limit,
        )
    }
}

fn read_events(
    client: &mut Client,
    sql: &str,
    after: u64,
    limit: u32,
) -> Result<Vec<Event>, Error> {
    client
        .query(sql, &[&signed(after)?, &i64::from(limit)])
        .map_err(storage)?
        .iter()
        .map(|row| {
            Ok(Event {
                seq: unsigned(row.get(0))?,
                at: row.get(1),
                kind: row.get(2),
                body: row.get(3),
            })
        })
        .collect()
}

/// A connection that uses the schema, which is made with its tables if it is not there.
fn open(url: &str, schema: &str) -> Result<Client, Error> {
    let mut client = Client::connect(url, NoTls).map_err(storage)?;
    client
        .batch_execute(&format!(
            "CREATE SCHEMA IF NOT EXISTS {schema}; SET search_path TO {schema}; {TABLES}"
        ))
        .map_err(storage)?;
    Ok(client)
}
