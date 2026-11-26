//! A Host that fails ([events](../../../docs/events.md#a-host-or-an-outpost-that-fails)): what the Factory does about its Workers, by the rules
//! of `jidoka_domain::hosts`. A Role's work is held to two thresholds counted from the fault, each a setting of the Role in the layers.

/// How long after the fault of a Host, in milliseconds, new work of a Role is still placed on it, unless a layer of the configuration says
/// another for the Role.
pub const FAST: i64 = 5 * 60 * 1000;

/// How long after the fault of a Host, in milliseconds, a Worker of a Role stays on it before another takes its place, unless a layer says
/// another for the Role.
pub const SLOW: i64 = 15 * 60 * 1000;

use std::collections::BTreeMap;

use jidoka_domain::hosts::{Hosts, Placed};
use jidoka_factory_store::{Error, Fleet, Store, WorkerId};

use crate::drive::replacement_for;
use crate::layers::Files;
use crate::silence::{FOREVER as DONE, resolved};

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
    Ok(gather(store, files, &[outpost.to_owned()], own)?.map(|(hosts, _)| hosts))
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
    let names = mine
        .into_iter()
        .map(|host| (name(&host.outpost, &host.name), (host.outpost, host.name)))
        .collect();
    // A Worker that said its Step is done has its Agent closed and its slot released: it holds none, and there is nothing to replace.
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
        let Some(key) = current.get(&bound.worker.0) else {
            continue;
        };
        let limits = resolved(store, files, key)?;
        workers.insert(
            bound.worker.0,
            Placed {
                host: name(&bound.outpost, &bound.host),
                fast: limits.fast_after,
                slow: limits.slow_after,
            },
        );
    }
    Ok(Some((Hosts::restore(slots, faulty, workers), names)))
}

/// Replace, at `now`, the Workers of each Outpost whose Host has had its fault for longer than their Role's slow threshold and that another
/// Host of the Outpost, or else of another Outpost, can take: the replacement is bound to that Host and supersedes the Worker. How many were
/// replaced.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn replace<S: Store + Fleet>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    now: i64,
) -> Result<usize, Error> {
    let mut replaced = 0;
    for outpost in outposts {
        replaced += replace_among(store, files, std::slice::from_ref(outpost), own, now)?;
    }
    // A Worker still due had no room on its own Outpost: the Hosts of all the Outposts together put it on another.
    Ok(replaced + replace_among(store, files, outposts, across, now)?)
}

/// Replace, at `now`, each Worker due on a Host of `outposts` with one on another Host of them, named by `name`. How many were replaced.
fn replace_among<S: Store + Fleet>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    name: fn(&str, &str) -> String,
    now: i64,
) -> Result<usize, Error> {
    let Some((hosts, names)) = gather(store, files, outposts, name)? else {
        return Ok(0);
    };
    let mut replaced = 0;
    for step in hosts.sweep(now) {
        let (Some((key, true)), Some((outpost, host))) = (
            store.worker_standing(&WorkerId(step.worker))?,
            names.get(&step.to),
        ) else {
            continue;
        };
        let worker = replacement_for(&key.issue, &key.role, now);
        store.bind(&worker, outpost, host)?;
        store.supersede(&key, worker, now)?;
        replaced += 1;
    }
    Ok(replaced)
}
