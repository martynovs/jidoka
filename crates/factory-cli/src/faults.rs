//! The faults the Factory itself notices, and the Failures they open ([events](../../../mdbook/events/failures.md)): an Outpost's report that it
//! could not start the Agent of a Worker, and a Forge that cannot be polled. A Failure of a Worker ends when the Worker says it is working or
//! is replaced or closed; a Failure of a Forge when the Forge answers again.

use jidoka_domain::failure::{Failure, FailureId, Resolution, Subject, Thing};
use jidoka_factory_store::{Error, Failures, Fleet, Message, MessageId, Store, WorkerId};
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
/// The kind of a Failure of an active Course with no live Worker and no valid Wait, or Waiting on a Host while an eligible Host has room.
pub const STRANDED_COURSE: &str = "stranded_course";
/// The kind of a Failure when `wrq` cannot be reached or refuses to answer an Evidence check.
pub const WRQ_UNAVAILABLE: &str = "wrq_unavailable";

const MERGE_RULES: &str = "merge_rules_mismatch";
const FORGE_HOST_KEY: &str = "forge_host_key_mismatch";

/// An Alert outlives individual Workers. Show its current Waits, not the set that
/// happened to be blocked when the Failure opened, and only for this Inbox.
pub(crate) fn show_preparation_waits<S: Store>(
    store: &S,
    rows: &mut [(MessageId, Message)],
) -> Result<(), Error> {
    if !rows.iter().any(|(_, message)| message.failure.is_some()) {
        return Ok(());
    }
    for one in store.current_workers()? {
        let Some(id) = one.preparation.and_then(|wait| wait.failure) else {
            continue;
        };
        for (_, message) in rows.iter_mut() {
            if message.failure == Some(id)
                && message
                    .project
                    .as_deref()
                    .is_none_or(|project| project_of(&one.key.issue) == Some(project))
            {
                let wait = format!("\nWorker {} is waiting for Failure {}.", one.worker.0, id.0);
                message.body.push_str(&wait);
            }
        }
    }
    Ok(())
}

pub(crate) fn forge_host_key<S: Store + Failures>(
    store: &S,
    outpost: &str,
    event: &jidoka_factory_store::Event,
) -> Result<(), Error> {
    let Ok(body) = serde_json::from_str::<Value>(&event.body) else {
        return Ok(());
    };
    let Some(worker) = body
        .get("worker")
        .and_then(Value::as_str)
        .map(|id| WorkerId(id.to_owned()))
    else {
        return Ok(());
    };
    if store.worker_outpost(&worker)?.as_deref() != Some(outpost) {
        return Ok(());
    }
    let Some((key, _)) = store.worker_standing(&worker)? else {
        return Ok(());
    };
    let Some(project) = project_of(&key.issue) else {
        return Ok(());
    };
    let subject = Subject {
        thing: Thing::Forge,
        name: project.to_owned(),
        outpost: Some(outpost.to_owned()),
        seen_by: Some(project.to_owned()),
    };
    if event.kind == FORGE_HOST_KEY {
        let Some(reason) = body.get("reason").and_then(Value::as_str) else {
            return Ok(());
        };
        store.report_failure(
            FORGE_HOST_KEY,
            &subject,
            &[project.to_owned()],
            reason,
            event.at,
        )?;
    } else {
        for (id, failure) in open_of(store, FORGE_HOST_KEY)? {
            if failure.subject == subject {
                store.resolve_failure(id, Resolution::Cleared, event.at)?;
            }
        }
    }
    Ok(())
}

pub(crate) fn forge_rules_mismatch<S: Failures>(
    store: &S,
    forge: &str,
    project: &str,
    why: &str,
    at: i64,
) -> Result<(), Error> {
    let subject = Subject {
        thing: Thing::Forge,
        name: forge.to_owned(),
        outpost: None,
        seen_by: Some(project.to_owned()),
    };
    store.report_failure(MERGE_RULES, &subject, &[project.to_owned()], why, at)?;
    Ok(())
}

pub(crate) fn forge_rules_fit<S: Failures>(
    store: &S,
    forge: &str,
    project: &str,
    at: i64,
) -> Result<(), Error> {
    for (id, failure) in open_of(store, MERGE_RULES)? {
        if failure.subject.name == forge && failure.subject.seen_by.as_deref() == Some(project) {
            store.resolve_failure(id, Resolution::Cleared, at)?;
        }
    }
    Ok(())
}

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
    let thing = if crate::coordinator::project_of_key(&key).is_some() {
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

/// Only structured, bounded identifiers may reach the Event log or an Inbox, never
/// installer output, environment assignments, credentials in URLs or absolute paths.
pub(crate) fn valid_provisioning(event: &jidoka_protocol::types::Provisioned) -> bool {
    let token = |value: &str| {
        value.len() <= 128
            && !value.starts_with('/')
            && !value.contains("://")
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"@:/+._-".contains(&b))
    };
    let project = event.worker.is_some();
    let outcome = match event.outcome.as_str() {
        "installed" | "install_failed" | "withdrawn" => event.flag.is_none(),
        "cli_failed" => !project,
        _ => false,
    };
    outcome
        && event.duration_ms >= 0
        && !event.host.is_empty()
        && !event.tool.is_empty()
        && jidoka_factory_store::Provisioned::valid_source(
            event.worker.as_deref(),
            event.attempt.as_deref(),
            event.worktree.as_deref(),
            &event.agent,
            event.file.as_deref(),
        )
        && [&event.tool, &event.version, &event.agent]
            .into_iter()
            .all(|s| token(s))
        && event.flag.as_deref().is_none_or(token)
}

