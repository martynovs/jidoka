//! Moving Courses: the Factory reads what the Agents of an Outpost said was done, and moves the issue's Course along its Pipeline, which
//! places the Worker of the next Step ([work](../../../docs/work.md#moving-a-pipeline-forward)).
//!
//! Only an explicit done moves a Course ([ADR 0004](../../../docs/adr/0004-only-an-explicit-done-advances-a-pipeline.md)): an Outpost
//! reports it as an `agent_done` Event, and the done of Triage names the Pipeline. The cursor moves atomically with the change or, when
//! placement waits, with the durable record of the done to retry.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::layers::{Files, LayerError, NoFiles, project_of, resolve};
use crate::outposts::Outposts;
use crate::pipelines;
use jidoka_domain::pipeline::{Course, MergeOutcome, Outcome, State, StepName};
use jidoka_factory_store::{
    AcceptedHead, Advance, CourseRow, Decision, Event, Failures, Findings, Fleet, Messages,
    OutpostPlacement, People, Quotas, Registry, Store, Usage, WorkerId,
};
use serde_json::Value;

use crate::clock;
use crate::faults;
use crate::hosts::{self, Destination, Selection};
use crate::poll::TRIAGE;

const PAGE: u32 = 100;
const FORGE_VISIBILITY_GRACE: Duration = Duration::from_secs(30);

struct Done<'a> {
    body: &'a Value,
    outpost: &'a str,
    seq: u64,
}

struct Completion {
    worker: WorkerId,
    change: Advance,
    findings: Option<jidoka_factory_store::FindingsCommit>,
}

struct EventWait {
    why: String,
    forge_visibility_since: Option<Instant>,
}

/// What a pass found wrong with an Event that it then went past.
#[derive(Debug, PartialEq, Eq)]
pub struct Skipped {
    /// The Outpost that reported it.
    pub outpost: String,
    /// Its place in that Outpost's stream.
    pub seq: u64,
    /// Why it moved nothing.
    pub why: String,
    /// Whether the pass before waited at this Event for the same reason, which is not worth saying again.
    pub again: bool,
}

/// Moves the Courses of the issues that the Agents of some Outposts work on.
pub struct Driver<S> {
    store: Arc<S>,
    outposts: Outposts,
    files: Arc<dyn Files>,
    /// The same files, remembered, for the limits of Workers that are looked at every pass.
    limits_files: Arc<dyn Files>,
    /// Several issues on one Outpost can be waiting at different Events.
    waiting: Mutex<BTreeMap<String, BTreeMap<u64, EventWait>>>,
    forge_visibility_now: Option<Box<dyn Fn() -> Instant + Send + Sync>>,
    /// Issue ids currently holding a typed Wait during this pass.
    waiting_issues: Mutex<BTreeMap<String, crate::reconcile::WaitingIssue>>,
    /// When each currently-silent Worker was first seen with an open `SILENT` Failure.
    silent_since: Mutex<BTreeMap<WorkerId, i64>>,
    /// `wrq` API client for verifying Step Evidence on `done`.
    wrq: Arc<dyn crate::wrq::WrqClient>,
    /// Forge branch-head tree reader for verifying `wrq` Evidence content hashes.
    branches: Arc<dyn crate::wrq::BranchTrees>,
    /// Active `wrq` job count per Worker id (non-zero exempts the Worker from silence).
    /// Rebuilt from live `wrq_started`/`wrq_finished` Events; an in-flight `wrq` job across a
    /// Factory restart falls back to the Role's normal silence limit.
    wrq_busy: Mutex<BTreeMap<String, usize>>,
}

