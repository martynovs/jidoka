//! What an Agent asks ([events](../../../docs/events.md#who-handles)): an Outpost reports that the Agent of a Worker asked for a decision or
//! for data it cannot go on without, and the Factory sends the Project's Coordinator a Decision request in the Worker's name. The reply comes
//! back to the Inbox of the Agent that asked.

use jidoka_domain::message::{Inbox, Sender};
use jidoka_factory_store::{Error, MessageId, Messages, Store, WorkerId};
use serde_json::Value;

use crate::clock;
use crate::coordinator;
use crate::layers::project_of;

/// Messages are read this many at a time.
const PAGE: u32 = 100;

/// Whether the Coordinator's Inbox already holds an open Decision request of this sender with this body.
fn waiting<S: Messages>(
    store: &S,
    project: &str,
    from: &Sender,
    body: &str,
) -> Result<bool, Error> {
    let mut after = MessageId(0);
    loop {
        let page = store.inbox(Some(project), &Inbox::Coordinator, true, after, PAGE)?;
        let Some((last, _)) = page.last() else {
            return Ok(false);
        };
        after = *last;
        if page
            .iter()
            .any(|(_, message)| message.from.as_ref() == Some(from) && message.body == body)
        {
            return Ok(true);
        }
    }
}

/// An Outpost said the Agent of a Worker asked: a Decision request to its Project's Coordinator. An Event is looked at more than once when
/// the pass that read it stopped before it was past, and a question that is still waiting for its answer is not asked again. What does not
/// name the current Worker of a Role is no one's question.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn asked<S: Store + Messages>(store: &S, body: &str) -> Result<Option<MessageId>, Error> {
    let Ok(Value::Object(said)) = serde_json::from_str::<Value>(body) else {
        return Ok(None);
    };
    let (Some(worker), Some(question)) = (
        said.get("worker").and_then(Value::as_str),
        said.get("question").and_then(Value::as_str),
    ) else {
        return Ok(None);
    };
    // A NUL is no text a database holds: a question that has one would jam every Event behind it.
    if question.contains('\0') {
        return Ok(None);
    }
    let Some((key, true)) = store.worker_standing(&WorkerId(worker.to_owned()))? else {
        return Ok(None);
    };
    let Some(project) = project_of(&key.issue) else {
        return Ok(None);
    };
    let from = Sender::Agent {
        issue: key.issue.clone(),
        role: key.role.clone(),
    };
    let now = clock::now_ms();
    let asked = if waiting(store, project, &from, question)? {
        None
    } else {
        Some(store.send_request(project, from, question, now)?)
    };
    // A request waits for the Project's Coordinator, which has a Worker from then on.
    coordinator::ensure(store, project, now)?;
    if asked.is_some() {
        coordinator::wake(store, project, now)?;
    }
    Ok(asked)
}
