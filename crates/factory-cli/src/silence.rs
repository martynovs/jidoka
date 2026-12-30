//! A Worker that no Event shows working ([events](../../../mdbook/events/recovery.md#an-agent-that-stops-working)): what an Event says of a Worker is
//! noted as it is looked at, and each pass of the Driver looks at every current Worker with the rules of `jidoka_domain::silence`, opening a
//! Failure of silence for those that are silent and ending it for those that are not. Past the grace window, [`respond_to_silent`] supersedes
//! silent Workers up to the restart cap so work resumes automatically.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::failure::{Resolution, Subject, Thing};
use jidoka_domain::pipeline::State;
use jidoka_domain::silence::{Watch, Watched};
use jidoka_factory_store::{
    Bound, Current, Error, Failures, Fleet, Key, Messages, Registry, Store, WorkerId,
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

/// How long a Worker whose done was accepted waits: forever.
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
}

/// What an Event of this kind says of the Worker it names, if it says that it is working.
#[must_use]
pub fn said_by(kind: &str) -> Option<Said> {
    match kind {
        "worker_started" | "worker_status" | "wrq_started" | "wrq_finished" | "agent_done" => {
            Some(Said::Working)
        }
        "agent_asked" => Some(Said::Asked),
        _ => None,
    }
}

/// An Event named a Worker as working: it is heard now, and a Decision request makes it wait as long as its Role says for the answer.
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
    };
    store.hear(&worker, now, waiting_until)
}

/// How the link to each Outpost stands: which have been quiet (one that has never called is, and so is one that has not for `LINK`, and
/// with no Outpost there is no link), and when each run of calls began, before which no Worker of that Outpost can be said to have been quiet.
struct Links {
    quiet: BTreeSet<String>,
    any_quiet: bool,
    since: BTreeMap<String, i64>,
    latest: i64,
}

impl Links {
    fn of(store: &impl Store, outposts: &[String], now: i64) -> Result<Self, Error> {
        let mut links = Self {
            quiet: BTreeSet::new(),
            any_quiet: outposts.is_empty(),
            since: BTreeMap::new(),
            latest: i64::MIN,
        };
        for outpost in outposts {
            match store.outpost_contact(outpost)? {
                Some(contact) if now - contact.at <= LINK => {
                    links.since.insert(outpost.clone(), contact.since);
                    links.latest = links.latest.max(contact.since);
                }
                _ => {
                    links.quiet.insert(outpost.clone());
                    links.any_quiet = true;
                }
            }
        }
        Ok(links)
    }

    /// Whether the link of a Worker is quiet: that of the Outpost it is bound to, which is quiet when it is not one that is registered, and
    /// for a Worker bound to none, that of any Outpost.
    fn quiet_for(&self, outpost: Option<&str>) -> bool {
        outpost.map_or(self.any_quiet, |outpost| {
            self.quiet.contains(outpost) || !self.since.contains_key(outpost)
        })
    }

    /// When the latest run of calls of the Outpost of a Worker began, or of any Outpost for a Worker bound to none.
    fn since_for(&self, outpost: Option<&str>) -> i64 {
        outpost
            .and_then(|outpost| self.since.get(outpost).copied())
            .unwrap_or(self.latest)
    }
}

/// The Failures of Outposts whose link is quiet ([events](../../../mdbook/events/recovery.md#a-host-or-an-outpost-that-fails)): one that has not called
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
    Ok(!coordinator::has_open_requests(store, project)?)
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
    up_since: &dyn Fn(&Current) -> i64,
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
                heard: heard.max(up_since(one)),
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
        .filter_map(|bound| {
            let host = bound.host?;
            faulty
                .contains(&(bound.outpost, host))
                .then_some(bound.worker.0)
        })
        .collect())
}

/// Look at every current Worker at `now`.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn sweep<S: Store + Failures + Messages + Fleet + Registry>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    now: i64,
) -> Result<(), Error> {
    sweep_with_wrq_busy(store, files, outposts, &BTreeSet::new(), now)
}