impl<S: Store + Failures + Messages + Fleet + People + Findings + Usage + Quotas> Driver<S> {
    /// A driver of the Courses that the Agents of `outposts` move.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: Vec<String>) -> Self {
        Self {
            store,
            outposts: Outposts::fixed(outposts),
            files: Arc::new(NoFiles),
            limits_files: Arc::new(NoFiles),
            waiting: Mutex::new(BTreeMap::new()),
            forge_visibility_now: None,
            waiting_issues: Mutex::new(BTreeMap::new()),
            silent_since: Mutex::new(BTreeMap::new()),
            wrq: Arc::new(crate::wrq::NoWrq),
            branches: Arc::new(crate::wrq::NoBranchTrees),
            wrq_busy: Mutex::new(BTreeMap::new()),
        }
    }

    /// Configure the `wrq` API client used to verify Step Evidence on `done`.
    #[must_use]
    pub fn with_wrq(mut self, wrq: Arc<dyn crate::wrq::WrqClient>) -> Self {
        self.wrq = wrq;
        self
    }

    /// Configure the Forge branch-head tree reader used to verify `wrq` Evidence content hashes.
    #[must_use]
    pub fn with_branches(mut self, branches: Arc<dyn crate::wrq::BranchTrees>) -> Self {
        self.branches = branches;
        self
    }

    /// Supply the monotonic clock used only for the Forge visibility grace period.
    #[must_use]
    pub fn with_forge_visibility_clock(
        mut self,
        now: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        self.forge_visibility_now = Some(Box::new(now));
        self
    }

    /// The driver of the Outposts that are registered, as that copy keeps them, and not of those it was given.
    #[must_use]
    pub fn registered_by(mut self, outposts: Outposts) -> Self {
        self.outposts = outposts;
        self
    }

    /// The driver, reading the configuration of a Role that a Project keeps in its repository from `files`.
    #[must_use]
    pub fn with_files(mut self, files: Arc<dyn Files>) -> Self {
        self.limits_files = crate::silence::remembering(Arc::clone(&files));
        self.files = files;
        self
    }

    /// Look at every Event of every Outpost that has not been looked at, and move what they move. Returns the Events that moved nothing,
    /// with the reason, and the first failure of the store: the next pass goes on from where this one stopped.
    pub fn pass(&self) -> (Vec<Skipped>, Option<jidoka_factory_store::Error>)
    where
        S: Registry,
    {
        let mut skipped = Vec::new();
        self.waiting_issues
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        if let Err(error) = faults::sweep_replaced(&*self.store) {
            return (skipped, Some(error));
        }

        let outposts = self.outposts.ids();
        for outpost in &outposts {
            if let Err(error) = self.drive(outpost, &mut skipped) {
                return (skipped, Some(error));
            }
        }
        // A Course that reached an optional Step has asked the Coordinator, which has a Worker from then on.
        if let Err(error) = crate::coordinator::ensure_where_waiting(&*self.store, clock::now_ms())
        {
            return (skipped, Some(error));
        }
        let pending = match crate::reconcile::undriven_done_workers(&*self.store, &outposts) {
            Ok(pending) => pending,
            Err(error) => return (skipped, Some(error)),
        };
        // The Workers on a Host that has stayed faulty past their Role's slow threshold are replaced where there is room.
        if let Err(error) = crate::hosts::replace(
            &*self.store,
            &*self.limits_files,
            &outposts,
            &pending,
            clock::now_ms(),
        ) {
            return (skipped, Some(error));
        }
        // After the Events: what they said of the Workers is noted before the Workers are looked at.
        let now = clock::now_ms();
        let busy: BTreeSet<String> = self
            .wrq_busy
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .chain(&pending)
            .cloned()
            .collect();
        let looked = crate::silence::sweep_with_wrq_busy(
            &*self.store,
            &*self.limits_files,
            &outposts,
            &busy,
            now,
        )
        .and_then(|()| {
            let mut seen = self
                .silent_since
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            crate::silence::respond_to_silent_except(
                &*self.store,
                &mut seen,
                &pending,
                crate::silence::DEFAULT_SILENCE_RESTARTS,
                crate::silence::DEFAULT_SILENCE_GRACE_MS,
                now,
            )
            .map(drop)
        })
        .and_then(|()| {
            let waiting_issues = self
                .waiting_issues
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            crate::reconcile::sweep_with_pending(
                &*self.store,
                &*self.limits_files,
                &outposts,
                &waiting_issues,
                &pending,
                now,
            )
            .map(drop)
        });
        (skipped, looked.err())
    }

    fn drive(
        &self,
        outpost: &str,
        skipped: &mut Vec<Skipped>,
    ) -> Result<(), jidoka_factory_store::Error> {
        let mut blocked = BTreeSet::new();
        let mut deferred = true;
        let mut events = self.store.deferred_worker_events(outpost)?;
        loop {
            // Read after fetching the page: a newly reported Run may have begun
            // preparation since the previous page.
            if events
                .iter()
                .any(|event| matches!(event.kind.as_str(), "agent_done" | "worker_exited"))
            {
                blocked.extend(
                    self.store
                        .current_workers()?
                        .into_iter()
                        .filter(|one| one.preparation.is_some())
                        .map(|one| one.worker.0),
                );
            }
            for event in &events {
                if !self.drive_event(outpost, event, deferred, &mut blocked, skipped)? {
                    return Ok(());
                }
            }
            deferred = false;
            let after = self.store.driven(outpost)?;
            events = self.store.outpost_events(outpost, after, PAGE)?;
            if events.is_empty() {
                return Ok(());
            }
        }
    }

    /// A short Run can report both done and exit before its start confirmation reaches
    /// the Factory. Preserve their order through preparation and placement Waits.
    fn drive_event(
        &self,
        outpost: &str,
        event: &Event,
        deferred: bool,
        blocked: &mut BTreeSet<String>,
        skipped: &mut Vec<Skipped>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        if !blocked.is_empty()
            && matches!(event.kind.as_str(), "agent_done" | "worker_exited")
            && worker_of(&event.body).is_some_and(|worker| blocked.contains(&worker))
        {
            if !deferred {
                self.store.defer_worker_event(outpost, event.seq)?;
            }
            return Ok(true);
        }
        let reacted = if event.kind == "agent_done" {
            self.react(outpost, event)
        } else {
            self.note(outpost, event)?;
            Ok(None)
        };
        let (completion, applied) = match reacted {
            Ok(completion) => {
                let done = completion.as_ref();
                let result = self.runnable(outpost, done).and_then(|placement| {
                    self.apply(
                        outpost,
                        event.seq,
                        done.map(|done| &done.change),
                        done.and_then(|done| done.findings.as_ref()),
                        placement.as_ref().map(Destination::placement),
                        skipped,
                    )
                });
                (completion, result)
            }
            Err(reason) => (None, Err(reason)),
        };
        match applied {
            Ok(()) => {}
            Err(Reaction::Nothing(why)) => {
                skipped.push(Skipped {
                    outpost: outpost.to_owned(),
                    seq: event.seq,
                    why,
                    again: false,
                });
                self.store
                    .advance(outpost, event.seq, None, clock::now_ms())?;
            }
            Err(Reaction::Wait {
                why,
                forge_visibility_since,
            }) => {
                let proceed = self.defer_wait(outpost, event, deferred, completion, blocked)?;
                let again = self.remember_wait(outpost, event.seq, &why, forge_visibility_since);
                skipped.push(Skipped {
                    outpost: outpost.to_owned(),
                    seq: event.seq,
                    again,
                    why,
                });
                return Ok(proceed);
            }
            Err(Reaction::Store(error)) => return Err(error),
        }
        if event.kind == "agent_done"
            && let Some(waits) = self
                .waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get_mut(outpost)
        {
            waits.remove(&event.seq);
        }
        Ok(true)
    }

    fn defer_wait(
        &self,
        outpost: &str,
        event: &Event,
        deferred: bool,
        completion: Option<Completion>,
        blocked: &mut BTreeSet<String>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        let Some(done) = completion else {
            if deferred && let Some(worker) = worker_of(&event.body) {
                blocked.insert(worker);
            }
            return Ok(deferred);
        };
        if !deferred {
            self.store.defer_worker_event(outpost, event.seq)?;
        }
        blocked.insert(done.worker.0);
        self.waiting_issues
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(done.change.issue)
            .or_insert(crate::reconcile::WaitingIssue::Other);
        Ok(true)
    }

    fn remember_wait(
        &self,
        outpost: &str,
        seq: u64,
        why: &str,
        forge_visibility_since: Option<Instant>,
    ) -> bool {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        let waits = waiting.entry(outpost.to_owned()).or_default();
        if let Some(before) = waits.get_mut(&seq) {
            before.forge_visibility_since =
                before.forge_visibility_since.or(forge_visibility_since);
            let again = before.why == why;
            if !again {
                why.clone_into(&mut before.why);
            }
            return again;
        }
        waits.insert(
            seq,
            EventWait {
                why: why.to_owned(),
                forge_visibility_since,
            },
        );
        false
    }

    /// The first Forge mismatch, not the Outpost's Event time, starts the grace period.
    fn forge_visibility_wait(&self, done: &Done<'_>) -> Option<Instant> {
        let now = self
            .forge_visibility_now
            .as_ref()
            .map_or_else(Instant::now, |now| now());
        let since = self
            .waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(done.outpost)
            .and_then(|waits| waits.get(&done.seq))
            .and_then(|wait| wait.forge_visibility_since)
            .unwrap_or(now);
        (now.duration_since(since) < FORGE_VISIBILITY_GRACE).then_some(since)
    }

    fn destinations(
        &self,
        reporting: &str,
        issue: &str,
        now: i64,
    ) -> Result<Vec<String>, Reaction> {
        let directory = self.store.directory(&[])?;
        if directory.outposts().is_empty() {
            return Ok(vec![reporting.to_owned()]);
        }
        let mut routed = hosts::routed(&*self.store, &directory, &self.outposts.ids(), issue, now)?;
        routed.sort_by_key(|id| id != reporting);
        Ok(routed)
    }

    fn runnable(
        &self,
        outpost: &str,
        done: Option<&Completion>,
    ) -> Result<Option<Destination>, Reaction> {
        let Some(done) = done else {
            return Ok(None);
        };
        let change = &done.change;
        let Some((role, _)) = &change.next else {
            return Ok(None);
        };
        let resolved = resolve(&*self.store, &*self.files, &change.issue, role)?;
        let now = clock::now_ms();
        let outposts = self.destinations(outpost, &change.issue, now)?;
        if let Some((kind, failure)) = hosts::missing(&*self.store, &outposts, &resolved)? {
            let kind = kind.name();
            if let Some(id) = failure {
                self.waiting_issues
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .insert(
                        change.issue.clone(),
                        crate::reconcile::WaitingIssue::Failure(id),
                    );
                return Err(Reaction::wait(format!(
                    "waiting for {kind} for the {role} Role: provisioning Failure {}",
                    id.0
                )));
            }
            return Err(Reaction::wait(format!(
                "the Outpost does not advertise {kind}, the kind of Agent of the {role} Role"
            )));
        }
        let fast = resolved.fast_after;
        let key = jidoka_factory_store::Key {
            issue: change.issue.clone(),
            role: role.clone(),
        };
        match hosts::select(
            &*self.store,
            &outposts,
            &key,
            resolved,
            Some(&done.worker),
            now,
        )? {
            Selection::Place(target) => Ok(Some(target)),
            Selection::Wait(jidoka_domain::strategy::WaitReason::QuotaExhausted {
                earliest_reset_ms,
            }) => Err(Reaction::wait(hosts::quota_wait(role, earliest_reset_ms))),
            Selection::Wait(_) => self.host_wait(outpost, &change.issue, role, fast),
        }
    }

    fn host_wait<T>(
        &self,
        outpost: &str,
        issue: &str,
        role: &str,
        fast_after: i64,
    ) -> Result<T, Reaction> {
        self.waiting_issues
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(
                issue.to_owned(),
                crate::reconcile::WaitingIssue::Host {
                    outpost: outpost.to_owned(),
                    fast_after,
                },
            );
        let pressured = crate::hosts::pressured_names(&*self.store, &[outpost.to_owned()])?;
        let why = if pressured.is_empty() {
            format!("no Host of the Outpost takes new work of the {role} Role")
        } else {
            format!(
                "host_pressured: no Host of the Outpost takes new work of the {role} Role (pressured: {})",
                pressured.join(", ")
            )
        };
        Err(Reaction::wait(why))
    }

    fn track_wrq_busy(&self, kind: &str, body: &str) {
        let Some(worker) = worker_of(body) else {
            return;
        };
        let mut map = self.wrq_busy.lock().unwrap_or_else(PoisonError::into_inner);
        match kind {
            "wrq_started" => *map.entry(worker).or_insert(0) += 1,
            "wrq_finished" => {
                if let Some(count) = map.get_mut(&worker) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        map.remove(&worker);
                    }
                }
            }
            "agent_done" | "worker_exited" | "worker_stopped" => {
                map.remove(&worker);
            }
            _ => {}
        }
    }

    /// What an Event says of what the Factory keeps: an Agent that could not be started is a Failure, a Worker that says it is done is a Worker
    /// whose Agent runs, and an Agent that asks is a Decision request.
    fn note(&self, outpost: &str, event: &Event) -> Result<(), jidoka_factory_store::Error> {
        self.track_wrq_busy(&event.kind, &event.body);
        match event.kind.as_str() {
            "worker_start_failed" => faults::start_failed(&*self.store, &event.body),
            "forge_host_key_mismatch" | "forge_host_key_verified" => {
                faults::forge_host_key(&*self.store, outpost, event)
            }
            "host_fault" => faults::host_faulted(&*self.store, outpost, &event.body, event.at),
            "host_clear" => faults::host_cleared(&*self.store, outpost, &event.body, event.at),
            "agent_asked" => {
                working(&*self.store, &event.body)?;
                crate::asks::asked(&*self.store, &event.body).map(drop)
            }
            "agent_done" | "worker_started" | "worker_status" | "wrq_started" | "wrq_finished" => {
                working(&*self.store, &event.body)
            }
            "worker_exited" => {
                if let Some(worker) = worker_of(&event.body) {
                    let worker = WorkerId(worker);
                    if !crate::coordinator::restart_on_exit(&*self.store, &worker, event.at)? {
                        crate::silence::restart_on_exit(
                            &*self.store,
                            &worker,
                            crate::silence::DEFAULT_SILENCE_RESTARTS,
                            event.at,
                        )?;
                    }
                }
                Ok(())
            }
            "worker_usage" => self.record_worker_usage(outpost, event),
            _ => Ok(()),
        }
    }

    fn record_worker_usage(
        &self,
        outpost: &str,
        event: &Event,
    ) -> Result<(), jidoka_factory_store::Error> {
        let Ok(body) = serde_json::from_str::<Value>(&event.body) else {
            return Ok(());
        };
        let Some(worker) = body.get("worker").and_then(Value::as_str) else {
            return Ok(());
        };
        let model = body
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let (issue, role, project) =
            match self.store.worker_standing(&WorkerId(worker.to_owned()))? {
                Some((key, _)) => {
                    let proj = project_of(&key.issue).unwrap_or("").to_owned();
                    (key.issue, key.role, proj)
                }
                None => (String::new(), String::new(), String::new()),
            };
        let rec = jidoka_domain::usage::UsageRecord {
            worker: worker.to_owned(),
            issue,
            role,
            project,
            model,
            input_tokens: body
                .get("input_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            output_tokens: body
                .get("output_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_read_tokens: body
                .get("cache_read_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cache_creation_tokens: body
                .get("cache_creation_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            at: event.at,
        };
        self.store.record_usage(outpost, event.seq, &rec)
    }

    /// Write what an Event changed. The rules refusing it (a Worker id that belongs to another issue) is a reason to go past the Event, not
    /// to look at it for ever.
    fn apply(
        &self,
        outpost: &str,
        seq: u64,
        change: Option<&Advance>,
        pending: Option<&jidoka_factory_store::FindingsCommit>,
        placement: Option<OutpostPlacement<'_>>,
        skipped: &mut Vec<Skipped>,
    ) -> Result<(), Reaction> {
        let now = clock::now_ms();
        let advanced = self
            .store
            .advance_with_findings(outpost, seq, change, pending, placement, now);
        if let Some(change) = change {
            if let (Err(jidoka_factory_store::Error::NoHost), Some((role, _)), Some(target)) =
                (&advanced, &change.next, placement)
            {
                return self.host_wait(target.outpost, &change.issue, role, target.fast_after);
            }
            self.waiting_issues
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&change.issue);
        }
        // A Coordinator that was idle is asked: its time to answer starts now.
        if matches!(advanced, Ok(true)) {
            if let Some(decision) = change.and_then(|change| change.decision.as_ref()) {
                crate::coordinator::wake(&*self.store, &decision.project, now)?;
            }
            if let Some(pf) = pending {
                for (project, _) in &pf.dispute_escalations {
                    crate::coordinator::wake(&*self.store, project, now)?;
                }
            }
        }
        match advanced {
            Err(jidoka_factory_store::Error::Refused(refusal)) => {
                skipped.push(Skipped {
                    outpost: outpost.to_owned(),
                    seq,
                    why: format!("the rules refused it: {refusal:?}"),
                    again: false,
                });
                self.store.advance(outpost, seq, None, clock::now_ms())?;
                Ok(())
            }
            other => other.map(drop).map_err(Reaction::from),
        }
    }

    /// What a done Event changes once the reporting Outpost and the Worker are verified.
    fn react(&self, outpost: &str, event: &Event) -> Result<Option<Completion>, Reaction> {
        let body: Value = serde_json::from_str(&event.body)
            .map_err(|error| Reaction::nothing(format!("a done that is not JSON: {error}")))?;
        let (Some(worker), Some(outcome)) = (
            body.get("worker").and_then(Value::as_str),
            body.get("outcome").and_then(Value::as_str),
        ) else {
            return Err(Reaction::nothing("a done without a Worker and an outcome"));
        };
        let worker = WorkerId(worker.to_owned());
        let Some((key, true)) = self.store.worker_standing(&worker)? else {
            return Err(Reaction::nothing(format!(
                "the done of {}, which is not the current Worker of a Role",
                worker.0
            )));
        };
        let Some(owner) = self.store.worker_outpost(&worker)? else {
            return Err(Reaction::nothing(format!(
                "the done of {} has no recorded Outpost binding or claim",
                worker.0
            )));
        };
        if owner != outpost {
            return Err(Reaction::nothing(format!(
                "the done of {} was not reported by its Outpost",
                worker.0
            )));
        }
        self.note(outpost, event)?;
        let existing = self.store.course(&key.issue)?;
        let accepted = match existing {
            None if key.role == TRIAGE => Ok(self
                .begin(&worker, &key.issue, outcome)?
                .map(|adv| (adv, None))),
            None => Err(Reaction::nothing(format!(
                "the done of {} on an issue with no Course",
                worker.0
            ))),
            Some(row) => self.carry_on_with_findings(
                &worker,
                &key,
                &row,
                outcome,
                &Done {
                    body: &body,
                    outpost,
                    seq: event.seq,
                },
            ),
        }?;
        Ok(accepted.map(|(change, findings)| Completion {
            worker,
            change,
            findings,
        }))
    }

    fn carry_on_with_findings(
        &self,
        worker: &WorkerId,
        key: &jidoka_factory_store::Key,
        row: &CourseRow,
        outcome: &str,
        done: &Done<'_>,
    ) -> Result<Option<(Advance, Option<jidoka_factory_store::FindingsCommit>)>, Reaction> {
        let (issue, role) = (key.issue.as_str(), key.role.as_str());
        let step_name = done_step(row, role)?;
        let (accepted, gate) = match step_name {
            Some(step) => (
                self.accept_head(worker, key, row, &step.0, done)?,
                pipelines::step_gate(&*self.files, issue, &row.pipeline, &step.0)?,
            ),
            None => (None, None),
        };
        let payload = crate::findings::parse_event_payload(done.body)
            .map_err(Reaction::nothing)?
            .unwrap_or_default();
        let (computed, mut commit) = match step_name {
            Some(step) => {
                self.plan_step_findings(worker, issue, role, &step.0, gate.as_ref(), &payload)?
            }
            None => (None, None),
        };
        if let Some(commit) = &mut commit {
            commit.accepted_head = accepted;
        }
        let effective = computed.as_ref().map_or(outcome, |o| o.0.as_str());
        match carry_on(issue, row, effective) {
            Ok(next) => Ok(next.map(|adv| (adv, commit))),
            Err(Reaction::Nothing(why)) => {
                if let (Some(project), Some(step)) = (project_of(issue), step_name) {
                    let valid = row.definition.outcomes_of(step);
                    let reply = format!(
                        "done refused: outcome `{effective}` is not valid for Step `{}`. Valid outcomes: {}.",
                        step.0,
                        valid.join(", ")
                    );
                    self.send_done_refusal(worker, project, issue, role, &reply)?;
                }
                Err(Reaction::Nothing(why))
            }
            Err(other) => Err(other),
        }
    }

    fn plan_step_findings(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        step: &str,
        gate: Option<&jidoka_domain::finding::FindingGate>,
        payload: &crate::findings::DoneFindingsPayload,
    ) -> Result<
        (
            Option<Outcome>,
            Option<jidoka_factory_store::FindingsCommit>,
        ),
        Reaction,
    > {
        match crate::findings::plan_done_findings(
            &*self.store,
            issue,
            step,
            role,
            gate,
            payload,
            crate::findings::DISPUTE_LIMIT,
        ) {
            Ok((out, commit)) => Ok((out, Some(commit))),
            Err(crate::findings::FindingsError::Store(e)) => Err(Reaction::Store(e)),
            Err(crate::findings::FindingsError::Invalid(msg)) => {
                if let Some(project) = project_of(issue) {
                    let reply = format!(
                        "done refused: invalid Findings payload ({msg}). Expected findings/answers JSON matching the Step schema."
                    );
                    self.send_done_refusal(worker, project, issue, role, &reply)?;
                }
                Err(Reaction::nothing(msg))
            }
            Err(crate::findings::FindingsError::Unanswered { missing_ids }) => {
                if let Some(project) = project_of(issue) {
                    let ids: Vec<String> = missing_ids.iter().map(u64::to_string).collect();
                    let reply = format!(
                        r#"done refused: unanswered open blocking Findings [{}]. Provide `answers` keyed by each numeric Finding id (e.g. {{"{}": "fixed"}}) with values "still_present", "fixed", "withdrawn", {{"disputed": "<reason>"}}, or {{"out_of_scope": "<reason>"}}."#,
                        ids.join(", "),
                        ids.first().map_or("1", String::as_str),
                    );
                    self.send_done_refusal(worker, project, issue, role, &reply)?;
                }
                Err(Reaction::nothing(format!(
                    "unanswered open blocking Findings: {missing_ids:?}"
                )))
            }
        }
    }

    fn send_done_refusal(
        &self,
        worker: &WorkerId,
        project: &str,
        issue: &str,
        role: &str,
        reply: &str,
    ) -> Result<(), Reaction> {
        let now = clock::now_ms();
        self.store.send_reply(project, issue, role, reply, now)?;
        self.store.unwait(worker, now)?;
        Ok(())
    }

    fn accept_head(
        &self,
        worker: &WorkerId,
        key: &jidoka_factory_store::Key,
        row: &CourseRow,
        step: &str,
        done: &Done<'_>,
    ) -> Result<Option<AcceptedHead>, Reaction> {
        let body = done.body;
        let issue = key.issue.as_str();
        let req = pipelines::step_evidence(&*self.files, issue, &row.pipeline, step)?;
        let (review, capture_head) = merge_head_use(row, step, req.is_some());
        if !capture_head && req.is_none() {
            return Ok(None);
        }
        let Some((project, number)) = issue.rsplit_once('#') else {
            return Err(Reaction::nothing(format!(
                "cannot identify the branch for {issue:?}"
            )));
        };
        let reject =
            |why: &str| match self.send_done_refusal(worker, project, issue, &key.role, why) {
                Ok(()) => Reaction::nothing(format!("done refused for {issue}: {why}")),
                Err(error) => error,
            };
        let refuse = |error| match error {
            Reaction::Nothing(why) => reject(&why),
            other => other,
        };
        let ids =
            parse_evidence_ids(body).map_err(|error| reject(&format!("done refused: {error}")))?;
        let title = self
            .store
            .issue(issue)?
            .map_or_else(String::new, |issue| issue.title);
        let branch = crate::brief::branch_of(number, &title);
        let (sha, tree) = if capture_head {
            let sha = reported_head(body, review).map_err(reject)?;
            let head = self
                .revision_after_grace(project, &branch, sha, done)
                .map_err(refuse)?;
            if head.sha != sha {
                if !review {
                    return Err(reject(&format!(
                        "done refused: the Forge does not show `{branch}` at `{sha}`. Read the current branch head before reporting `done` again."
                    )));
                }
                self.refresh_review(worker, key, row, project, done.outpost)?;
                return Err(Reaction::nothing(format!(
                    "done refused for {issue}: the Forge shows `{branch}` at `{}`, not `{sha}`",
                    head.sha
                )));
            }
            (Some(head.sha), head.tree)
        } else {
            let Some(tree) = self
                .branches
                .head_tree(project, &branch)
                .map_err(Reaction::wait)?
            else {
                let jobs = req
                    .as_ref()
                    .map_or_else(String::new, |req| req.jobs.join(", "));
                return Err(reject(&format!(
                    "done refused: branch `{branch}` does not exist on the Forge yet. Push your commits with `push`, run the required wrq job(s) ({jobs}), and call `done` again."
                )));
            };
            (None, tree)
        };
        if let Some(req) = req {
            self.verify_evidence(project, issue, &tree, &req, &ids)
                .map_err(refuse)?;
        }
        Ok(sha.map(|sha| AcceptedHead {
            sha,
            tree,
            evidence: ids,
        }))
    }

    /// A different head is actionable only after the Forge has had time to show the reported commit.
    fn revision_after_grace(
        &self,
        project: &str,
        branch: &str,
        sha: &str,
        done: &Done<'_>,
    ) -> Result<jidoka_forge::Revision, Reaction> {
        let observed = match self.branches.revision(project, branch) {
            Ok(Some(head)) if head.sha == sha => return Ok(head),
            other => other,
        };
        let since = self.forge_visibility_wait(done);
        let why = match observed {
            Ok(Some(head)) if since.is_none() => return Ok(head),
            Ok(_) => format!("the Forge does not show `{branch}` at `{sha}`"),
            Err(error) => format!("cannot verify `{branch}` at `{sha}` on the Forge: {error}"),
        };
        match since {
            Some(since) => Err(Reaction::Wait {
                why: format!("waiting for the Forge to show {branch} at {sha}: {why}"),
                forge_visibility_since: Some(since),
            }),
            None => Err(Reaction::nothing(format!(
                "done refused: {why}. Retry `done` when the Forge can verify the commit you reviewed."
            ))),
        }
    }

    fn refresh_review(
        &self,
        worker: &WorkerId,
        key: &jidoka_factory_store::Key,
        row: &CourseRow,
        project: &str,
        reporting: &str,
    ) -> Result<(), Reaction> {
        let role = resolve(&*self.store, &*self.files, &key.issue, &key.role)?;
        let now = clock::now_ms();
        let replacement = replacement_for(&key.issue, &key.role, now);
        let outposts = self.destinations(reporting, &key.issue, now)?;
        if let Selection::Place(target) =
            hosts::select(&*self.store, &outposts, key, role, Some(worker), now)?
        {
            let refreshed =
                self.store
                    .refresh_worker(key, worker, &replacement, row, target.placement(), now);
            if matches!(refreshed, Ok(true)) {
                self.store.send_reply(
                    project,
                    &key.issue,
                    &key.role,
                    "The Forge branch changed before the earlier review could be accepted. Review the commit in your new Worktree before calling `done`.",
                    now,
                )?;
            }
            if !matches!(refreshed, Err(jidoka_factory_store::Error::NoHost)) {
                return refreshed.map(drop).map_err(Reaction::from);
            }
        }
        self.waiting_issues
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.issue.clone(), crate::reconcile::WaitingIssue::Other);
        Err(Reaction::wait(format!(
            "waiting for an eligible Outpost with room to review the current Forge head for {}",
            key.issue
        )))
    }

    fn verify_evidence(
        &self,
        project: &str,
        issue: &str,
        head_tree: &str,
        req: &jidoka_domain::evidence::EvidenceRequirement,
        submitted: &[String],
    ) -> Result<(), Reaction> {
        let expected = jidoka_domain::evidence::ExpectedContext {
            project: project.to_owned(),
            issue: issue.to_owned(),
            head_tree: head_tree.to_owned(),
        };
        crate::wrq::verify(
            &*self.store,
            &*self.wrq,
            req,
            &expected,
            submitted,
            clock::now_ms(),
        )
        .map_err(|error| match error {
            crate::wrq::EvidenceError::Store(error) => Reaction::Store(error),
            crate::wrq::EvidenceError::Unavailable(why) => Reaction::wait(why),
            crate::wrq::EvidenceError::Refused(why) => Reaction::nothing(why),
        })
    }
}

fn done_step<'a>(row: &'a CourseRow, role: &str) -> Result<Option<&'a StepName>, Reaction> {
    let State::At(step) = &row.state else {
        return Ok(None);
    };
    if row.definition.worker_role_of(step) != Some(role) || legacy_merge(row, step) {
        return Err(Reaction::nothing(format!(
            "the done of the {role} Role on a Course at {}",
            step.0
        )));
    }
    Ok(Some(step))
}

