//! A Host that fails ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)): what the Factory does about its Workers, by the rules
//! of `jidoka_domain::hosts`. A Role's work is held to two thresholds counted from the fault, each a setting of the Role in the layers.

/// How long after the fault of a Host, in milliseconds, new work of a Role is still placed on it, unless a layer of the configuration says
/// another for the Role.
pub const FAST: i64 = 5 * 60 * 1000;

/// How long after the fault of a Host, in milliseconds, a Worker of a Role stays on it before another takes its place, unless a layer says
/// another for the Role.
pub const SLOW: i64 = 15 * 60 * 1000;

use std::collections::{BTreeMap, BTreeSet};

use jidoka_auth::ProjectId;
use jidoka_domain::hosts::{Hosts, Move, Placed};
use jidoka_factory_store::{
    Directory, Error, Fleet, HostPlacement, Key, People, PressureThresholds, Store, WorkerId,
    is_pressured,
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
use crate::layers::{Files, project_of};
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
    Ok(gather(store, files, &[outpost.to_owned()], own, None)?.map(|(hosts, _)| hosts))
}

/// A Host among those of one Outpost: its own name.
fn own(_outpost: &str, host: &str) -> String {
    host.to_owned()
}

/// A Host among those of several Outposts: its Outpost and its own name, as JSON, since a name may hold any character.
fn across(outpost: &str, host: &str) -> String {
    serde_json::to_string(&(outpost, host)).unwrap_or_default()
}

/// For each name a Host is gathered under, its Outpost and its own name.
type Names = BTreeMap<String, (String, String)>;

/// The Hosts of `outposts` as the store has them, each under the name that `name` gives it, with their current Workers on them and the
/// thresholds of their Roles, and what each name stands for. None when none of them says Hosts.
fn gather<S: Store + Fleet>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    name: fn(&str, &str) -> String,
    pending: Option<&BTreeSet<String>>,
) -> Result<Option<(Hosts, Names)>, Error> {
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
    let names = mine
        .into_iter()
        .map(|host| (name(&host.outpost, &host.name), (host.outpost, host.name)))
        .collect();
    // Only accepted done releases a slot. A pending done still holds its slot but is not replaced while the Driver waits.
    let current: BTreeMap<String, _> = store
        .current_workers()?
        .into_iter()
        .filter(|one| one.waiting_until != Some(DONE))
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
        let limits = resolved(store, files, key)?;
        let slow = if pending.is_some_and(|pending| pending.contains(&bound.worker.0)) {
            i64::MAX
        } else {
            limits.slow_after
        };
        workers.insert(
            bound.worker.0,
            Placed {
                host: name(&bound.outpost, host),
                fast: limits.fast_after,
                slow,
            },
        );
    }
    Ok(Some((
        Hosts::restore(slots, faulty, workers).with_pressured(pressured),
        names,
    )))
}

/// Replace, at `now`, the Workers of each Outpost whose Host has had its fault for longer than their Role's slow threshold and that another
/// Host of the Outpost can take, or else a Host of another Outpost that may take the work: the replacement is bound to that Host and
/// supersedes the Worker. How many were replaced.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn replace<S: Store + Fleet + People>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    pending: &BTreeSet<String>,
    now: i64,
) -> Result<usize, Error> {
    let mut replaced = 0;
    for outpost in outposts {
        replaced += replace_among(
            store,
            files,
            std::slice::from_ref(outpost),
            own,
            pending,
            now,
            None,
        )?;
    }
    Ok(replaced + elsewhere(store, files, outposts, pending, now)?)
}

/// Replace, at `now`, each Worker still due on a Host of `outposts`, which had no room on its own Outpost, on a Host of another of them that
/// may take its work. How many were replaced.
fn elsewhere<S: Store + Fleet + People>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    pending: &BTreeSet<String>,
    now: i64,
) -> Result<usize, Error> {
    let Some((hosts, _)) = gather(store, files, outposts, across, Some(pending))? else {
        return Ok(0);
    };
    let overdue = hosts.overdue(now);
    if overdue.is_empty() {
        return Ok(0);
    }
    // Routing needs write Access, which a Factory admin does not have by being one: the Directory is read without naming them.
    let directory = store.directory(&[])?;
    let bound = store.bound()?;
    let mut replaced = 0;
    for worker in overdue {
        let from = bound
            .iter()
            .find(|bound| bound.worker.0 == worker)
            .map(|bound| bound.outpost.clone());
        let (Some((key, true)), Some(from)) =
            (store.worker_standing(&WorkerId(worker.clone()))?, from)
        else {
            continue;
        };
        let mut to = vec![from.clone()];
        for outpost in outposts {
            if *outpost != from && takes(store, files, &directory, outpost, &key, now)? {
                to.push(outpost.clone());
            }
        }
        replaced += replace_among(store, files, &to, across, pending, now, Some(&worker))?;
    }
    Ok(replaced)
}

/// Whether an Outpost may take the work of a Role on an issue at `now`: its link is not quiet, it advertises the kind of Agent of the Role,
/// and its owner is one the Project's work is routed to.
pub(crate) fn takes<S: Store>(
    store: &S,
    files: &dyn Files,
    directory: &Directory,
    outpost: &str,
    key: &Key,
    now: i64,
) -> Result<bool, Error> {
    let heard = store
        .outpost_contact(outpost)?
        .is_some_and(|contact| now - contact.at <= LINK);
    let routed = project_of(&key.issue)
        .is_some_and(|project| directory.routes(outpost, &ProjectId(project.to_owned())));
    if !heard || !routed {
        return Ok(false);
    }
    let kind = resolved(store, files, key)?.kind;
    Ok(store.kinds(outpost)?.iter().any(|said| said == kind.name()))
}

/// Replace, at `now`, each Worker due on a Host of `outposts` with one on another Host of them, named by `name`; only `worker`, when one is
/// named. How many were replaced.
fn replace_among<S: Store + Fleet>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    name: fn(&str, &str) -> String,
    pending: &BTreeSet<String>,
    now: i64,
    worker: Option<&str>,
) -> Result<usize, Error> {
    let Some((hosts, names)) = gather(store, files, outposts, name, Some(pending))? else {
        return Ok(0);
    };
    // A Worker looked at alone takes a slot only for itself: the others that are due keep theirs, and reserve none.
    let moves = match worker {
        Some(worker) => hosts
            .room_for(worker, now)
            .map(|to| Move {
                worker: worker.to_owned(),
                to,
            })
            .into_iter()
            .collect(),
        None => hosts.sweep(now),
    };
    let mut replaced = 0;
    for step in moves {
        let current = WorkerId(step.worker);
        let (Some((key, true)), Some((outpost, host))) =
            (store.worker_standing(&current)?, names.get(&step.to))
        else {
            continue;
        };
        let worker = replacement_for(&key.issue, &key.role, now);
        let placement = HostPlacement {
            outpost,
            host,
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
