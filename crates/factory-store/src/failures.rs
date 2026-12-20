//! The Factory's Failures, kept by the same store as its Messages: an Event of a fault joins or opens a Failure, and opening one sends its Alerts
//! to the Inboxes concerned in the same transaction; resolving one hides them.

use jidoka_domain::failure::{Failure, Resolution, Standing, Subject, Thing};

use crate::{Error, FailureId};

pub use jidoka_domain::failure::{Refusal as FailureRefusal, Reported};

/// The Failures.
pub trait Failures: Send + Sync {
    /// An Event of a fault of a kind on a subject. It joins the open Failure of that kind on that subject, or opens one and, in the same
    /// transaction, sends an Alert saying `body` to each Inbox concerned, given the `projects` the fault affects.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn report_failure(
        &self,
        kind: &str,
        subject: &Subject,
        projects: &[String],
        body: &str,
        at: i64,
    ) -> Result<Reported, Error>;

    /// End a Failure, and hide its Alerts.
    ///
    /// # Errors
    /// [`Error::Failure`] when the rules refuse, [`Error::Storage`] when the database fails.
    fn resolve_failure(&self, id: FailureId, how: Resolution, at: i64) -> Result<(), Error>;

    /// A Failure, `None` when there is none of that number.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn failure(&self, id: FailureId) -> Result<Option<Failure>, Error>;

    /// The Failures after a number, in order, up to `limit`: of one kind of fault or of any, the open ones only or all of them.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn failures(
        &self,
        kind: Option<&str>,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error>;

    /// The Failures that the Inboxes of a Project were told of, with Alerts, after a number, in order, up to `limit`: the open ones only, or
    /// all of them. They are what a Project can see of the machinery.
    ///
    /// # Errors
    /// [`Error::Storage`] when the database fails.
    fn project_failures(
        &self,
        project: &str,
        open_only: bool,
        after: FailureId,
        limit: u32,
    ) -> Result<Vec<(FailureId, Failure)>, Error>;
}

/// A Failure as a table keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureRow {
    /// The kind of fault.
    pub kind: String,
    /// `host`, `outpost`, `forge`, `worker` or `coordinator`.
    pub thing: String,
    /// The subject's name.
    pub name: String,
    /// The Outpost of a Host.
    pub outpost: Option<String>,
    /// The Project that sees it.
    pub seen_by: Option<String>,
    /// How many Events reported it.
    pub events: u64,
    /// `open`, `cleared`, `replaced` or `closed`.
    pub standing: String,
}

impl From<&Failure> for FailureRow {
    fn from(failure: &Failure) -> Self {
        let thing = match failure.subject.thing {
            Thing::Host => "host",
            Thing::Outpost => "outpost",
            Thing::Forge => "forge",
            Thing::Worker => "worker",
            Thing::Coordinator => "coordinator",
            Thing::Wrq => "wrq",
        };
        let standing = match failure.standing {
            Standing::Open => "open",
            Standing::Resolved(Resolution::Cleared) => "cleared",
            Standing::Resolved(Resolution::Replaced) => "replaced",
            Standing::Resolved(Resolution::Closed) => "closed",
        };
        Self {
            kind: failure.kind.clone(),
            thing: thing.to_owned(),
            name: failure.subject.name.clone(),
            outpost: failure.subject.outpost.clone(),
            seen_by: failure.subject.seen_by.clone(),
            events: failure.events,
            standing: standing.to_owned(),
        }
    }
}

impl TryFrom<FailureRow> for Failure {
    type Error = String;

    fn try_from(row: FailureRow) -> Result<Self, String> {
        let thing = match row.thing.as_str() {
            "host" => Thing::Host,
            "outpost" => Thing::Outpost,
            "forge" => Thing::Forge,
            "worker" => Thing::Worker,
            "coordinator" => Thing::Coordinator,
            "wrq" => Thing::Wrq,
            other => return Err(format!("a Failure of a {other:?}")),
        };
        let standing = match row.standing.as_str() {
            "open" => Standing::Open,
            "cleared" => Standing::Resolved(Resolution::Cleared),
            "replaced" => Standing::Resolved(Resolution::Replaced),
            "closed" => Standing::Resolved(Resolution::Closed),
            other => return Err(format!("a Failure that is {other:?}")),
        };
        Ok(Self {
            kind: row.kind,
            subject: Subject {
                thing,
                name: row.name,
                outpost: row.outpost,
                seen_by: row.seen_by,
            },
            events: row.events,
            standing,
        })
    }
}