const MAX_EVIDENCE_IDS: usize = 32;

pub(crate) fn merge_head_use(row: &CourseRow, step: &str, requires_evidence: bool) -> (bool, bool) {
    if !row.definition.has_factory_merge() {
        return (false, false);
    }
    let source = |outcome| {
        row.definition.steps().any(|merge| {
            row.definition
                .merge_source(&merge.name, outcome)
                .is_some_and(|source| source.0 == step)
        })
    };
    let review = source(MergeOutcome::ReturnToReview);
    (
        review,
        review || requires_evidence || source(MergeOutcome::ReturnToDevelopment),
    )
}

fn reported_head(body: &Value, review: bool) -> Result<&str, &'static str> {
    let declared = body.get("head_sha").and_then(Value::as_str);
    let pushed = body.get("pushed_head_sha").and_then(Value::as_str);
    if review && pushed.is_some() {
        return Err("done refused: a review must not publish the commit it reviews.");
    }
    if let (Some(declared), Some(pushed)) = (declared, pushed)
        && declared != pushed
    {
        return Err("done refused: `head_sha` does not match the published commit.");
    }
    let sha = if review {
        declared
    } else {
        pushed.or(declared)
    };
    sha.filter(|sha| {
        matches!(sha.len(), 40 | 64) && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
    .ok_or("done refused: supply the full published commit SHA in `head_sha`.")
}

#[test]
fn a_pushed_head_cannot_override_a_review_or_a_different_declared_head() {
    let pushed = "b".repeat(40);
    let body = serde_json::json!({"head_sha": "a".repeat(40), "pushed_head_sha": pushed});
    assert!(matches!(reported_head(&body, true), Err(why) if why.contains("must not publish")));
    assert!(matches!(reported_head(&body, false), Err(why) if why.contains("does not match")));
    let published = serde_json::json!({"head_sha": pushed, "pushed_head_sha": pushed});
    assert_eq!(reported_head(&published, false), Ok(pushed.as_str()));
}

fn parse_evidence_ids(body: &Value) -> Result<Vec<String>, String> {
    let Some(val) = body.get("evidence_json") else {
        return Ok(Vec::new());
    };
    if val.is_null() {
        return Ok(Vec::new());
    }
    let raw = val
        .as_str()
        .ok_or_else(|| "evidence_json must be a JSON string".to_owned())?;
    let ids: Vec<String> = serde_json::from_str(raw).map_err(|e| format!("evidence_json: {e}"))?;
    if ids.len() > MAX_EVIDENCE_IDS {
        return Err(format!("evidence_json exceeds {MAX_EVIDENCE_IDS} job ids"));
    }
    Ok(ids)
}

fn worker_of(body: &str) -> Option<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("worker")?.as_str().map(str::to_owned))
}

