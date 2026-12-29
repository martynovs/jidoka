//! A Worker's preparation is a Wait, distinct from a running Agent waiting for a Decision.

use jidoka_domain::provisioning::{Action, Attempt, transition};

use crate::{CommandId, Error, WorkerId};

/// One operation on the Outpost's private attempt to start a claimed Worker.
#[derive(Debug, Clone, Copy)]
pub struct Preparation<'a> {
    /// Worker named by the Command.
    pub worker: &'a WorkerId,
    /// Command the Outpost claimed.
    pub command: CommandId,
    /// Fresh for each new terminal, unchanged across retries and adoption.
    pub attempt: &'a str,
    /// Revision the Outpost verified.
    pub revision: i64,
    /// Kind in the Brief, or empty for an explicit program.
    pub agent: &'a str,
    /// What the Outpost is asking or reporting.
    pub action: Action,
}

/// The Host and absolute deadline of an admitted attempt, unchanged on replay.
#[derive(Debug, PartialEq, Eq)]
pub struct PreparationDecision {
    /// Named Host of the claim.
    pub host: String,
    /// Factory time in milliseconds; only confirmation or abandonment can succeed from then on.
    pub deadline: i64,
}

/// A Worker whose Agent has not been confirmed running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreparationWait {
    /// Only an outstanding attempt has a deadline. Refusal and abandonment still leave a Wait.
    pub deadline: Option<i64>,
    /// The Factory recorded expiry; it does not know whether an authorized Agent started.
    pub timed_out: bool,
    /// A provisioning Failure blocking this Worktree or its selected Agent on the bound Host.
    pub failure: Option<crate::FailureId>,
}

/// An admitted transition, including whether it needs a write.
pub struct PreparationChange {
    /// Phase to store.
    pub phase: &'static str,
    /// Deadline fixed when the attempt began.
    pub deadline: i64,
    /// Replaying a confirmation must not move the silence clock.
    pub changed: bool,
}

impl Preparation<'_> {
    /// Apply the domain guard to the claim and attempt read in the engine's write transaction.
    pub fn decide(
        &self,
        phase: Option<&str>,
        same_attempt: bool,
        deadline: Option<i64>,
        eligible: bool,
        now: i64,
    ) -> Result<Option<PreparationChange>, Error> {
        let previous = match phase {
            None | Some("waiting") => None,
            Some("preparing") => Some(Attempt::Preparing),
            Some("authorized") => Some(Attempt::Authorized),
            Some("started") => Some(Attempt::Started),
            Some("abandoned") => Some(Attempt::Abandoned),
            Some(other) => {
                return Err(Error::Storage(format!("unknown preparation phase {other}")));
            }
        };
        let expired = deadline.is_some_and(|limit| now >= limit);
        let Some(next) = transition(previous, same_attempt, self.action, eligible, expired) else {
            return Ok(None);
        };
        Ok(Some(PreparationChange {
            phase: match next {
                Attempt::Preparing => "preparing",
                Attempt::Authorized => "authorized",
                Attempt::Started => "started",
                Attempt::Abandoned => "abandoned",
            },
            deadline: if same_attempt {
                deadline.ok_or_else(|| Error::Storage("attempt has no deadline".to_owned()))?
            } else {
                now.saturating_add(30 * 60 * 1000)
            },
            changed: previous != Some(next),
        }))
    }
}
