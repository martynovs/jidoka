//! The decision on an optional Step ([work](../../../mdbook/work/pipeline.md#optional-steps-and-completion)): a Course that reaches one makes the Project's Coordinator a Decision
//! request about it, and the answer is not text but the decision to run the Step or not, which the Course follows, in one transaction with
//! the reply that closes the request. The Coordinator decides it with its tool; a person decides it, once it was passed to them, in the UI.

use jidoka_auth::UserId;
use jidoka_domain::message::{Refusal, Sender};
use jidoka_factory_store::{Error, MessageId, Messages, Replied, Replier, Store};

use crate::drive;

/// Whether a Message is a Decision request about a Step, or an Escalation that attaches one: what is answered by deciding, not by text.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn is_about_a_step<S: Messages>(store: &S, id: MessageId) -> Result<bool, Error> {
    let Some(message) = store.message(id)? else {
        return Ok(false);
    };
    let asked = match message.refers {
        Some(request) => store.message(request)?.and_then(|request| request.from),
        None => message.from,
    };
    Ok(matches!(asked, Some(Sender::Step { .. })))
}

/// Decide whether the optional Step that a request is about runs: the request is replied to ("run" or "skip") by `by`, and the Course
/// follows.
///
/// # Errors
/// [`Error::Message`] with [`Refusal::NoSuchMessage`] when there is no such request, [`Refusal::NotARequest`] when it is not about a Step,
/// [`Refusal::NotOpen`] when the Course does not wait for the decision, or what the rules of the Messages refuse (a person before it was
/// passed to them, the Coordinator after); [`Error::Storage`] when the database fails.
pub fn decide<S: Store + Messages>(
    store: &S,
    request: MessageId,
    run: bool,
    by: Replier,
    user: Option<UserId>,
    at: i64,
) -> Result<Replied, Error> {
    let message = store
        .message(request)?
        .ok_or(Error::Message(Refusal::NoSuchMessage))?;
    let Some(Sender::Step { issue, step }) = message.from else {
        return Err(Error::Message(Refusal::NotARequest));
    };
    let row = store
        .course(&issue)?
        .ok_or(Error::Message(Refusal::NotOpen))?;
    let change = match drive::decided(&issue, &row, &step, run) {
        Ok(change) => change,
        Err(why) => {
            tracing::debug!(%issue, %step, %why, "a decision on a Step that the Course does not wait at");
            return Err(Error::Message(Refusal::NotOpen));
        }
    };
    let replied = store.decide(
        request,
        &change,
        by,
        user,
        if run { "run" } else { "skip" },
        at,
    )?;
    // A Course that reached another optional Step has asked again: the Coordinator's time to answer starts now.
    if let Some(decision) = &change.decision {
        crate::coordinator::ensure(store, &decision.project, at)?;
        crate::coordinator::wake(store, &decision.project, at)?;
    }
    Ok(replied)
}
