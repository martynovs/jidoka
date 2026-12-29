//! The Factory's Failures and their Alerts: opening a Failure or adding a newly affected
//! Project tells the Inboxes concerned in the same transaction; resolving it hides the Alerts.

use jidoka_domain::failure::{Failure, ProvisioningOutcome, Resolution, Standing, Subject, Thing};

use crate::{Error, FailureId};

pub use jidoka_domain::failure::{Refusal as FailureRefusal, Reported};

/// The Failures.
pub trait Failures: Send + Sync {
    /// The open Failure that withholds an Agent kind from placement on this Outpost.
    fn provisioning_failure(&self, outpost: &str, agent: &str) -> Result<Option<FailureId>, Error>;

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

/// An Outpost's typed provisioning Event. Projects come from Worker bindings, never the Event.
#[derive(serde::Deserialize)]
pub struct Provisioned<'a> {
    /// The Host local to the reporting Outpost.
    pub host: &'a str,
    /// The Worker preparing its Worktree, absent for Agent installations.
    pub worker: Option<&'a str>,
    attempt: Option<&'a str>,
    worktree: Option<&'a str>,
    /// Empty only for Project tools.
    pub agent: &'a str,
    /// Pin revision observed before provisioning.
    pub revision: i64,
    /// The reported result.
    pub outcome: ProvisioningOutcome,
    /// The responsible Project file, when known.
    pub file: Option<&'a str>,
    tool: &'a str,
    version: &'a str,
    flag: Option<&'a str>,
}

impl Provisioned<'_> {
    /// A Project report names its preparation and Worktree without exposing an absolute path.
    /// Agent installations have none of those fields.
    pub fn valid_source(
        worker: Option<&str>,
        attempt: Option<&str>,
        worktree: Option<&str>,
        agent: &str,
        file: Option<&str>,
    ) -> bool {
        let hex = |s: &str, len| s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit());
        match (worker, attempt, worktree) {
            (Some(worker), Some(attempt), Some(worktree)) => {
                !worker.is_empty()
                    && agent.is_empty()
                    && hex(attempt, 32)
                    && hex(worktree, 64)
                    && file.is_none_or(relative_file)
            }
            (None, None, None) => !agent.is_empty() && file.is_none(),
            _ => false,
        }
    }

    /// The Worktree's fault key, empty for an Agent installation.
    pub fn worktree(&self) -> Result<&str, Error> {
        if Self::valid_source(
            self.worker,
            self.attempt,
            self.worktree,
            self.agent,
            self.file,
        ) {
            Ok(self.worktree.unwrap_or_default())
        } else {
            Err(Error::Malformed("invalid provisioning source".to_owned()))
        }
    }

    /// A stale Agent observation cannot open or clear a current Failure. Pin removal
    /// itself withdraws the source, even if an Outpost never comes back.
    pub fn matches_pin(&self, pins: &crate::AgentPins) -> bool {
        let prerequisite = self.outcome == ProvisioningOutcome::InstallFailed
            && self.agent == "freehand"
            && self.tool == "uv"
            && self.version == "0.14.0";
        self.revision == pins.revision
            && self.outcome != ProvisioningOutcome::Withdrawn
            && pins.pins.iter().any(|pin| {
                pin.agent == self.agent
                    && (prerequisite || (pin.tool == self.tool && pin.version == self.version))
            })
    }

    /// The information an authorized Inbox needs to correct this installation.
    pub fn detail(&self) -> String {
        let mut detail = match self.worker {
            Some(worker) => format!("Worker {worker}"),
            None => self.agent.to_owned(),
        };
        detail.push_str(match self.outcome {
            ProvisioningOutcome::CliFailed => ": CLI verification failed for ",
            _ => ": installation failed for ",
        });
        detail.push_str(self.tool);
        if !self.version.is_empty() {
            detail.push('@');
            detail.push_str(self.version);
        }
        if let Some(file) = self.file {
            detail.push_str(" in ");
            detail.push_str(file);
        }
        if let Some(flag) = self.flag {
            detail.push_str("; missing ");
            detail.push_str(flag);
        }
        detail
    }
}

fn relative_file(path: &str) -> bool {
    path.len() <= 128
        && path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._+-@".contains(&b))
        })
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
