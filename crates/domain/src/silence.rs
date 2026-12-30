//! A Worker that no Event shows working ([events](../../../mdbook/events/recovery.md#an-agent-that-stops-working)): the Factory is the only detector. A
//! Worker is silent when it has not been heard for longer than its limit, unless it is within the wait timeout of a Decision request, has a
//! Failure of its own, or the link to its Outpost is quiet, which is the Outpost's Failure and not the Worker's. A look at the Workers opens a
//! Failure of silence for each that is silent. A Failure ends when its Worker has been heard again, and when it is no longer current;
//! a Worker that is waiting, has another Failure or whose link went quiet only has no new one.

use std::collections::{BTreeMap, BTreeSet};

/// What the Factory knows of a current Worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Watched {
    /// When an Event last showed it working, in milliseconds.
    pub heard: i64,
    /// How long it may go unheard before it is silent, in milliseconds: its Role's limit.
    pub limit: i64,
    /// Until when a Decision request it asked makes it not silent: before this it is waiting for the answer. A Worker that said it is done
    /// waits for ever.
    pub waiting_until: i64,
    /// Whether it has a Failure of its own, which says more than its silence.
    pub faulty: bool,
}

/// What a look changes.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sweep {
    /// The Workers that are silent and have no Failure of silence yet.
    pub opened: BTreeSet<String>,
    /// The Workers whose Failure of silence is over: heard within their limit, or no longer current.
    pub cleared: BTreeSet<String>,
}

/// The current Workers, the Failures of silence that are open, and whether the link to the Outpost is quiet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watch {
    workers: BTreeMap<String, Watched>,
    open: BTreeSet<String>,
    wrq_busy: BTreeSet<String>,
    link_quiet: bool,
}

impl Watch {
    /// The Workers as the store has them, and the Workers whose Failure of silence is open.
    #[must_use]
    pub fn restore(
        workers: BTreeMap<String, Watched>,
        open: BTreeSet<String>,
        link_quiet: bool,
    ) -> Self {
        Self {
            workers,
            open,
            wrq_busy: BTreeSet::new(),
            link_quiet,
        }
    }

    /// Mark Workers currently waiting on a tracked `wrq job` so they are exempt from new silence Failures.
    #[must_use]
    pub fn with_wrq_busy(mut self, wrq_busy: BTreeSet<String>) -> Self {
        self.wrq_busy = wrq_busy;
        self
    }

    /// Whether a Worker is silent at `now`: it was last heard more than its limit ago.
    fn silent(&self, worker: &str, watched: &Watched, now: i64) -> bool {
        now.saturating_sub(watched.heard) > watched.limit
            && now > watched.waiting_until
            && !watched.faulty
            && !self.wrq_busy.contains(worker)
            && !self.link_quiet
    }

    /// Look at `now`: which Workers have a Failure of silence to open, and which have one to end.
    #[must_use]
    pub fn sweep(&self, now: i64) -> Sweep {
        let silent: BTreeSet<String> = self
            .workers
            .iter()
            .filter(|(worker, watched)| self.silent(worker, watched, now))
            .map(|(worker, _)| worker.clone())
            .collect();
        let heard_again = |worker: &String| {
            self.workers
                .get(worker)
                .is_none_or(|watched| now.saturating_sub(watched.heard) <= watched.limit)
        };
        Sweep {
            opened: silent.difference(&self.open).cloned().collect(),
            cleared: self
                .open
                .iter()
                .filter(|worker| heard_again(worker))
                .cloned()
                .collect(),
        }
    }
}