impl<S: Store + Failures + Messages + Fleet + People + Findings + Usage + Quotas> Driver<S> {
    /// Triage said which Pipeline an issue goes through, by a name: the Pipeline of that name that the layers give the issue's Project, and
    /// the Course begins at its first Step.
    fn begin(
        &self,
        worker: &WorkerId,
        issue: &str,
        outcome: &str,
    ) -> Result<Option<Advance>, Reaction> {
        let Some(pipeline) = pipelines::resolve(&*self.store, &*self.files, issue, outcome)? else {
            if let Some(project) = project_of(issue) {
                let valid = pipelines::names(&*self.store, &*self.files, issue)?;
                let reply = format!(
                    "done refused: `{outcome}` is not a configured Pipeline. Valid Pipelines: {}.",
                    valid.join(", ")
                );
                self.send_done_refusal(worker, project, issue, TRIAGE, &reply)?;
            }
            return Err(Reaction::nothing(format!(
                "Triage named {outcome:?}, which is not a Pipeline"
            )));
        };
        if pipeline.has_factory_merge()
            && let Some(project) = project_of(issue)
        {
            match pipelines::merge_evidence(&pipeline, &*self.files, project, outcome) {
                Ok(_) => {}
                Err(pipelines::EvidencePolicyError::Read(error)) => return Err(error.into()),
                Err(pipelines::EvidencePolicyError::Invalid(why)) => {
                    let reply = format!("done refused: Pipeline `{outcome}`: {why}.");
                    self.send_done_refusal(worker, project, issue, TRIAGE, &reply)?;
                    return Err(Reaction::nothing(why));
                }
            }
        }
        let course = Course::begin(&pipeline);
        Ok(Some(advance(
            issue,
            CourseRow::of(outcome, &pipeline, &course),
        )))
    }
}

