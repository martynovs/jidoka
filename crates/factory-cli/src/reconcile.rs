//! Periodic read-only stranded-Course reconciler.
//!
//! Verifies that every active Course has either a live Worker or a valid typed Wait (and is not
//! Waiting on a Host while an eligible Host on its target Outpost has room), raising a
//! `STRANDED_COURSE` Failure Alert when a Course is stranded and clearing it once healthy.

use std::collections::{BTreeMap, BTreeSet};

use jidoka_domain::failure::{Resolution, Subject, Thing};
use jidoka_domain::message::{Inbox, Kind, Sender, State as MessageState};
use jidoka_domain::pipeline::State;
use jidoka_factory_store::{Error, Failures, Fleet, MessageId, Messages, Store, WorkerId};

use crate::faults::{self, STRANDED_COURSE};
use crate::hosts;
use crate::layers::{Files, project_of};
use crate::silence::FOREVER as DONE;

/// Active typed Wait recorded by the Driver for an issue during the current pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WaitingIssue {
    /// Waiting for an eligible Host on `outpost` for a Role with `fast_after`.
    Host {
        /// Outpost whose Hosts were checked for placement.
        outpost: String,
        /// `fast_after` threshold of the Role awaiting placement.
        fast_after: i64,
    },
    /// A provisioning Failure prevents placing the next Worker.
    Failure(jidoka_domain::failure::FailureId),
    /// Waiting on a non-Host condition (e.g., Outpost advertisement or repository file read).
    Other,
}

/// Inspect every active Course read-only at `now`, opening `STRANDED_COURSE` Failures (and Alerts)
/// for stranded Courses and clearing previously opened ones that are healthy again.
///
/// `waiting` maps issue ids currently holding a typed Wait during this Driver pass.
/// Returns the number of currently stranded Courses.
///
/// # Errors
/// [`Error`] when the store fails.
pub fn sweep<S: Store + Fleet + Failures + Messages>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    waiting: &BTreeMap<String, WaitingIssue>,
    now: i64,
) -> Result<usize, Error> {
    let pending = undriven_done_workers(store, outposts)?;
    sweep_with_pending(store, files, outposts, waiting, &pending, now)
}

pub(crate) fn sweep_with_pending<S: Store + Fleet + Failures + Messages>(
    store: &S,
    files: &dyn Files,
    outposts: &[String],
    waiting: &BTreeMap<String, WaitingIssue>,
    undriven_done: &BTreeSet<String>,
    now: i64,
) -> Result<usize, Error> {
    let courses = store.active_courses()?;
    let current = store.current_workers()?;
    let mut restored_hosts: BTreeMap<String, jidoka_domain::hosts::Hosts> = BTreeMap::new();
    for outpost in outposts {
        if let Some(h) = hosts::restore(store, files, outpost)? {
            restored_hosts.insert(outpost.clone(), h);
        }
    }

    let mut stranded: BTreeMap<String, String> = BTreeMap::new();
    for (issue, row) in &courses {
        if let Some(reason) = check_course(
            store,
            issue,
            row,
            &current,
            &restored_hosts,
            undriven_done,
            waiting,
            now,
        )? {
            stranded.insert(issue.clone(), reason);
        }
    }

    for (issue, reason) in &stranded {
        let subject = Subject {
            thing: Thing::Worker,
            name: issue.clone(),
            outpost: None,
            seen_by: None,
        };
        let projects: Vec<String> = project_of(issue).map(str::to_owned).into_iter().collect();
        store.report_failure(STRANDED_COURSE, &subject, &projects, reason, now)?;
    }

    for (id, failure) in faults::open_of(store, STRANDED_COURSE)? {
        if !stranded.contains_key(&failure.subject.name) {
            store.resolve_failure(id, Resolution::Cleared, now)?;
        }
    }

    Ok(stranded.len())
}

