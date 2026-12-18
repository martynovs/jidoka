//! The checks the Forge runs on the head of a merge request ([work](../../../docs/work.md), CI mode `forge`): which of them the Factory
//! judges, and which of what it finds it has said already.
//!
//! A rerun of a check leaves the run before it beside it, so only the newest run of each name is judged: a `failure` or `cancelled` run
//! left beside a passing rerun is not a failure. What a check waits for a person to approve (`action_required`, which a Forge gives the
//! checks of a contributor from outside) is neither a pass nor a failure of the code.

use std::collections::{BTreeMap, BTreeSet};

/// How a run of a check stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conclusion {
    /// It passed.
    Success,
    /// It failed.
    Failure,
    /// It was cancelled before it ended.
    Cancelled,
    /// It ran out of time.
    TimedOut,
    /// It ended with no verdict either way, which is no pass.
    Neutral,
    /// It did not run, which is no pass.
    Skipped,
    /// It waits for a person to approve it on the Forge.
    ActionRequired,
    /// It has no conclusion yet: queued, running, or in a state the adapter does not know.
    Pending,
}

/// One run of a check on a head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    /// The name of the check, which a rerun keeps.
    pub name: String,
    /// The Forge's id of the run, which grows with time: of two runs of a name the greater is the newer.
    pub id: u64,
    /// How it stands.
    pub conclusion: Conclusion,
}

/// What the newest runs of the required checks say together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Every required check has a newest run that passed.
    Passed,
    /// These required checks wait for a person to approve them: it wins over a failure, which the code did not cause.
    AwaitingApproval(BTreeSet<String>),
    /// These required checks failed, were cancelled or ran out of time.
    Failed(BTreeSet<String>),
    /// These required checks have not ended, did not run, ended with no verdict or have no run yet.
    Pending(BTreeSet<String>),
}

/// The verdict on the `required` checks, from the newest run of each name in `runs`.
#[must_use]
pub fn judge(runs: &[Run], required: &BTreeSet<String>) -> Verdict {
    let mut newest: BTreeMap<&str, &Run> = BTreeMap::new();
    for run in runs {
        let slot = newest.entry(run.name.as_str()).or_insert(run);
        if run.id > slot.id {
            *slot = run;
        }
    }
    let named = |wanted: fn(Conclusion) -> bool| -> BTreeSet<String> {
        required
            .iter()
            .filter(|name| {
                newest
                    .get(name.as_str())
                    .is_some_and(|run| wanted(run.conclusion))
            })
            .cloned()
            .collect()
    };
    let waiting = named(|conclusion| conclusion == Conclusion::ActionRequired);
    if !waiting.is_empty() {
        return Verdict::AwaitingApproval(waiting);
    }
    let failed = named(|conclusion| {
        matches!(
            conclusion,
            Conclusion::Failure | Conclusion::Cancelled | Conclusion::TimedOut
        )
    });
    if !failed.is_empty() {
        return Verdict::Failed(failed);
    }
    let unpassed: BTreeSet<String> = required
        .iter()
        .filter(|name| {
            newest
                .get(name.as_str())
                .is_none_or(|run| run.conclusion != Conclusion::Success)
        })
        .cloned()
        .collect();
    if unpassed.is_empty() {
        Verdict::Passed
    } else {
        Verdict::Pending(unpassed)
    }
}

/// The checks of a head the Factory has said something of, so that a poll that finds the same again says nothing.
#[derive(Debug, Default)]
pub struct Seen(BTreeMap<String, BTreeSet<String>>);

impl Seen {
    /// Of the checks `found` on `head`, the ones not kept before.
    #[must_use]
    pub fn fresh(&self, head: &str, found: &BTreeSet<String>) -> BTreeSet<String> {
        let kept = self.0.get(head);
        found
            .iter()
            .filter(|name| kept.is_none_or(|kept| !kept.contains(*name)))
            .cloned()
            .collect()
    }

    /// Keep `found` as what was said of `head`, once it was said. A check of `head` that is not in it is forgotten, so that it is fresh again
    /// when it comes back.
    pub fn keep(&mut self, head: &str, found: BTreeSet<String>) {
        if found.is_empty() {
            self.0.remove(head);
        } else {
            self.0.insert(head.to_owned(), found);
        }
    }
}
