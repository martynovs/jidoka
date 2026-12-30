//! A Host that fails ([events](../../../mdbook/events/recovery.md#a-host-or-an-outpost-that-fails)): what the Factory does about its Workers, by the rules
//! of `jidoka_domain::hosts`. A Role's work is held to two thresholds counted from the fault, each a setting of the Role in the layers.

/// How long after the fault of a Host, in milliseconds, new work of a Role is still placed on it, unless a layer of the configuration says
/// another for the Role.
pub const FAST: i64 = 5 * 60 * 1000;

/// How long after the fault of a Host, in milliseconds, a Worker of a Role stays on it before another takes its place, unless a layer says
/// another for the Role.
pub const SLOW: i64 = 15 * 60 * 1000;

use std::collections::{BTreeMap, BTreeSet};

use jidoka_auth::ProjectId;
use jidoka_domain::agent::AgentKind;
use jidoka_domain::hosts::{Hosts, Placed};
use jidoka_domain::strategy::{PlacementDecision, WaitReason};
use jidoka_factory_store::{
    Directory, Error, FailureId, Failures, Fleet, HostPlacement, Key, OutpostPlacement, People,
    PressureThresholds, Quotas, Store, WorkerId, is_pressured,
};

/// Names of pressured Hosts across `outposts` under default thresholds.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn pressured_names<S: Fleet>(store: &S, outposts: &[String]) -> Result<Vec<String>, Error> {
    let thresholds = PressureThresholds::default();
    let multi = outposts.len() > 1;
    Ok(store
        .hosts()?
        .into_iter()
        .filter(|host| {
            outposts.contains(&host.outpost)
                && host
                    .vitals
                    .as_ref()
                    .is_some_and(|v| is_pressured(v, &thresholds))
        })
        .map(|host| {
            if multi {
                format!("{}/{}", host.outpost, host.name)
            } else {
                host.name
            }
        })
        .collect())
}

use crate::drive::replacement_for;
use crate::layers::{Files, LayerError, Resolved, project_of};
use crate::silence::{FOREVER as DONE, LINK, resolved};

/// The Hosts of an Outpost as the store has them, with its current Workers on them and the thresholds of their Roles; none when the Outpost
/// says no Hosts, which is an Outpost whose Workers the Factory does not place on a Host.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn restore<S: Store + Fleet>(
    store: &S,
    files: &dyn Files,
    outpost: &str,
) -> Result<Option<Hosts>, Error> {
    gather(store, Some(files), &[outpost.to_owned()], own, None, None)
}

/// A Host among those of one Outpost: its own name.
fn own(_outpost: &str, host: &str) -> String {
    host.to_owned()
}

/// A Host among those of several Outposts: its Outpost and its own name, as JSON, since a name may hold any character.
fn across(outpost: &str, host: &str) -> String {
    serde_json::to_string(&(outpost, host)).unwrap_or_default()
}

