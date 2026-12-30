//! A Host that fails ([events](../../../mdbook/events/recovery.md#a-host-or-an-outpost-that-fails)): the Outpost reports a fault of one Host, and the work of
//! each Role is held to two thresholds counted from the fault. Past the fast one no new work of that Role is placed on the Host; past the slow
//! one a new Worker takes the place of each affected Worker of that Role on another Host that is not affected and has a slot free, and the old
//! Worker is superseded. A Worker that has nowhere to go stays where it is. The capacity of a Host is its slots: a Worker holds one.

use std::collections::{BTreeMap, BTreeSet};

/// Where a current Worker is, and the two thresholds of its Role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Placed {
    /// The Host it is on.
    pub host: String,
    /// How long after a fault of its Host, in milliseconds, new work of its Role is still placed there.
    pub fast: i64,
    /// How long after a fault of its Host, in milliseconds, it stays there: past this it is replaced if some Host can take it.
    pub slow: i64,
}

/// A Worker that a look replaces, and the Host that its replacement goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    /// The Worker that is superseded.
    pub worker: String,
    /// The Host of its replacement.
    pub to: String,
}

/// The Hosts, with their slots and their faults, and the current Workers on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hosts {
    slots: BTreeMap<String, usize>,
    faulty_since: BTreeMap<String, i64>,
    pressured: BTreeSet<String>,
    workers: BTreeMap<String, Placed>,
}

impl Hosts {
    /// The Hosts as the store has them: their slots, the Hosts that have a fault and when it began, and the current Workers.
    #[must_use]
    pub fn restore(
        slots: BTreeMap<String, usize>,
        faulty_since: BTreeMap<String, i64>,
        workers: BTreeMap<String, Placed>,
    ) -> Self {
        Self {
            slots,
            faulty_since,
            pressured: BTreeSet::new(),
            workers,
        }
    }

    /// Mark Hosts reporting live resource pressure (RAM, disk, CPU) so they accept no new placements or replacements without closing running Workers.
    #[must_use]
    pub fn with_pressured(mut self, pressured: BTreeSet<String>) -> Self {
        self.pressured = pressured;
        self
    }

    /// How long a Host has had its fault at `now`: nothing for one that has none.
    fn age(&self, host: &str, now: i64) -> i64 {
        self.faulty_since
            .get(host)
            .map_or(0, |since| now.saturating_sub(*since))
    }

    fn affected(&self, host: &str) -> bool {
        self.faulty_since.contains_key(host)
    }

    /// How many Workers hold a slot of a Host, given where the Workers are.
    fn held(occupied: &BTreeMap<String, usize>, host: &str) -> usize {
        occupied.get(host).copied().unwrap_or(0)
    }

    fn occupancy(&self) -> BTreeMap<String, usize> {
        let mut occupied = BTreeMap::new();
        for placed in self.workers.values() {
            *occupied.entry(placed.host.clone()).or_insert(0) += 1;
        }
        occupied
    }

    /// Whether a Host takes new work of a Role with this fast threshold at `now`: its fault is not older than the threshold, it is not under
    /// live resource pressure, and a slot is free.
    #[must_use]
    pub fn takes(&self, host: &str, fast: i64, now: i64) -> bool {
        let Some(slots) = self.slots.get(host) else {
            return false;
        };
        let open = !self.affected(host) || self.age(host, now) <= fast;
        open && !self.pressured.contains(host) && Self::held(&self.occupancy(), host) < *slots
    }

    /// The Host that takes new work of a Role with this fast threshold at `now`: the one with the lowest name of those that take it. None
    /// when no Host does.
    #[must_use]
    pub fn place(&self, fast: i64, now: i64) -> Option<String> {
        self.slots
            .keys()
            .find(|host| self.takes(host, fast, now))
            .cloned()
    }

    fn due(&self, placed: &Placed, now: i64) -> bool {
        self.affected(&placed.host) && self.age(&placed.host, now) > placed.slow
    }

    /// The Workers due to be replaced at `now`, in the order of their ids, whether or not a Host can take them.
    #[must_use]
    pub fn overdue(&self, now: i64) -> Vec<String> {
        self.workers
            .iter()
            .filter(|(_, placed)| self.due(placed, now))
            .map(|(worker, _)| worker.clone())
            .collect()
    }

    /// The Workers to replace at `now`, in the order of their ids, each with the Host of its replacement: the one with the lowest name that is
    /// not affected and has a slot free after the replacements before it. A Worker with no such Host is not in the list.
    #[must_use]
    pub fn sweep(&self, now: i64) -> Vec<Move> {
        let mut occupied = self.occupancy();
        let mut moves = Vec::new();
        for (worker, placed) in &self.workers {
            if !self.due(placed, now) {
                continue;
            }
            if let Some(host) = self.destination(placed, &occupied).cloned() {
                *occupied.entry(host.clone()).or_insert(0) += 1;
                if let Some(held) = occupied.get_mut(&placed.host) {
                    *held = held.saturating_sub(1);
                }
                moves.push(Move {
                    worker: worker.clone(),
                    to: host,
                });
            }
        }
        moves
    }

    /// The Host of the replacement of one Worker at `now`, as if it were the only one to move: the one with the lowest name that is not
    /// affected and has a slot free while every current Worker holds its own. None when the Worker is not due, or no Host has room.
    #[must_use]
    pub fn room_for(&self, worker: &str, now: i64) -> Option<String> {
        let placed = self
            .workers
            .get(worker)
            .filter(|placed| self.due(placed, now))?;
        self.destination(placed, &self.occupancy()).cloned()
    }

    /// Where a Worker's replacement goes, given where the Workers are: the Host with the lowest name, not the Worker's, that is not affected,
    /// not under live resource pressure, and has a slot free.
    fn destination(&self, placed: &Placed, occupied: &BTreeMap<String, usize>) -> Option<&String> {
        self.slots
            .iter()
            .find(|(host, slots)| {
                **host != placed.host
                    && !self.affected(host)
                    && !self.pressured.contains(*host)
                    && Self::held(occupied, host) < **slots
            })
            .map(|(host, _)| host)
    }
}