/// A Worker of the Step a Course is at said it is done, with an outcome.
fn carry_on(issue: &str, row: &CourseRow, outcome: &str) -> Result<Option<Advance>, Reaction> {
    let pipeline = &row.definition;
    let mut course = row.course();
    course
        .done(pipeline, &Outcome(outcome.to_owned()))
        .map_err(|refusal| Reaction::nothing(format!("{refusal:?}: {outcome:?}")))?;
    Ok(Some(advance(issue, advanced_row(row, &course))))
}

fn advanced_row(row: &CourseRow, course: &Course) -> CourseRow {
    let mut advanced = CourseRow::of(&row.pipeline, &row.definition, course);
    advanced.legacy = row.legacy;
    advanced
}

/// The change that a Course in its new state makes: stored, and with the Worker of the Step it stands at.
fn advance(issue: &str, course: CourseRow) -> Advance {
    let next = match &course.state {
        State::At(step) if !legacy_merge(&course, step) => {
            course.definition.worker_role_of(step).map(|role| {
                (
                    role.to_owned(),
                    worker_for(issue, role, course.visits.len()),
                )
            })
        }
        // An optional Step waits for a decision, and a completed Course has no Step: neither places a Worker.
        State::At(_) | State::Deciding(_) | State::Completed => None,
    };
    // The Coordinator of the Project is asked whether an optional Step runs, with the Course that reaches it.
    let decision = match (&course.state, project_of(issue)) {
        (State::Deciding(step), Some(project)) => Some(Decision {
            project: project.to_owned(),
            step: step.0.clone(),
            body: format!(
                "The Pipeline {} of the issue {issue} reached the optional Step {}. Decide whether it runs, with `decide`.",
                course.pipeline, step.0
            ),
        }),
        _ => None,
    };
    Advance {
        issue: issue.to_owned(),
        // Every Worker of the issue ends with the Course.
        close: course.state == State::Completed,
        course,
        next,
        decision,
    }
}

