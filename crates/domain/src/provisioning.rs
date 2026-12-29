//! Agent pin admission, terminal preparation and Host Failure resolution.

/// The verified Agent kind and the Host's advertisement must both name the Factory's
/// current pin revision. A missing kind supplies no revision, even on a configured Host.
#[must_use]
pub fn admits_pin(
    current_revision: i64,
    verified_revision: Option<i64>,
    advertised_revision: Option<i64>,
) -> bool {
    verified_revision == Some(current_revision) && advertised_revision == Some(current_revision)
}

/// What the Factory has recorded for one terminal preparation attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// A bounded Wait, not a running Agent.
    Preparing,
    /// The helper may have launched the Agent; a lost reply is not proof of failure.
    Authorized,
    /// The Outpost confirmed the Run.
    Started,
    /// No helper or Run remains. This attempt cannot be reused.
    Abandoned,
}

/// A request made by the Outpost for a claimed Command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Register the attempt before opening its terminal.
    Begin,
    /// Request launch after successful Worktree preparation and binary verification.
    Authorize,
    /// Report a confirmed launch, including one rediscovered after restart.
    Started,
    /// Fence a failed attempt after establishing that its terminal is gone.
    Abandon,
}

/// Return the state to persist, or `None` to refuse without changing the existing Wait.
/// The caller checks the current Worker and bound claim for **every** action, including
/// reconciliation. `eligible` gates only Begin and Authorize, not reports about an earlier
/// grant. `same_attempt` includes the Command, attempt identity and pin revision. The caller
/// excludes reused identities and new Runs over live terminals. A repeated Begin never
/// extends the original deadline.
/// Expiry prevents new authorization, not reconciliation of an effect already authorized.
#[must_use]
pub fn transition(
    previous: Option<Attempt>,
    same_attempt: bool,
    action: Action,
    eligible: bool,
    expired: bool,
) -> Option<Attempt> {
    use Attempt::{Abandoned, Authorized, Preparing, Started};

    if !same_attempt {
        return (action == Action::Begin
            && eligible
            && matches!(previous, None | Some(Abandoned | Started)))
        .then_some(Preparing);
    }
    match (action, previous?) {
        (Action::Begin, Preparing) if eligible && !expired => Some(Preparing),
        (Action::Authorize, Preparing | Authorized) if eligible && !expired => Some(Authorized),
        (Action::Started, Authorized | Started) => Some(Started),
        (Action::Abandon, Preparing | Authorized | Abandoned) => Some(Abandoned),
        _ => None,
    }
}

/// Only repair or withdrawal of the last affected source resolves a Host's Failure
/// for this Cause. Neither a health check nor another Project's success is a repair.
#[must_use]
pub fn clears_failure(repaired_source: bool, other_faults: bool) -> bool {
    repaired_source && !other_faults
}