/// A placement that transfers a slot may count only the outgoing Worker's slot as free.
fn gather<S: Store + Fleet>(
    store: &S,
    files: Option<&dyn Files>,
    outposts: &[String],
    name: fn(&str, &str) -> String,
    pending: Option<&BTreeSet<String>>,
    release: Option<&WorkerId>,
) -> Result<Option<Hosts>, Error> {
    let mine: Vec<_> = store
        .hosts()?
        .into_iter()
        .filter(|host| outposts.contains(&host.outpost))
        .collect();
    if mine.is_empty() {
        return Ok(None);
    }
    let slots = mine
        .iter()
        .map(|host| (name(&host.outpost, &host.name), host.slots as usize))
        .collect();
    let faulty = mine
        .iter()
        .filter_map(|host| {
            host.faulty_since
                .map(|since| (name(&host.outpost, &host.name), since))
        })
        .collect();
    let thresholds = PressureThresholds::default();
    let pressured: BTreeSet<String> = mine
        .iter()
        .filter(|host| {
            host.vitals
                .as_ref()
                .is_some_and(|v| is_pressured(v, &thresholds))
        })
        .map(|host| name(&host.outpost, &host.name))
        .collect();
    // Only accepted done releases a slot. A pending done still holds its slot but is not replaced while the Driver waits.
    let current: BTreeMap<String, _> = store
        .current_workers()?
        .into_iter()
        .filter(|one| one.waiting_until != Some(DONE) && Some(&one.worker) != release)
        .map(|one| (one.worker.0, one.key))
        .collect();
    let mut workers = BTreeMap::new();
    for bound in store
        .bound()?
        .into_iter()
        .filter(|bound| outposts.contains(&bound.outpost))
    {
        let (Some(key), Some(host)) = (current.get(&bound.worker.0), bound.host.as_deref()) else {
            continue;
        };
        // Counting slots needs no reads of the other Workers' Project files.
        let (fast, slow) = if let Some(files) = files {
            let limits = resolved(store, files, key)?;
            (limits.fast_after, limits.slow_after)
        } else {
            (FAST, SLOW)
        };
        let slow = if pending.is_some_and(|pending| pending.contains(&bound.worker.0)) {
            i64::MAX
        } else {
            slow
        };
        workers.insert(
            bound.worker.0,
            Placed {
                host: name(&bound.outpost, host),
                fast,
                slow,
            },
        );
    }
    Ok(Some(
        Hosts::restore(slots, faulty, workers).with_pressured(pressured),
    ))
}

pub(crate) struct Destination {
    pub outpost: String,
    pub host: Option<String>,
    pub kind: AgentKind,
    pub fast_after: i64,
}

impl Destination {
    pub fn placement(&self) -> OutpostPlacement<'_> {
        OutpostPlacement {
            outpost: &self.outpost,
            host: self.host.as_deref(),
            kind: self.kind,
            fast_after: self.fast_after,
        }
    }
}

pub(crate) enum Selection {
    Place(Destination),
    Wait(WaitReason),
}

pub(crate) fn missing<S: Store + Failures>(
    store: &S,
    outposts: &[String],
    role: &Resolved,
) -> Result<Option<(AgentKind, Option<FailureId>)>, Error> {
    let mut failure = None;
    for outpost in outposts {
        let said = store.kinds(outpost)?;
        let kinds = role
            .candidates
            .iter()
            .map(|candidate| candidate.kind)
            .chain(role.candidates.is_empty().then_some(role.kind));
        for kind in kinds {
            if said.iter().any(|name| name == kind.name()) {
                return Ok(None);
            }
            if failure.is_none()
                && let Some(id) = store.provisioning_failure(outpost, kind.name())?
            {
                failure = Some((kind, Some(id)));
            }
        }
    }
    let first = role
        .candidates
        .first()
        .map_or(role.kind, |candidate| candidate.kind);
    Ok(Some(failure.unwrap_or((first, None))))
}

pub(crate) fn quota_wait(role: &str, reset: Option<i64>) -> String {
    match reset {
        Some(at) => {
            format!("no Subscription has quota for the {role} Role; earliest reset at {at}")
        }
        None => format!("no Subscription has quota for the {role} Role"),
    }
}

/// Filter by routing and room before comparing candidates: even the same kind can offer
/// different models and Subscriptions on different Hosts.
pub(crate) fn select<S: Store + Fleet + Quotas>(
    store: &S,
    outposts: &[String],
    key: &Key,
    role: Resolved,
    release: Option<&WorkerId>,
    now: i64,
) -> Result<Selection, Error> {
    let hosts = gather(store, None, outposts, across, None, release)?;
    let fast_after = role.fast_after;
    let takes = |outpost: &str, host: &str| {
        hosts
            .as_ref()
            .is_some_and(|hosts| hosts.takes(&across(outpost, host), fast_after, now))
    };
    if !role.candidates.is_empty() {
        return Ok(
            match crate::brief::candidate(
                store,
                key,
                role,
                |cap| takes(&cap.outpost, &cap.host),
                now,
            )? {
                PlacementDecision::Place(chosen) => Selection::Place(Destination {
                    outpost: chosen.outpost,
                    host: Some(chosen.host),
                    kind: chosen.kind,
                    fast_after,
                }),
                PlacementDecision::Wait(why) => Selection::Wait(why),
            },
        );
    }
    let kind = role.kind;
    for outpost in outposts {
        if !store.kinds(outpost)?.iter().any(|said| said == kind.name()) {
            continue;
        }
        let host = store
            .available_hosts(outpost, kind.name())?
            .into_iter()
            .find(|host| takes(outpost, host));
        if host.is_some() || hosts.is_none() {
            return Ok(Selection::Place(Destination {
                outpost: outpost.clone(),
                host,
                kind,
                fast_after,
            }));
        }
    }
    Ok(Selection::Wait(WaitReason::NoCapability))
}

