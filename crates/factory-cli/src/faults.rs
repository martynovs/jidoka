//! The faults the Factory itself notices, and the Failures they open ([events](../../../docs/events.md#failures)): an Outpost's report that it
//! could not start the Agent of a Worker, and a Forge that cannot be polled. A Failure of a Worker ends when the Worker says it is working or
//! is replaced or closed; a Failure of a Forge when the Forge answers again.

use jidoka_domain::failure::{Failure, FailureId, Resolution, Subject, Thing};
use jidoka_factory_store::{Error, Failures, Store, WorkerId};
use serde_json::Value;

use crate::clock;
use crate::layers::project_of;

/// The kind of a Failure of a Worker whose Agent could not be started.
pub const START_FAILED: &str = "start_failed";
/// The kind of a Failure of a Worker that no Event has shown working for longer than its limit.
pub const SILENT: &str = "silent";
/// The kind of a Failure of an Outpost that has not called the Factory for longer than the link may be quiet.
pub const LINK_QUIET: &str = "link_quiet";
/// The kind of a Failure of a Forge that cannot be reached.
pub const UNREACHABLE: &str = "unreachable";
/// The kind of a Failure of a Forge that answered, and refused or said what the Factory cannot read.
pub const REFUSED: &str = "refused";

/// The Role of the Coordinator, whose Worker's Failure only the people are told of.
const COORDINATOR: &str = "coordinator";

/// The open Failures of a kind, with their numbers.
pub(crate) fn open_of<S: Failures>(
    store: &S,
    kind: &str,
) -> Result<Vec<(FailureId, Failure)>, Error> {
    let mut found = Vec::new();
    let mut after = FailureId(0);
    loop {
        let page = store.failures(Some(kind), true, after, 100)?;
        let Some((last, _)) = page.last() else {
            return Ok(found);
        };
        after = *last;
        found.extend(page);
    }
}

/// An Outpost said the Agent of a Worker could not be started: a Failure of that Worker, told to its Project's Coordinator and people.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn start_failed<S: Store + Failures>(store: &S, body: &str) -> Result<(), Error> {
    let Ok(Value::Object(said)) = serde_json::from_str::<Value>(body) else {
        return Ok(());
    };
    let (Some(worker), Some(reason)) = (
        said.get("worker").and_then(Value::as_str),
        said.get("reason").and_then(Value::as_str),
    ) else {
        return Ok(());
    };
    // A Worker the Factory never placed is no Failure of anything it holds.
    let Some((key, _)) = store.worker_standing(&WorkerId(worker.to_owned()))? else {
        return Ok(());
    };
    let thing = if key.role == COORDINATOR {
        Thing::Coordinator
    } else {
        Thing::Worker
    };
    let subject = Subject {
        thing,
        name: worker.to_owned(),
        outpost: None,
        seen_by: None,
    };
    let projects: Vec<String> = project_of(&key.issue)
        .map(str::to_owned)
        .into_iter()
        .collect();
    store.report_failure(
        START_FAILED,
        &subject,
        &projects,
        &format!("the Agent of {worker} could not be started: {reason}"),
        clock::now_ms(),
    )?;
    Ok(())
}

/// A Worker said something, so its Agent runs: the Failure of its start, if open, is over. The Failure of its silence ends with the next look
/// at the Workers, which knows when it was heard.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn working<S: Failures>(store: &S, worker: &str) -> Result<(), Error> {
    for (id, failure) in open_of(store, START_FAILED)? {
        if failure.subject.name == worker {
            store.resolve_failure(id, Resolution::Cleared, clock::now_ms())?;
        }
    }
    Ok(())
}

/// The Failures of a start that are over because the Worker was replaced or closed.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn sweep_replaced<S: Store + Failures>(store: &S) -> Result<(), Error> {
    for kind in [START_FAILED, SILENT] {
        for (id, failure) in open_of(store, kind)? {
            let standing = store.worker_standing(&WorkerId(failure.subject.name.clone()))?;
            if standing.is_some_and(|(_, current)| !current) {
                store.resolve_failure(id, Resolution::Replaced, clock::now_ms())?;
            }
        }
    }
    Ok(())
}

/// A Forge cannot be polled. One that cannot be reached is a Failure of that Forge, told to every Project on it; one that answered with a
/// refusal or what the Factory cannot read is a Failure of that Forge as one Project sees it, told to that Project alone.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn forge_down<S: Failures>(
    store: &S,
    address: &str,
    project: &str,
    on_the_forge: &[String],
    unreachable: bool,
    why: &str,
) -> Result<(), Error> {
    let (kind, seen_by, told, what) = if unreachable {
        (
            UNREACHABLE,
            None,
            on_the_forge.to_vec(),
            "cannot be reached",
        )
    } else {
        (
            REFUSED,
            Some(project.to_owned()),
            vec![project.to_owned()],
            "answered what the Factory cannot use",
        )
    };
    let subject = Subject {
        thing: Thing::Forge,
        name: address.to_owned(),
        outpost: None,
        seen_by,
    };
    store.report_failure(
        kind,
        &subject,
        &told,
        &format!("the Forge {address} {what}: {why}"),
        clock::now_ms(),
    )?;
    Ok(())
}

/// A Forge answered, whatever it said: it can be reached, and the Failure of its reachability is over.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn forge_answered<S: Failures>(store: &S, address: &str) -> Result<(), Error> {
    for (id, failure) in open_of(store, UNREACHABLE)? {
        if failure.subject.name == address {
            store.resolve_failure(id, Resolution::Cleared, clock::now_ms())?;
        }
    }
    Ok(())
}

/// A Project polled its Forge and it was well: what that Forge refused it, or said that it could not read, is over.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn forge_accepted<S: Failures>(store: &S, address: &str, project: &str) -> Result<(), Error> {
    for (id, failure) in open_of(store, REFUSED)? {
        if failure.subject.name == address && failure.subject.seen_by.as_deref() == Some(project) {
            store.resolve_failure(id, Resolution::Cleared, clock::now_ms())?;
        }
    }
    Ok(())
}
