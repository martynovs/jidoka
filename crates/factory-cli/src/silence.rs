//! A Worker that no Event shows working ([events](../../../docs/events.md#an-agent-that-stops-working)): what an Event says of a Worker is
//! noted as it is looked at, and each pass of the Driver looks at every current Worker with the rules of `jidoka_domain::silence`, opening a
//! Failure of silence for those that are silent and ending it for those that are not. How many times to ask the Agent for a report, and when
//! to restart it, are not built: the Failure stays open and visible for a person to act on.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::failure::{Resolution, Subject, Thing};
use jidoka_domain::silence::{Watch, Watched};
use jidoka_factory_store::{
    Current, Error, Failures, Fleet, Key, MessageId, Messages, Store, WorkerId,
};
use serde_json::Value;

use crate::coordinator;
use crate::faults::{self, LINK_QUIET, SILENT, START_FAILED};
use crate::layers::{Files, LayerError, NoFiles, Resolved, project_of, resolve};

/// How long a Worker may go unheard before it is silent, in milliseconds, unless a layer of the configuration says another for its Role.
pub const LIMIT: i64 = 30 * 60 * 1000;

/// How long a Worker that asked for a decision is not silent while it waits, in milliseconds, unless a layer says another for its Role.
pub const WAIT: i64 = 60 * 60 * 1000;

/// The limits of a Role on an issue as all the layers say them. The Workers are looked at every second, so `files` is one that remembers
/// what it read. When the repository cannot be read the limits are those of the database's layers and the code's defaults: a Worker's
/// silence is looked at all the same.
pub(crate) fn resolved<S: Store>(
    store: &S,
    files: &dyn Files,
    key: &Key,
) -> Result<Resolved, Error> {
    match resolve(store, files, &key.issue, &key.role) {
        Err(LayerError::Files(_)) => Ok(resolve(store, &NoFiles, &key.issue, &key.role)?),
        other => Ok(other?),
    }
}

/// How long the limits a Project's repository says are remembered, so that the Forge is asked about a Project once in that while and not at
/// every look at its Workers.
const REPO_KEPT: std::time::Duration = std::time::Duration::from_secs(60);

/// The files of the repositories as the silence of Workers reads them: those of `files`, remembered for a while.
#[must_use]
pub fn remembering(files: std::sync::Arc<dyn Files>) -> std::sync::Arc<dyn Files> {
    std::sync::Arc::new(crate::layers::Remembered::new(files, REPO_KEPT))
}

/// What a Worker that is done waits until: for ever.
pub(crate) const FOREVER: i64 = i64::MAX;

/// How long an Outpost may go without calling the Factory before the link is quiet, in milliseconds: a pass is seconds apart.
pub const LINK: i64 = 5 * 60 * 1000;

/// What an Event says of a Worker that makes it heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// It is working.
    Working,
    /// It asked for a decision: it waits for the answer.
    Asked,
    /// It said its Step is done: nothing more is expected of it.
    Done,
}

/// What an Event of this kind says of the Worker it names, if it says that it is working.
#[must_use]
pub fn said_by(kind: &str) -> Option<Said> {
    match kind {
        "worker_started" | "worker_status" => Some(Said::Working),
        "agent_asked" => Some(Said::Asked),
        "agent_done" => Some(Said::Done),
        _ => None,
    }
}

/// An Event named a Worker as working: it is heard now, a Decision request makes it wait as long as its Role says for the answer, and a done makes it wait for
/// ever. What does not name the current Worker of a Role is no one's.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn heard<S: Store>(
    store: &S,
    files: &dyn Files,
    body: &str,
    said: Said,
    now: i64,
) -> Result<(), Error> {
    let Ok(Value::Object(fields)) = serde_json::from_str::<Value>(body) else {
        return Ok(());
    };
    let Some(worker) = fields.get("worker").and_then(Value::as_str) else {
        return Ok(());
    };
    let worker = WorkerId(worker.to_owned());
    let Some((key, true)) = store.worker_standing(&worker)? else {
        return Ok(());
    };
    let waiting_until = match said {
        Said::Working => None,
        Said::Asked => Some(now + resolved(store, files, &key)?.wait),
        Said::Done => Some(FOREVER),
    };
    store.hear(&worker, now, waiting_until)
}

/// How the link to the Outposts stands: whether any has been quiet (one that has never called is, and so is one that has not for `LINK`, and
/// with no Outpost there is no link), and when the latest run of calls of any began, before which no Worker can be said to have been quiet.
fn link<S: Store>(store: &S, outposts: &[String], now: i64) -> Result<(bool, i64), Error> {
    let mut quiet = outposts.is_empty();
    let mut since = i64::MIN;
    for outpost in outposts {
        match store.outpost_contact(outpost)? {
            Some(contact) if now - contact.at <= LINK => since = since.max(contact.since),
            _ => quiet = true,
        }
    }
    Ok((quiet, since))
}