pub(crate) fn claim_target<S: Store + Fleet + Quotas + People>(
    store: &S,
    files: &dyn Files,
    outpost: &str,
    command: &jidoka_factory_store::Stored,
    now: i64,
) -> Result<(Option<jidoka_factory_store::ClaimTarget>, Option<String>), Error> {
    let worker = &command.worker;
    if !store
        .worker_standing(worker)?
        .is_some_and(|(_, current)| current)
    {
        return Ok((None, None));
    }
    let open = project_of(&command.key.issue).is_some() && store.routed_to(command.id)?.is_none();
    let explicit = store.available_hosts(outpost, "")?;
    if !explicit.is_empty() {
        let host = open
            .then(|| available_slot(store, outpost, worker, explicit, now))
            .transpose()?;
        return Ok((None, host));
    }
    let (target, host) = agent_target(store, files, outpost, command, open, now)?;
    Ok((Some(target), host))
}

/// Retry a claim with the actual selection, not the result of a new quota comparison.
/// The store fences a change of target once preparation has begun.
fn agent_target<S: Store + Fleet + Quotas + People>(
    store: &S,
    files: &dyn Files,
    outpost: &str,
    command: &jidoka_factory_store::Stored,
    open: bool,
    now: i64,
) -> Result<(jidoka_factory_store::ClaimTarget, Option<String>), Error> {
    let worker = &command.worker;
    let bound = store
        .bound()?
        .into_iter()
        .find(|bound| bound.worker == *worker);
    let local = bound
        .as_ref()
        .filter(|b| b.outpost == outpost)
        .and_then(|b| b.host.as_ref());
    if let Some(target) = store.claimed_target(worker)?
        && let Some(host) = local
        && store
            .available_hosts(outpost, target.kind.name())?
            .contains(host)
    {
        return Ok((target, Some(host.clone())));
    }
    let key = &command.key;
    // An unknown Role makes this offer retryable, not the whole Command page unreadable.
    let role = match crate::layers::resolve(store, files, &key.issue, &key.role) {
        Ok(role) => role,
        Err(LayerError::Files(_)) => return Err(Error::NoHost),
        Err(LayerError::Store(error)) => return Err(error),
    };
    if !role.candidates.is_empty() {
        let (target, host) =
            strategy_target(store, outpost, command, role, bound.as_ref(), open, now)?;
        return Ok((target, Some(host)));
    }
    let host = if open && (bound.is_some() || store.agent_pins()?.revision > 0) {
        let available = store.available_hosts(outpost, role.kind.name())?;
        if let Some(host) = local.filter(|host| available.contains(host)) {
            Some(host.clone())
        } else {
            Some(available_slot(store, outpost, worker, available, now)?)
        }
    } else {
        None
    };
    Ok((
        jidoka_factory_store::ClaimTarget {
            kind: role.kind,
            model: role.model,
            effort: role.effort,
            subscription: role.subscription,
        },
        host,
    ))
}