/// The Course change after the Factory's mechanical merge Job ends.
///
/// # Errors
/// The Course is not at a Factory-owned merge Step or the outcome is not one of its routes.
pub fn mechanical_merge_advance(
    issue: &str,
    row: &CourseRow,
    outcome: MergeOutcome,
) -> Result<Advance, String> {
    let mut course = row.course();
    course
        .merge_done(&row.definition, outcome)
        .map_err(|why| format!("{why:?}"))?;
    Ok(advance(issue, advanced_row(row, &course)))
}

pub(crate) fn legacy_merge(row: &CourseRow, step: &StepName) -> bool {
    row.legacy
        && !row.definition.is_factory_merge(step)
        && row.definition.role_of(step) == Some("merger")
        && row.definition.outcomes_of(step).contains(&"merged")
}

#[test]
fn only_a_legacy_merger_with_a_merged_outcome_needs_recovery() {
    for outcome in ["published", "merged"] {
        let definition = pipelines::parse(&format!(
            "[[steps]]\nname = 'publish'\nrole = 'merger'\nends = ['{outcome}']"
        ))
        .unwrap();
        let mut row = CourseRow::of("docs", &definition, &Course::begin(&definition));
        let step = definition.first_step();
        assert!(!legacy_merge(&row, step));
        row.legacy = true;
        assert_eq!(legacy_merge(&row, step), outcome == "merged");
    }
}