/// Look at every current Worker at `now`, exempting Workers in `wrq_busy` from silence while
/// they wait on an active `wrq` job.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn sweep_with_wrq_busy<S: Store + Failures + Messages + Fleet + Registry>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    wrq_busy: &BTreeSet<String>,
    now: i64,
) -> Result<(), Error> {
    let mut current = store.current_workers()?;
    self::outposts(store, outposts, &current, now)?;
    if current.iter().any(|one| {
        one.preparation.is_some_and(|wait| {
            !wait.timed_out && wait.deadline.is_some_and(|deadline| now >= deadline)
        })
    }) {
        store.expire_preparations(now)?;
    }
    current.retain(|one| one.preparation.is_none());
    let bindings = store.bound()?;
    omit_host_waits(store, &mut current, &bindings, now)?;
    let links = Links::of(store, outposts, now)?;
    let routes: BTreeMap<String, String> = bindings
        .into_iter()
        .map(|bound| (bound.worker.0, bound.outpost))
        .collect();
    let outpost_of = |one: &Current| routes.get(&one.worker.0).map(String::as_str);
    let names = |kind: &str| -> Result<BTreeSet<String>, Error> {
        Ok(faults::open_of(store, kind)?
            .into_iter()
            .map(|(_, failure)| failure.subject.name)
            .collect())
    };
    // What has a Failure of its own, is on a Host that has one, or has a link that is quiet is not silent for that: its Failure is its start's,
    // the Host's or the Outpost's.
    let mut faulty = names(START_FAILED)?;
    faulty.extend(on_faulty_hosts(store)?);
    faulty.extend(
        current
            .iter()
            .filter(|one| links.quiet_for(outpost_of(one)))
            .map(|one| one.worker.0.clone()),
    );
    let since = |one: &Current| links.since_for(outpost_of(one));
    let Looked { workers, limits } = watched(store, files, &current, &faulty, &since, now)?;
    let swept = Watch::restore(workers, names(SILENT)?, false)
        .with_wrq_busy(wrq_busy.clone())
        .sweep(now);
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

fn omit_host_waits<S: Store + Fleet + Registry>(
    store: &S,
    current: &mut Vec<Current>,
    bindings: &[Bound],
    now: i64,
) -> Result<(), Error> {
    let hosts = store.hosts()?;
    let present: BTreeSet<_> = hosts
        .iter()
        .map(|host| (host.outpost.as_str(), host.name.as_str()))
        .collect();
    let mut waiting: BTreeSet<_> = store
        .pending_project_commands(None, 0, u64::MAX, u32::MAX)?
        .into_iter()
        .map(|offer| offer.worker)
        .collect();
    waiting.extend(
        bindings
            .iter()
            .filter(|binding| {
                binding
                    .host
                    .as_deref()
                    .is_some_and(|host| !present.contains(&(binding.outpost.as_str(), host)))
            })
            .map(|binding| binding.worker.clone()),
    );
    let mut mirrored = BTreeMap::new();
    for one in current.iter() {
        if !waiting.contains(&one.worker) {
            continue;
        }
        let needed = if let Some(project) = project_of(&one.key.issue)
            && coordinator::project_of_key(&one.key).is_none()
        {
            match mirrored.entry(project) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    *entry.insert(store.project_ssh(project)?.is_some())
                }
            }
        } else {
            false
        };
        if !needed {
            waiting.remove(&one.worker);
        } else if one.heard.is_some_and(|heard| heard < now) && one.waiting_until != Some(FOREVER) {
            // Time spent without a Host must not count against the Worker when its Host returns.
            store.hear(&one.worker, now, None)?;
        }
    }
    current.retain(|one| !waiting.contains(&one.worker));
    Ok(())
}

/// Default number of automatic silence restarts per Role on an issue before leaving the Failure open.
pub const DEFAULT_SILENCE_RESTARTS: u32 = 2;

/// Default grace period (5 minutes) after a `SILENT` Failure opens before automatically superseding
/// the Worker, giving the Worker or Coordinator a window to report back first.
pub const DEFAULT_SILENCE_GRACE_MS: i64 = 5 * 60 * 1_000;

