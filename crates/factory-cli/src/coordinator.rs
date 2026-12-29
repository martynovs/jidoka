//! A Project's Coordinator ([events](../../../docs/events.md#who-handles)): an Agent like any other, one for each Project, that answers the
//! Decision requests of its Agents or passes them to the people. Its Worker is current for the Role `coordinator` on the Project's reserved
//! issue `<project>#0`, is placed when a Decision request is sent and none is current, and has the tools to read the requests, answer them,
//! escalate them and send a notice, which every other Role has not.

use jidoka_domain::message::{Inbox, Kind, State};
use jidoka_factory_store::{Error, Key, MessageId, Messages, Replied, Replier, Store, WorkerId};

pub use jidoka_domain::agent::COORDINATOR as ROLE;

/// The MCP tools the Agent of a Worker is granted: the Coordinator's are its own, and every other Worker's are the common ones. A Step of
/// a Pipeline whose Role is named `coordinator` is no Coordinator: only the one on the Project's reserved issue is.
#[must_use]
pub fn tools_of(key: &Key) -> Vec<String> {
    jidoka_domain::agent::tools_of(project_of_key(key).is_some())
        .iter()
        .map(|tool| (*tool).to_owned())
        .collect()
}

/// The issue and Role of a Project's Coordinator.
#[must_use]
pub fn key_of(project: &str) -> Key {
    Key {
        issue: format!("{project}#0"),
        role: ROLE.to_owned(),
    }
}

/// A Decision request is waiting for the Project's Coordinator: it has a Worker, placed now if none is current. Whether one was placed.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn ensure<S: Store>(store: &S, project: &str, at: i64) -> Result<bool, Error> {
    let key = key_of(project);
    let worker = WorkerId(format!("{ROLE}-{project}-{at}"));
    match store.place(&key, worker, at) {
        Ok(_) => Ok(true),
        // One is current already: the Coordinator is there.
        Err(Error::Refused(jidoka_factory_store::Refusal::HasCurrent)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Every Project that has a Worker and a Decision request waiting for its Coordinator has one: a request that was sent when the Coordinator
/// could not be placed, or by a Course that reached an optional Step, is not left for ever. How many were placed.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn ensure_where_waiting<S: Store + Messages>(store: &S, at: i64) -> Result<usize, Error> {
    let current = store.current_workers()?;
    let mut projects: Vec<&str> = current
        .iter()
        .filter_map(|one| crate::layers::project_of(&one.key.issue))
        .collect();
    projects.sort_unstable();
    projects.dedup();
    let mut placed = 0;
    for project in projects {
        let key = key_of(project);
        if current.iter().any(|one| one.key == key) {
            continue;
        }
        if has_open_requests(store, project)? && ensure(store, project, at)? {
            placed += 1;
        }
    }
    Ok(placed)
}

/// A request arrives for a Coordinator that has been idle: it is heard now, so that it is silent only when it has not answered for a limit
/// from the request, and not for the limit since it last had something to do.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn wake<S: Store>(store: &S, project: &str, at: i64) -> Result<(), Error> {
    let key = key_of(project);
    for one in store.current_workers()? {
        if one.key == key {
            store.hear(&one.worker, at, None)?;
        }
    }
    Ok(())
}

/// The Project of the Coordinator that `worker` is: it is the Worker now current for the Role on its Project's reserved issue.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn project_of_coordinator<S: Store>(
    store: &S,
    worker: &WorkerId,
) -> Result<Option<String>, Error> {
    let Some((key, true)) = store.worker_standing(worker)? else {
        return Ok(None);
    };
    Ok(project_of_key(&key).map(str::to_owned))
}

/// The Project whose Coordinator a Role on an issue is, when it is the Coordinator's.
#[must_use]
pub fn project_of_key(key: &Key) -> Option<&str> {
    key.issue.strip_suffix("#0").filter(|_| key.role == ROLE)
}

/// Maximum automatic Coordinator restarts on Agent exit before leaving it stopped for human action.
pub const MAX_COORDINATOR_RESTARTS: u32 = 3;

/// Split a trailing `-r<N>` restart counter only when `<N>` parses as `u32`.
pub(crate) fn split_restart_suffix(name: &str) -> (&str, u32) {
    name.rsplit_once("-r")
        .and_then(|(base, n)| n.parse::<u32>().ok().map(|count| (base, count)))
        .unwrap_or((name, 0))
}

/// Restart a Project's Coordinator when its current Agent exits, up to [`MAX_COORDINATOR_RESTARTS`].
///
/// Refusals (e.g. already superseded) return `Ok(false)` so `Driver::drive` never stalls on a
/// duplicate or stale `worker_exited` Event.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn restart_on_exit<S: Store>(store: &S, worker: &WorkerId, at: i64) -> Result<bool, Error> {
    let Some(one) = store
        .current_workers()?
        .into_iter()
        .find(|one| &one.worker == worker)
    else {
        return Ok(false);
    };
    let key = one.key;
    if one.preparation.is_some() || project_of_key(&key).is_none() {
        return Ok(false);
    }
    let (base, prior) = split_restart_suffix(&worker.0);
    if prior >= MAX_COORDINATOR_RESTARTS {
        return Ok(false);
    }
    let replacement = WorkerId(format!("{base}-r{}", prior + 1));
    match store.supersede(&key, replacement, at) {
        Ok(_) => Ok(true),
        Err(Error::Refused(_)) => Ok(false),
        Err(other) => Err(other),
    }
}