/// The Failures of Outposts whose link is quiet ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)): one that has not called
/// for longer than `LINK` is a Failure of that Outpost, told to its own Inbox and to the Coordinator of each Project with a Worker, and it
/// ends when the Outpost calls again. One that has never called is no Failure until there is a Worker for it to start, since it may not be up
/// yet.
fn outposts<S: Store + Failures>(
    store: &S,
    outposts: &[String],
    current: &[jidoka_factory_store::Current],
    now: i64,
) -> Result<(), Error> {
    let open = faults::open_of(store, LINK_QUIET)?;
    let mut projects: Vec<String> = current
        .iter()
        .filter_map(|one| project_of(&one.key.issue).map(str::to_owned))
        .collect();
    projects.sort();
    projects.dedup();
    for outpost in outposts {
        let quiet = match store.outpost_contact(outpost)? {
            Some(contact) => now - contact.at > LINK,
            None => !current.is_empty(),
        };
        let listed = open
            .iter()
            .find(|(_, failure)| &failure.subject.name == outpost);
        match (quiet, listed) {
            (true, None) => {
                let subject = Subject {
                    thing: Thing::Outpost,
                    name: outpost.clone(),
                    outpost: None,
                    seen_by: None,
                };
                store.report_failure(
                    LINK_QUIET,
                    &subject,
                    &projects,
                    &format!(
                        "the Outpost {outpost} has not called the Factory for {} minutes: its Workers are not looked at until it does",
                        LINK / 60_000
                    ),
                    now,
                )?;
            }
            (false, Some((id, _))) => store.resolve_failure(*id, Resolution::Cleared, now)?,
            _ => {}
        }
    }
    Ok(())
}

/// Whether a Worker is a Coordinator with nothing to answer: it is silent only when requests wait for it, which it does not answer.
fn idle_coordinator<S: Store + Messages>(
    store: &S,
    one: &jidoka_factory_store::Current,
) -> Result<bool, Error> {
    let Some(project) = coordinator::project_of_key(&one.key) else {
        return Ok(false);
    };
    Ok(coordinator::requests(store, project, MessageId(0), 1)?.is_empty())
}

/// What the Factory knows of the current Workers, and how long each may be unheard.
struct Looked {
    workers: BTreeMap<String, Watched>,
    limits: BTreeMap<String, i64>,
}

/// What the Factory knows of each current Worker for the look at `now`, and how long each may be unheard.
fn watched<S: Store + Messages>(
    store: &S,
    files: &dyn Files,
    current: &[Current],
    faulty: &BTreeSet<String>,
    up_since: i64,
    now: i64,
) -> Result<Looked, Error> {
    let mut workers = BTreeMap::new();
    let mut limits = BTreeMap::new();
    for one in current {
        // The Factory has not heard of a Worker yet: its time starts when the Factory first looks.
        let heard = if let Some(heard) = one.heard {
            heard
        } else {
            store.hear(&one.worker, now, None)?;
            now
        };
        let limit = resolved(store, files, &one.key)?.silent_after;
        limits.insert(one.worker.0.clone(), limit);
        workers.insert(
            one.worker.0.clone(),
            Watched {
                limit,
                // After a time out of reach every Worker is timed from when the link came back: what it did meanwhile is on its way.
                heard: heard.max(up_since),
                waiting_until: if idle_coordinator(store, one)? {
                    FOREVER
                } else {
                    one.waiting_until.unwrap_or(0)
                },
                faulty: faulty.contains(&one.worker.0),
            },
        );
    }
    Ok(Looked { workers, limits })
}

/// The Failure of the silence of a Worker, told to its Project's Coordinator and people.
fn silent<S: Failures>(store: &S, one: &Current, limit: i64, now: i64) -> Result<(), Error> {
    let worker = &one.worker.0;
    let subject = Subject {
        thing: if coordinator::project_of_key(&one.key).is_some() {
            Thing::Coordinator
        } else {
            Thing::Worker
        },
        name: worker.clone(),
        outpost: None,
        seen_by: None,
    };
    let projects: Vec<String> = project_of(&one.key.issue)
        .map(str::to_owned)
        .into_iter()
        .collect();
    store.report_failure(
        SILENT,
        &subject,
        &projects,
        &format!(
            "no Event has shown {worker} working for {} minutes",
            limit / 60_000
        ),
        now,
    )?;
    Ok(())
}

/// The Workers that are bound to a Host that has a fault.
fn on_faulty_hosts<S: Fleet>(store: &S) -> Result<BTreeSet<String>, Error> {
    let faulty: BTreeSet<(String, String)> = store
        .hosts()?
        .into_iter()
        .filter(|host| host.faulty_since.is_some())
        .map(|host| (host.outpost, host.name))
        .collect();
    Ok(store
        .bound()?
        .into_iter()
        .filter(|bound| faulty.contains(&(bound.outpost.clone(), bound.host.clone())))
        .map(|bound| bound.worker.0)
        .collect())
}

/// Look at every current Worker at `now`.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn sweep<S: Store + Failures + Messages + Fleet>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    now: i64,
) -> Result<(), Error> {
    let current = store.current_workers()?;
    let (quiet, up_since) = link(store, outposts, now)?;
    self::outposts(store, outposts, &current, now)?;
    let names = |kind: &str| -> Result<BTreeSet<String>, Error> {
        Ok(faults::open_of(store, kind)?
            .into_iter()
            .map(|(_, failure)| failure.subject.name)
            .collect())
    };
    // What has a Failure of its own, or is on a Host that has one, is not silent for that: its Failure is the Host's or its start's.
    let mut faulty = names(START_FAILED)?;
    faulty.extend(on_faulty_hosts(store)?);
    let Looked { workers, limits } = watched(store, files, &current, &faulty, up_since, now)?;
    let swept = Watch::restore(workers, names(SILENT)?, quiet).sweep(now);
    for one in current
        .iter()
        .filter(|one| swept.opened.contains(&one.worker.0))
    {
        let limit = limits.get(&one.worker.0).copied().unwrap_or(LIMIT);
        silent(store, one, limit, now)?;
    }
    for worker in &swept.cleared {
        for (id, failure) in faults::open_of(store, SILENT)? {
            if &failure.subject.name == worker {
                store.resolve_failure(id, Resolution::Cleared, now)?;
            }
        }
    }
    Ok(())
}