/// The Course of an issue after a decision on its optional Step: it runs, or the Course follows the Step's route for not being run.
///
/// # Errors
/// What is wrong: the Course is not at that Step's decision, or is not one.
pub fn decided(issue: &str, row: &CourseRow, step: &str, run: bool) -> Result<Advance, String> {
    let mut course = row.course();
    if *course.state() != State::Deciding(StepName(step.to_owned())) {
        return Err(format!("the Course is not deciding the Step {step}"));
    }
    course
        .decide(&row.definition, run)
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok(advance(issue, advanced_row(row, &course)))
}

/// The Worker of the visit of a Step that a Course has reached: its id is the Factory's own, and each visit's is another.
pub fn worker_for(issue: &str, role: &str, visits: usize) -> WorkerId {
    WorkerId(format!("{role}-{visits}-{:016x}", fnv(issue)))
}

fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Why an Event moves nothing, or why it could not be looked at.
enum Reaction {
    /// The Event is not to be gone past yet: what it needs may come, and the next pass looks at it again.
    Wait {
        why: String,
        forge_visibility_since: Option<Instant>,
    },
    Nothing(String),
    Store(jidoka_factory_store::Error),
}

impl Reaction {
    fn wait(why: String) -> Self {
        Self::Wait {
            why,
            forge_visibility_since: None,
        }
    }