/// Workers with their own Outpost's `agent_done` Event still awaiting a decision.
pub(crate) fn undriven_done_workers<S: Store>(
    store: &S,
    outposts: &[String],
) -> Result<BTreeSet<String>, Error> {
    let mut workers = BTreeSet::new();
    for outpost in outposts {
        let mut after = store.driven(outpost)?;
        let mut page = store.deferred_worker_events(outpost)?;
        loop {
            for event in page {
                if event.kind == "agent_done"
                    && let Ok(val) = serde_json::from_str::<serde_json::Value>(&event.body)
                    && let Some(worker) = val.get("worker").and_then(serde_json::Value::as_str)
                    && !workers.contains(worker)
                {
                    let worker = WorkerId(worker.to_owned());
                    if store.worker_outpost(&worker)?.as_deref() == Some(outpost.as_str()) {
                        workers.insert(worker.0);
                    }
                }
            }
            page = store.outpost_events(outpost, after, 100)?;
            let Some(last) = page.last() else {
                break;
            };
            after = last.seq;
        }
    }
    Ok(workers)
}

/// Whether the Project's Coordinator Inbox holds an open Decision request for `(issue, step)`
/// (whether still with the Coordinator or escalated to a person).
fn has_open_step_decision<S: Messages>(
    store: &S,
    project: &str,
    issue: &str,
    step: &str,
) -> Result<bool, Error> {
    let expected = Sender::Step {
        issue: issue.to_owned(),
        step: step.to_owned(),
    };
    let mut cursor = MessageId(0);
    loop {
        let page = store.inbox(Some(project), &Inbox::Coordinator, true, cursor, 100)?;
        let Some((last, _)) = page.last() else {
            return Ok(false);
        };
        cursor = *last;
        if page.iter().any(|(_, m)| {
            m.kind == Kind::DecisionRequest
                && m.state == MessageState::Open
                && m.from.as_ref() == Some(&expected)
        }) {
            return Ok(true);
        }
    }
}

fn check_course<S: Store + Messages>(
    store: &S,
    issue: &str,
    row: &jidoka_factory_store::CourseRow,
    current: &[jidoka_factory_store::Current],
    restored_hosts: &BTreeMap<String, jidoka_domain::hosts::Hosts>,
    undriven_done: &BTreeSet<String>,
    waiting: &BTreeMap<String, WaitingIssue>,
    now: i64,
) -> Result<Option<String>, Error> {
    match &row.state {
        State::Completed => Ok(None),
        State::Deciding(step) => {
            let Some(project) = project_of(issue) else {
                return Ok(None);
            };
            if has_open_step_decision(store, project, issue, &step.0)? {
                Ok(None)
            } else {
                Ok(Some(format!(
                    "Course {issue} is deciding step {} with no open Decision request",
                    step.0
                )))
            }
        }
        State::At(step)
            if row.definition.is_factory_merge(step) || crate::drive::legacy_merge(row, step) =>
        {
            Ok(None)
        }
        State::At(step) => {
            let role = row.definition.worker_role_of(step);
            let step_worker = role.and_then(|r| {
                current
                    .iter()
                    .find(|w| w.key.issue == issue && w.key.role == r)
            });
            if step_worker.is_some_and(|w| w.preparation.is_some()) {
                return Ok(None);
            }
            let has_live_worker = step_worker.is_some_and(|w| w.waiting_until != Some(DONE));
            if has_live_worker {
                return Ok(None);
            }
            match waiting.get(issue) {
                Some(WaitingIssue::Host {
                    outpost,
                    fast_after,
                }) => {
                    if restored_hosts
                        .get(outpost)
                        .is_some_and(|h| h.place(*fast_after, now).is_some())
                    {
                        return Ok(Some(format!(
                            "Course {issue} at step {} is Waiting on Host of {outpost} while an eligible Host has room",
                            step.0
                        )));
                    }
                    Ok(None)
                }
                Some(WaitingIssue::Failure(_) | WaitingIssue::Other) => Ok(None),
                None => {
                    if step_worker.is_some_and(|w| undriven_done.contains(&w.worker.0)) {
                        return Ok(None);
                    }
                    Ok(Some(format!(
                        "Course {issue} at step {} has neither a live Worker nor a valid Wait",
                        step.0
                    )))
                }
            }
        }
    }
}