fn strategy_target<S: Store + Fleet + Quotas + People>(
    store: &S,
    outpost: &str,
    command: &jidoka_factory_store::Stored,
    role: Resolved,
    bound: Option<&jidoka_factory_store::Bound>,
    open: bool,
    now: i64,
) -> Result<(jidoka_factory_store::ClaimTarget, String), Error> {
    let key = &command.key;
    let mut outposts = if open {
        let directory = store.directory(&[])?;
        let others = directory
            .outposts()
            .keys()
            .filter(|id| id.as_str() != outpost);
        routed(store, &directory, others, &key.issue, now)?
    } else {
        Vec::new()
    };
    outposts.push(outpost.to_owned());
    let Some(hosts) = gather(store, None, &outposts, across, None, Some(&command.worker))? else {
        return Err(Error::NoHost);
    };
    let fast = role.fast_after;
    let decision = crate::brief::candidate(
        store,
        key,
        role,
        |cap| {
            let grace = if bound
                .is_some_and(|b| b.outpost == cap.outpost && b.host.as_ref() == Some(&cap.host))
            {
                fast
            } else {
                -1
            };
            hosts.takes(&across(&cap.outpost, &cap.host), grace, now)
        },
        now,
    )?;
    let PlacementDecision::Place(mut chosen) = decision else {
        return Err(Error::NoHost);
    };
    if chosen.outpost != outpost {
        return Err(Error::NoHost);
    }
    let host = std::mem::take(&mut chosen.host);
    Ok((crate::brief::chosen_target(chosen), host))
}

fn available_slot<S: Store + Fleet>(
    store: &S,
    outpost: &str,
    worker: &WorkerId,
    available: Vec<String>,
    now: i64,
) -> Result<String, Error> {
    if available.is_empty() {
        return Err(Error::NoHost);
    }
    let hosts = gather(store, None, &[outpost.to_owned()], own, None, Some(worker))?
        .ok_or(Error::NoHost)?;
    available
        .into_iter()
        .find(|host| hosts.takes(host, -1, now))
        .ok_or(Error::NoHost)
}

/// Outposts with a live Link whose owners may take this Project's work.
pub(crate) fn routed<'a, S: Store>(
    store: &S,
    directory: &Directory,
    outposts: impl IntoIterator<Item = &'a String>,
    issue: &str,
    now: i64,
) -> Result<Vec<String>, Error> {
    let mut routed = Vec::new();
    if let Some(project) = project_of(issue) {
        let project = ProjectId(project.to_owned());
        for outpost in outposts {
            if directory.routes(outpost, &project)
                && store
                    .outpost_contact(outpost)?
                    .is_some_and(|contact| now - contact.at <= LINK)
            {
                routed.push(outpost.clone());
            }
        }
    }
    Ok(routed)
}

/// Replace, at `now`, the Workers of each Outpost whose Host has had its fault for longer than their Role's slow threshold and that another
/// Host of the Outpost can take, or else a Host of another Outpost that may take the work: the replacement is bound to that Host and
/// supersedes the Worker. How many were replaced.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn replace<S: Store + Fleet + People + Quotas>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    pending: &BTreeSet<String>,
    now: i64,
) -> Result<usize, Error> {
    let Some(hosts) = gather(store, Some(files), outposts, across, Some(pending), None)? else {
        return Ok(0);
    };
    let overdue = hosts.overdue(now);
    if overdue.is_empty() {
        return Ok(0);
    }
    let directory = store.directory(&[])?;
    let bound = store.bound()?;
    let mut replaced = 0;
    for worker in overdue {
        let current = WorkerId(worker);
        let (Some((key, true)), Some(from)) = (
            store.worker_standing(&current)?,
            bound.iter().find(|bound| bound.worker == current),
        ) else {
            continue;
        };
        let mut to = if directory.outposts().is_empty() {
            vec![from.outpost.clone()]
        } else {
            routed(store, &directory, outposts, &key.issue, now)?
        };
        to.sort_by_key(|id| id != &from.outpost);
        let mut role = resolved(store, files, &key)?;
        role.fast_after = -1;
        let Selection::Place(target) = select(store, &to, &key, role, None, now)? else {
            continue;
        };
        let Some(host) = target.host.as_deref() else {
            continue;
        };
        let worker = replacement_for(&key.issue, &key.role, now);
        let placement = HostPlacement {
            outpost: &target.outpost,
            host,
            kind: target.kind,
            fast_after: -1,
        };
        match store.replace_on_host(&key, &current, &worker, placement, now) {
            Ok(true) => replaced += 1,
            Ok(false) | Err(Error::NoHost) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(replaced)
}