/// Whether the Coordinator of `project` has an open Decision request it can answer.
///
/// Alerts and Inputs are surfaced in [`requests`] for visibility, but do not require a Coordinator decision.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn has_open_requests<S: Messages>(store: &S, project: &str) -> Result<bool, Error> {
    Ok(!requests_filtered(store, project, MessageId(0), 1, false)?.is_empty())
}

/// The Decision requests, open Inputs and unhidden Failure Alerts in the Coordinator's Inbox after `after`.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn requests<S: Messages>(
    store: &S,
    project: &str,
    after: MessageId,
    limit: u32,
) -> Result<Vec<(MessageId, jidoka_factory_store::Message)>, Error> {
    requests_filtered(store, project, after, limit, true)
}

fn requests_filtered<S: Messages>(
    store: &S,
    project: &str,
    after: MessageId,
    limit: u32,
    include_information: bool,
) -> Result<Vec<(MessageId, jidoka_factory_store::Message)>, Error> {
    let mut escalated: Option<std::collections::BTreeSet<MessageId>> = None;
    let mut found = Vec::new();
    let mut cursor = after;
    while found.len() < limit as usize {
        let page = store.inbox(
            Some(project),
            &Inbox::Coordinator,
            !include_information,
            cursor,
            100,
        )?;
        let Some((last, _)) = page.last() else {
            break;
        };
        cursor = *last;
        for (id, message) in page {
            if include_information
                && ((message.kind == Kind::Alert && !message.hidden)
                    || (message.kind == Kind::Input && message.state == State::Open))
            {
                found.push((id, message));
                if found.len() >= limit as usize {
                    break;
                }
                continue;
            }
            if message.kind != Kind::DecisionRequest || message.state != State::Open {
                continue;
            }
            // The people are asked about what was passed to them only when there is something that may have been.
            if escalated.is_none() {
                escalated = Some(escalations(store, project)?);
            }
            if !escalated.as_ref().is_some_and(|set| set.contains(&id)) {
                found.push((id, message));
            }
        }
    }
    found.truncate(limit as usize);
    Ok(found)
}

/// The requests that were passed to the people and have not been answered.
fn escalations<S: Messages>(
    store: &S,
    project: &str,
) -> Result<std::collections::BTreeSet<MessageId>, Error> {
    let mut escalated = std::collections::BTreeSet::new();
    let mut cursor = MessageId(0);
    loop {
        let page = store.inbox(Some(project), &Inbox::Human, true, cursor, 100)?;
        let Some((last, _)) = page.last() else {
            return Ok(escalated);
        };
        cursor = *last;
        escalated.extend(
            page.iter()
                .filter(|(_, message)| message.kind == Kind::Escalation)
                .filter_map(|(_, message)| message.refers),
        );
    }
}

/// The Coordinator answers a request of its own Project's Inbox.
///
/// # Errors
/// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
pub fn answer<S: Messages>(
    store: &S,
    project: &str,
    id: MessageId,
    body: &str,
    at: i64,
) -> Result<Replied, Error> {
    own(store, project, id)?;
    // What a Step request asks is decided, not answered with text.
    if crate::decisions::is_about_a_step(store, id)? {
        return Err(Error::Message(jidoka_domain::message::Refusal::NotARequest));
    }
    store.reply(id, Replier::Coordinator, None, body, at)
}

/// The Coordinator decides whether the optional Step that a request of its own Project's Inbox is about runs.
///
/// # Errors
/// As [`crate::decisions::decide`], and [`Error::Message`] when the request is not in the Project's Coordinator Inbox.
pub fn decide<S: Store + Messages>(
    store: &S,
    project: &str,
    id: MessageId,
    run: bool,
    at: i64,
) -> Result<Replied, Error> {
    own(store, project, id)?;
    crate::decisions::decide(store, id, run, Replier::Coordinator, None, at)
}

/// The Coordinator passes a request of its own Project's Inbox to the people.
///
/// # Errors
/// [`Error::Message`] when the rules refuse, [`Error::Storage`] when the database fails.
pub fn escalate<S: Messages>(
    store: &S,
    project: &str,
    id: MessageId,
    body: &str,
    at: i64,
) -> Result<MessageId, Error> {
    own(store, project, id)?;
    store.escalate(id, body, at)
}

/// The request is in the Coordinator's Inbox of this Project: the Coordinator of one Project does not answer another's.
fn own<S: Messages>(store: &S, project: &str, id: MessageId) -> Result<(), Error> {
    match store.message(id)? {
        Some(message)
            if message.project.as_deref() == Some(project)
                && message.inbox == Inbox::Coordinator =>
        {
            Ok(())
        }
        _ => Err(Error::Message(
            jidoka_domain::message::Refusal::NoSuchMessage,
        )),
    }
}
