//! The Factory's store port: its state and its Events, written in one transaction by the code that applies a step
//! ([ADR 0007](../../../docs/adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).
//!
//! The port is blocking: an engine is a database, and a shell that is asynchronous runs a call on a thread of its own.

pub use jidoka_domain::command::{Claim, CommandId, Refusal, Status, WorkerId};

/// The issue and Role that one record of Commands is for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    /// The Factory's id of the issue.
    pub issue: String,
    /// The name of the Role.
    pub role: String,
}

/// An issue of a Project on its Forge, as the Factory first sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// The Factory's id of the Project.
    pub project: String,
    /// Its number on the Forge.
    pub number: u64,
    /// Its title.
    pub title: String,
}

/// A recorded Command, as an Outpost reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    /// The Command's id, which is also its place in the stream an Outpost reads by cursor.
    pub id: CommandId,
    /// The issue and Role it is for.
    pub key: Key,
    /// The Worker it starts.
    pub worker: WorkerId,
}

/// The Factory's answer to a claim, with the Command it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// Whether the claim is granted, and for which Worker.
    pub claim: Claim,
    /// Where the Command stands after the claim: a refused claim of a voided Command says so.
    pub standing: Status,
    /// The Command claimed.
    pub command: Stored,
}

/// A recorded change: what, when, and the details as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Its place in its stream, counted from 1 without a gap.
    pub seq: u64,
    /// When it happened, in milliseconds since the epoch.
    pub at: i64,
    /// What happened.
    pub kind: String,
    /// The details, as JSON text.
    pub body: String,
}

/// Why a call failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The rules refused the change.
    #[error("refused: {0:?}")]
    Refused(Refusal),
    /// A batch of Events that is not one stretch of a stream, each Event one after the last.
    #[error("malformed: {0}")]
    Malformed(String),
    /// The database failed.
    #[error("storage: {0}")]
    Storage(String),
}

/// The Factory's store.
pub trait Store: Send + Sync {
    /// Make `worker` the first current Worker of `key` and record its start, with an Event.
    ///
    /// # Errors
    /// [`Error::Refused`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn place(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error>;

    /// Make `worker` the current Worker of `key`, void the old Worker's unclaimed Commands and record the start, with an Event.
    ///
    /// # Errors
    /// As [`Store::place`].
    fn supersede(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error>;

    /// Answer a claim from the store; `None` when there is no such Command. A grant is recorded, with an Event.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn claim(&self, id: CommandId, at: i64) -> Result<Option<Answer>, Error>;

    /// Register an issue that the Factory has no record of, and in the same transaction make `worker` the first current Worker of `role` on
    /// it, with an Event for each. `None` when the issue was registered before: nothing is written.
    ///
    /// # Errors
    /// [`Error::Refused`] when the rules refuse the placement, [`Error::Storage`] when the database fails.
    fn adopt_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: WorkerId,
        at: i64,
    ) -> Result<Option<CommandId>, Error>;

    /// The Commands after a cursor, in order, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn commands_after(&self, after: u64, limit: u32) -> Result<Vec<Stored>, Error>;

    /// The supersessions after a cursor, in order, up to `limit`, each with its place in that stream.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error>;

    /// Keep the Events of an Outpost that continue its stream and ignore the rest; answers how far the stream is held.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn accept_events(&self, outpost: &str, events: &[Event]) -> Result<u64, Error>;

    /// How far an Outpost's stream is held without a gap.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn held(&self, outpost: &str) -> Result<u64, Error>;

    /// The Events of the Factory's own record after a cursor, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error>;

    /// The Events kept from an Outpost after a cursor, up to `limit`.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error>;
}

/// A store of any engine, chosen when the Factory starts: it passes every call to the engine it holds.
pub struct Dynamic(Box<dyn Store>);

impl Dynamic {
    /// A store that is `engine`.
    #[must_use]
    pub fn new(engine: impl Store + 'static) -> Self {
        Self(Box::new(engine))
    }
}

impl Store for Dynamic {
    fn place(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.0.place(key, worker, at)
    }

    fn supersede(&self, key: &Key, worker: WorkerId, at: i64) -> Result<CommandId, Error> {
        self.0.supersede(key, worker, at)
    }

    fn claim(&self, id: CommandId, at: i64) -> Result<Option<Answer>, Error> {
        self.0.claim(id, at)
    }

    fn adopt_issue(
        &self,
        issue: &Issue,
        role: &str,
        worker: WorkerId,
        at: i64,
    ) -> Result<Option<CommandId>, Error> {
        self.0.adopt_issue(issue, role, worker, at)
    }

    fn commands_after(&self, after: u64, limit: u32) -> Result<Vec<Stored>, Error> {
        self.0.commands_after(after, limit)
    }

    fn superseded_after(&self, after: u64, limit: u32) -> Result<Vec<(u64, WorkerId)>, Error> {
        self.0.superseded_after(after, limit)
    }

    fn accept_events(&self, outpost: &str, events: &[Event]) -> Result<u64, Error> {
        self.0.accept_events(outpost, events)
    }

    fn held(&self, outpost: &str) -> Result<u64, Error> {
        self.0.held(outpost)
    }

    fn events(&self, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.events(after, limit)
    }

    fn outpost_events(&self, outpost: &str, after: u64, limit: u32) -> Result<Vec<Event>, Error> {
        self.0.outpost_events(outpost, after, limit)
    }
}