    fn nothing(why: impl Into<String>) -> Self {
        Self::Nothing(why.into())
    }
}

impl From<jidoka_factory_store::Error> for Reaction {
    fn from(error: jidoka_factory_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<LayerError> for Reaction {
    fn from(error: LayerError) -> Self {
        match error {
            LayerError::Store(error) => Self::Store(error),
            // A file that could not be read says nothing yet: the Event waits for it, and the layers below do not answer in its place.
            files @ LayerError::Files(_) => Self::wait(files.to_string()),
        }
    }
}

/// An Event shows the Worker it names working: the Failure of its start, if open, is over.
fn working<S: Failures>(store: &S, body: &str) -> Result<(), jidoka_factory_store::Error> {
    let said: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    said.get("worker")
        .and_then(Value::as_str)
        .map_or(Ok(()), |worker| faults::working(store, worker))
}

/// A replacement for the current Worker of an issue and Role, named by the Factory from the time.
#[must_use]
pub fn replacement_for(issue: &str, role: &str, at: i64) -> WorkerId {
    WorkerId(format!("{role}-r{at}-{:016x}", fnv(issue)))
}

/// Whether a Worker is one that [`replacement_for`] made for this issue and Role.
#[must_use]
pub fn replaces(issue: &str, role: &str, worker: &WorkerId) -> bool {
    worker
        .0
        .strip_prefix(&format!("{role}-r"))
        .and_then(|rest| rest.strip_suffix(&format!("-{:016x}", fnv(issue))))
        .is_some_and(|at| at.parse::<i64>().is_ok())
}
