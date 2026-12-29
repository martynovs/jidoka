use std::collections::BTreeSet;

use crate::{Sealed, SecretError, Secrets, SessionRecord, Sessions};

pub use jidoka_domain::command::{Claim, CommandId, Outcome, WorkerId};

/// A Command the Outpost has read: a start of one Worker for an issue and Role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// The Command's id, which is also its place in the stream the Outpost reads by cursor.
    pub id: CommandId,
    /// The Factory's id of the issue.
    pub issue: String,
    /// The name of the Role.
    pub role: String,
    /// The Worker it starts.
    pub worker: WorkerId,
}

/// A recorded change: what, when, and the details as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Its place in the Outpost's own stream, counted from 1 without a gap.
    pub seq: u64,
    /// When it happened on the Host, in milliseconds since the epoch.
    pub at: i64,
    /// What happened.
    pub kind: String,
    /// The details, as JSON text.
    pub body: String,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The database failed.
    #[error("storage: {0}")]
    Storage(String),
}

/// The Outpost's store.
pub trait OutpostStore: Send + Sync {
    /// Record the Commands and advance the cursor through the place the Factory scanned, in one transaction.
    /// The cursor never moves backwards, even when the Factory reoffers older Commands.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_commands(&self, commands: &[Known], scanned_through: u64) -> Result<(), Error>;

    /// The place the Factory scanned through: where to read on from.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn commands_cursor(&self) -> Result<u64, Error>;

    /// The Commands read that have not been applied, in order.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn unapplied(&self) -> Result<Vec<Known>, Error>;

    /// Apply the Factory's answer to a claim: a start is recorded with its Command id and its Event in one transaction.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn receive(&self, claim: &Claim, at: i64) -> Result<Outcome, Error>;

    /// Learn the supersessions, each with its place in the Factory's stream: record them, stop the Agent of each Worker named, with an
    /// Event, and move the cursor of the supersessions read. Returns the Workers whose Agent was stopped.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn reconcile(
        &self,
        superseded: &[(u64, WorkerId)],
        at: i64,
    ) -> Result<BTreeSet<WorkerId>, Error>;

    /// The place of the last supersession read.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn superseded_cursor(&self) -> Result<u64, Error>;

    /// The Workers whose supersession the Outpost has recorded: their Agents are stopped, and a pass stops any that is still running.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn seen(&self) -> Result<BTreeSet<WorkerId>, Error>;

    /// Record that the program of `worker` in `terminal` ended, with its Event, once: a terminal's ending already recorded records nothing.
    /// Returns whether it was recorded now.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_exit(
        &self,
        terminal: &str,
        worker: &WorkerId,
        body: &str,
        at: i64,
    ) -> Result<bool, Error>;

    /// The Commands whose start is recorded and whose Worker's Agent runs, in order: what an Agent is opened with again after a crash.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn running(&self) -> Result<Vec<Known>, Error>;

    /// The Workers whose Agent ended, as recorded: such an Agent is not opened again.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn exited(&self) -> Result<BTreeSet<WorkerId>, Error>;

    /// The Workers whose Agent runs.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn agents(&self) -> Result<BTreeSet<WorkerId>, Error>;

    /// Record an Event the Outpost observed, and return its place in its stream.
    /// Replaying a `provisioned` Event for the same preparation attempt, tool, version and file
    /// returns its original place. Agent installations have no attempt and are recorded separately.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn record_event(&self, kind: &str, body: &str, at: i64) -> Result<u64, Error>;

    /// The Events after a cursor, in order, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error>;

    /// The `agent_done` Events after a cursor, in order, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn done_events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error>;
}

/// A store of any engine, chosen when the Outpost starts: it passes every call to the engine it holds.
pub struct Dynamic(Box<dyn Engine>);

/// What an engine is: an [`OutpostStore`] that also keeps [`Secrets`] and [`Sessions`].
trait Engine: OutpostStore + Secrets + Sessions {}

impl<T: OutpostStore + Secrets + Sessions> Engine for T {}

impl Dynamic {
    /// A store that is `engine`.
    #[must_use]
    pub fn new(engine: impl OutpostStore + Secrets + Sessions + 'static) -> Self {
        Self(Box::new(engine))
    }
}

impl Sessions for Dynamic {
    fn append_session_chunk(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        source_path: &str,
        byte_offset: u64,
        content: &str,
        at: i64,
    ) -> Result<(), Error> {
        self.0
            .append_session_chunk(worker, issue, role, source_path, byte_offset, content, at)
    }

    fn session_offset(&self, worker: &WorkerId, source_path: &str) -> Result<u64, Error> {
        self.0.session_offset(worker, source_path)
    }

    fn list_sessions(&self) -> Result<Vec<SessionRecord>, Error> {
        self.0.list_sessions()
    }

    fn session_content(&self, worker: &WorkerId) -> Result<String, Error> {
        self.0.session_content(worker)
    }
}

impl Secrets for Dynamic {
    fn secret(&self, name: &str) -> Result<Option<Sealed>, Error> {
        self.0.secret(name)
    }

    fn keep_secret(&self, name: &str, sealed: &Sealed) -> Result<bool, Error> {
        self.0.keep_secret(name, sealed)
    }

    fn rewrap_secrets(
        &self,
        current: &str,
        rewrap: &dyn Fn(&str, &Sealed) -> Result<Sealed, SecretError>,
    ) -> Result<usize, Error> {
        self.0.rewrap_secrets(current, rewrap)
    }
}

impl OutpostStore for Dynamic {
    fn record_commands(&self, commands: &[Known], scanned_through: u64) -> Result<(), Error> {
        self.0.record_commands(commands, scanned_through)
    }

    fn commands_cursor(&self) -> Result<u64, Error> {
        self.0.commands_cursor()
    }

    fn unapplied(&self) -> Result<Vec<Known>, Error> {
        self.0.unapplied()
    }

    fn receive(&self, claim: &Claim, at: i64) -> Result<Outcome, Error> {
        self.0.receive(claim, at)
    }

    fn reconcile(
        &self,
        superseded: &[(u64, WorkerId)],
        at: i64,
    ) -> Result<BTreeSet<WorkerId>, Error> {
        self.0.reconcile(superseded, at)
    }

    fn superseded_cursor(&self) -> Result<u64, Error> {
        self.0.superseded_cursor()
    }

    fn seen(&self) -> Result<BTreeSet<WorkerId>, Error> {
        self.0.seen()
    }

    fn record_exit(
        &self,
        terminal: &str,
        worker: &WorkerId,
        body: &str,
        at: i64,
    ) -> Result<bool, Error> {
        self.0.record_exit(terminal, worker, body, at)
    }

    fn running(&self) -> Result<Vec<Known>, Error> {
        self.0.running()
    }

    fn exited(&self) -> Result<BTreeSet<WorkerId>, Error> {
        self.0.exited()
    }

    fn agents(&self) -> Result<BTreeSet<WorkerId>, Error> {
        self.0.agents()
    }

    fn record_event(&self, kind: &str, body: &str, at: i64) -> Result<u64, Error> {
        self.0.record_event(kind, body, at)
    }

    fn events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.events_after(after, limit)
    }

    fn done_events_after(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.done_events_after(after, limit)
    }
}