/// Respond to Workers that remain silent past `grace_ms` by superseding them up to
/// `max_restarts` times per `(issue, role)`, resolving their `SILENT` Failure as `Replaced`.
///
/// `seen` tracks when each currently-open `SILENT` Worker was first observed silent so a
/// newly opened `SILENT` Failure gets a full `grace_ms` window before automatic restart.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn respond_to_silent<S: Store + Failures>(
    store: &S,
    seen: &mut BTreeMap<WorkerId, i64>,
    max_restarts: u32,
    grace_ms: i64,
    now: i64,
) -> Result<usize, Error> {
    respond_to_silent_except(store, seen, &BTreeSet::new(), max_restarts, grace_ms, now)
}

pub(crate) fn respond_to_silent_except<S: Store + Failures>(
    store: &S,
    seen: &mut BTreeMap<WorkerId, i64>,
    pending: &BTreeSet<String>,
    max_restarts: u32,
    grace_ms: i64,
    now: i64,
) -> Result<usize, Error> {
    let current = store.current_workers()?;
    let open = faults::open_of(store, SILENT)?;
    let open_names: BTreeSet<&str> = open.iter().map(|(_, f)| f.subject.name.as_str()).collect();
    seen.retain(|worker, _| open_names.contains(worker.0.as_str()));
    let mut restarted = 0;
    for (failure_id, fault) in &open {
        let Some(one) = current.iter().find(|w| w.worker.0 == fault.subject.name) else {
            continue;
        };
        let first_seen = *seen.entry(one.worker.clone()).or_insert(now);
        if pending.contains(&one.worker.0)
            || one.preparation.is_some()
            || one.waiting_until == Some(FOREVER)
            || now.saturating_sub(first_seen) < grace_ms
        {
            continue;
        }
        let (base, prior_restarts) = coordinator::split_restart_suffix(&one.worker.0);
        if prior_restarts >= max_restarts {
            continue;
        }
        let replacement = WorkerId(format!("{base}-r{}", prior_restarts + 1));
        match store.supersede(&one.key, replacement, now) {
            Ok(_) => {
                store.resolve_failure(*failure_id, Resolution::Replaced, now)?;
                seen.remove(&one.worker);
                restarted += 1;
            }
            Err(Error::Refused(_)) => {}
            Err(other) => return Err(other),
        }
    }
    Ok(restarted)
}

/// Restart a non-Coordinator Step Worker when its Agent exits unexpectedly before reporting
/// `done`, up to `max_restarts` times per `(issue, role)`, resolving any open `SILENT` Failure
/// as `Replaced`.
///
/// Workers whose `done` was accepted (`waiting_until == Some(FOREVER)`), belong to a Course
/// whose active Step has moved on (or is `Deciding` / `Completed`), are already superseded, or
/// are Coordinators (handled by [`coordinator::restart_on_exit`]) return `Ok(false)`.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn restart_on_exit<S: Store + Failures>(
    store: &S,
    worker: &WorkerId,
    max_restarts: u32,
    at: i64,
) -> Result<bool, Error> {
    let Some(one) = store
        .current_workers()?
        .into_iter()
        .find(|cur| cur.worker == *worker)
    else {
        return Ok(false);
    };
    if coordinator::project_of_key(&one.key).is_some() {
        return Ok(false);
    }
    if one.preparation.is_some() || one.waiting_until == Some(FOREVER) {
        return Ok(false);
    }
    if let Some(course) = store.course(&one.key.issue)? {
        let active_role = match &course.state {
            State::At(step) => course.definition.worker_role_of(step),
            State::Deciding(_) | State::Completed => None,
        };
        if active_role != Some(one.key.role.as_str()) {
            return Ok(false);
        }
    }
    let (base, prior_restarts) = coordinator::split_restart_suffix(&one.worker.0);
    if prior_restarts >= max_restarts {
        return Ok(false);
    }
    let replacement = WorkerId(format!("{base}-r{}", prior_restarts + 1));
    match store.supersede(&one.key, replacement, at) {
        Ok(_) => {
            for (failure_id, fault) in faults::open_of(store, SILENT)? {
                if fault.subject.name == one.worker.0 {
                    store.resolve_failure(failure_id, Resolution::Replaced, at)?;
                }
            }
            Ok(true)
        }
        Err(Error::Refused(_)) => Ok(false),
        Err(other) => Err(other),
    }
}