/// The kind of a Failure of a Host that an Outpost says has a fault.
pub const HOST_FAULT: &str = "host_fault";

/// The Host an Event of a Host's fault is of, and the reason it gives, if it says one.
fn host_of(body: &str) -> Option<(String, Option<String>)> {
    let Ok(Value::Object(said)) = serde_json::from_str::<Value>(body) else {
        return None;
    };
    let host = said.get("host").and_then(Value::as_str)?;
    let reason = said.get("reason").and_then(Value::as_str);
    Some((host.to_owned(), reason.map(str::to_owned)))
}

fn host_subject(outpost: &str, host: &str) -> Subject {
    Subject {
        thing: Thing::Host,
        name: host.to_owned(),
        outpost: Some(outpost.to_owned()),
        seen_by: None,
    }
}

/// An Outpost said one of its Hosts has a fault, as of `at`: the Host keeps the time of its first fault, and the fault is one Failure of that
/// Host, told to the Outpost's Inbox.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn host_faulted<S: Failures + Fleet>(
    store: &S,
    outpost: &str,
    body: &str,
    at: i64,
) -> Result<(), Error> {
    let Some((host, reason)) = host_of(body) else {
        return Ok(());
    };
    store.set_fault(outpost, &host, Some(at))?;
    let why = reason.map_or_else(String::new, |reason| format!(": {reason}"));
    store.report_failure(
        HOST_FAULT,
        &host_subject(outpost, &host),
        &[],
        &format!("the Host {host} of {outpost} has a fault{why}"),
        at,
    )?;
    Ok(())
}

/// An Outpost said one of its Hosts has no fault now: the Host is open to work again and its Failure is over.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn host_cleared<S: Failures + Fleet>(
    store: &S,
    outpost: &str,
    body: &str,
    at: i64,
) -> Result<(), Error> {
    let Some((host, _)) = host_of(body) else {
        return Ok(());
    };
    store.set_fault(outpost, &host, None)?;
    let subject = host_subject(outpost, &host);
    for (id, failure) in open_of(store, HOST_FAULT)? {
        if failure.subject == subject {
            store.resolve_failure(id, Resolution::Cleared, at)?;
        }
    }
    Ok(())
}

/// `wrq` could not be reached or answered with an error while verifying Evidence: open a `Thing::Wrq`
/// Failure (`wrq_unavailable`) alerting the affected Project's human Inbox.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn wrq_down<S: Failures>(
    store: &S,
    wrq_name: &str,
    project: &str,
    why: &str,
    at: i64,
) -> Result<(), Error> {
    let subject = Subject {
        thing: Thing::Wrq,
        name: wrq_name.to_owned(),
        outpost: None,
        seen_by: None,
    };
    store.report_failure(
        WRQ_UNAVAILABLE,
        &subject,
        &[project.to_owned()],
        &format!("wrq ({wrq_name}) could not verify Evidence: {why}"),
        at,
    )?;
    Ok(())
}

/// `wrq` answered again: clear any open `wrq_unavailable` Failure for `wrq_name`.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn wrq_cleared<S: Failures>(store: &S, wrq_name: &str, at: i64) -> Result<(), Error> {
    for (id, failure) in open_of(store, WRQ_UNAVAILABLE)? {
        if failure.subject.name == wrq_name {
            store.resolve_failure(id, Resolution::Cleared, at)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use jidoka_factory_store::{Event, Fleet as _, Key, Store as _, WorkerId};
    use jidoka_factory_store_sqlite::Sqlite;

    use super::{
        FORGE_HOST_KEY, MERGE_RULES, forge_host_key, forge_rules_fit, forge_rules_mismatch, open_of,
    };

    #[test]
    fn fitting_merge_rules_clear_only_the_matching_project_on_that_forge() {
        let store = Sqlite::memory().unwrap();
        for (forge, project) in [
            ("east", "widgets"),
            ("west", "widgets"),
            ("east", "gadgets"),
        ] {
            forge_rules_mismatch(&store, forge, project, "direct pushes allowed", 1).unwrap();
        }
        forge_rules_fit(&store, "east", "widgets", 2).unwrap();
        let remaining = open_of(&store, MERGE_RULES).unwrap();
        let subjects: Vec<_> = remaining
            .iter()
            .map(|(_, failure)| {
                (
                    failure.subject.name.as_str(),
                    failure.subject.seen_by.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            subjects,
            [("west", Some("widgets")), ("east", Some("gadgets"))]
        );
    }

    #[test]
    fn incomplete_host_key_reports_do_not_raise_forge_failures() {
        let store = Sqlite::memory().unwrap();
        store.set_hosts("o1", &[("host".to_owned(), 2)]).unwrap();
        for (worker, issue) in [("developer", "widgets#1"), ("unscoped", "issue")] {
            let key = Key {
                issue: issue.to_owned(),
                role: "developer".to_owned(),
            };
            let worker = WorkerId(worker.to_owned());
            store.place(&key, worker.clone(), 1).unwrap();
            store.bind(&worker, "o1", "host").unwrap();
            assert_eq!(
                store.worker_outpost(&worker).unwrap().as_deref(),
                Some("o1")
            );
        }
        for body in [
            "{",
            r#"{"reason":"unexpected key"}"#,
            r#"{"worker":"developer"}"#,
            r#"{"worker":"unscoped","reason":"unexpected key"}"#,
        ] {
            let event = Event {
                seq: 1,
                at: 3,
                kind: FORGE_HOST_KEY.to_owned(),
                body: body.to_owned(),
            };
            forge_host_key(&store, "o1", &event).unwrap();
        }
        assert_eq!(open_of(&store, FORGE_HOST_KEY).unwrap(), Vec::new());
    }
}
