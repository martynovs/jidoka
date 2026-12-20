//! Moving Courses: the Factory reads what the Agents of an Outpost said was done, and moves the issue's Course along its Pipeline, which
//! places the Worker of the next Step ([work](../../../docs/work.md#moving-a-pipeline-forward)).
//!
//! Only an explicit done moves a Course ([ADR 0004](../../../docs/adr/0004-only-an-explicit-done-advances-a-pipeline.md)): an Outpost
//! reports it as an `agent_done` Event, and the done of Triage names the Pipeline. Each Event is looked at once, in order, and the place
//! looked at is moved in the same transaction as what the Event changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use crate::layers::{Files, LayerError, NoFiles, project_of, resolve};
use crate::outposts::Outposts;
use crate::pipelines;
use jidoka_domain::pipeline::{Course, Outcome, Pipeline, State, StepName};
use jidoka_factory_store::{
    Advance, CourseRow, Decision, Event, Failures, Findings, Fleet, Messages, People, Store, Usage,
    WorkerId,
};
use serde_json::Value;

use crate::clock;
use crate::faults;
use crate::poll::TRIAGE;

const PAGE: u32 = 100;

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
    /// Where each Outpost's stream waited at the last pass that did, and why.
    waiting: Mutex<BTreeMap<String, (u64, String)>>,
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

impl<S: Store + Failures + Messages + Fleet + People + Findings + Usage> Driver<S> {
    /// A driver of the Courses that the Agents of `outposts` move.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: Vec<String>) -> Self {
        Self {
            store,
            outposts: Outposts::fixed(outposts),
            files: Arc::new(NoFiles),
            limits_files: Arc::new(NoFiles),
            waiting: Mutex::new(BTreeMap::new()),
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
    pub fn pass(&self) -> (Vec<Skipped>, Option<jidoka_factory_store::Error>) {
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
        // The Workers on a Host that has stayed faulty past their Role's slow threshold are replaced where there is room.
        if let Err(error) = crate::hosts::replace(
            &*self.store,
            &*self.limits_files,
            &outposts,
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
            crate::silence::respond_to_silent(
                &*self.store,
                &mut seen,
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
            crate::reconcile::sweep(
                &*self.store,
                &*self.limits_files,
                &outposts,
                &waiting_issues,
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
        loop {
            let after = self.store.driven(outpost)?;
            let events = self.store.outpost_events(outpost, after, PAGE)?;
            if events.is_empty() {
                self.waiting
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .remove(outpost);
                return Ok(());
            }
            for event in &events {
                self.note(outpost, event)?;
                let reacted = self.react(event);
                let waiting_issue = reacted
                    .as_ref()
                    .ok()
                    .and_then(|c| c.as_ref().map(|(a, _)| a.issue.clone()));
                let outcome = match reacted.and_then(|opt| match opt {
                    Some((advance, pending)) => self
                        .runnable(outpost, Some(advance))
                        .map(|adv| adv.map(|a| (a, pending))),
                    None => Ok(None),
                }) {
                    Ok(outcome) => outcome,
                    Err(Reaction::Nothing(why)) => {
                        skipped.push(Skipped {
                            outpost: outpost.to_owned(),
                            seq: event.seq,
                            why,
                            again: false,
                        });
                        None
                    }
                    Err(Reaction::Wait(why)) => {
                        if let Some(issue) = waiting_issue {
                            self.waiting_issues
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .entry(issue)
                                .or_insert(crate::reconcile::WaitingIssue::Other);
                        }
                        let before = self
                            .waiting
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .insert(outpost.to_owned(), (event.seq, why.clone()));
                        skipped.push(Skipped {
                            outpost: outpost.to_owned(),
                            seq: event.seq,
                            again: before == Some((event.seq, why.clone())),
                            why,
                        });
                        return Ok(());
                    }
                    Err(Reaction::Store(error)) => return Err(error),
                };
                let (change, pending) = outcome.map_or((None, None), |(a, p)| (Some(a), p));
                self.apply(
                    outpost,
                    event.seq,
                    change.as_ref(),
                    pending.as_ref(),
                    skipped,
                )?;
            }
        }
    }

    /// A change that places the Worker of a Step only when the Outpost says it can run the kind of Agent of the Step's Role. An Outpost that has
    /// said nothing is waited for, with the Events after the one that needs it; one that says what it runs, and not this kind, is not.
    fn runnable(
        &self,
        outpost: &str,
        change: Option<Advance>,
    ) -> Result<Option<Advance>, Reaction> {
        let Some((role, worker)) = change.as_ref().and_then(|change| change.next.as_ref()) else {
            return Ok(change);
        };
        let issue = change.as_ref().map_or("", |change| change.issue.as_str());
        let resolved = resolve(&*self.store, &*self.files, issue, role)?;
        let kind = resolved.kind.name();
        let said = self.store.kinds(outpost)?;
        if said.iter().any(|said| said == kind) {
            self.on_a_host(outpost, issue, worker, role, resolved.fast_after)?;
            self.waiting_issues
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(issue);
            return Ok(change);
        }
        let why =
            format!("the Outpost does not advertise {kind}, the kind of Agent of the {role} Role");
        // An Outpost that has said nothing is not up yet: the Event waits for it. One that says what it runs, and not this, is not going to
        // run it: that is the configuration of a Role, and one Project's must not stop the Events of the others, so the Event is gone past.
        Err(if said.is_empty() {
            Reaction::Wait(why)
        } else {
            Reaction::nothing(why)
        })
    }

    /// The Worker of a Step goes on the Host of the Outpost that takes new work of its Role, the one with the lowest name; an Outpost that
    /// says no Hosts places it on none. When no Host takes it the Event waits, as it does for a kind of Agent, and is looked at again.
    fn on_a_host(
        &self,
        outpost: &str,
        issue: &str,
        worker: &WorkerId,
        role: &str,
        fast: i64,
    ) -> Result<(), Reaction> {
        let Some(hosts) = crate::hosts::restore(&*self.store, &*self.limits_files, outpost)? else {
            return Ok(());
        };
        let Some(host) = hosts.place(fast, clock::now_ms()) else {
            self.waiting_issues
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(
                    issue.to_owned(),
                    crate::reconcile::WaitingIssue::Host {
                        outpost: outpost.to_owned(),
                        fast_after: fast,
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
            return Err(Reaction::Wait(why));
        };
        self.store.bind(worker, outpost, &host)?;
        Ok(())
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
        skipped: &mut Vec<Skipped>,
    ) -> Result<(), jidoka_factory_store::Error> {
        let now = clock::now_ms();
        let advanced = self
            .store
            .advance_with_findings(outpost, seq, change, pending, now);
        // A Coordinator that was idle is asked: its time to answer starts now.
        if advanced.is_ok() {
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
                self.store.advance(outpost, seq, None, clock::now_ms())
            }
            other => other,
        }
    }

    /// What one Event changes: nothing for an Event that is not a done, or a done that moves no Course.
    fn react(
        &self,
        event: &Event,
    ) -> Result<Option<(Advance, Option<jidoka_factory_store::FindingsCommit>)>, Reaction> {
        if event.kind != "agent_done" {
            return Ok(None);
        }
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
        let existing = self.store.course(&key.issue)?;
        match existing {
            None if key.role == TRIAGE => Ok(self
                .begin(&worker, &key.issue, outcome)?
                .map(|adv| (adv, None))),
            None => Err(Reaction::nothing(format!(
                "the done of {} on an issue with no Course",
                worker.0
            ))),
            Some(row) => {
                self.carry_on_with_findings(&worker, &key.issue, &key.role, &row, outcome, &body)
            }
        }
    }

    fn carry_on_with_findings(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        row: &CourseRow,
        outcome: &str,
        body: &Value,
    ) -> Result<Option<(Advance, Option<jidoka_factory_store::FindingsCommit>)>, Reaction> {
        let step_name = match row.course().state() {
            State::At(step) => {
                if row.definition.role_of(step) != Some(role) {
                    return Err(Reaction::nothing(format!(
                        "the done of the {role} Role on a Course at {}",
                        step.0
                    )));
                }
                Some(step.0.clone())
            }
            _ => None,
        };
        if let Some(step) = &step_name {
            self.verify_step_evidence(worker, issue, role, &row.pipeline, step, body)?;
        }
        let gate = match &step_name {
            Some(step) => pipelines::step_gate(&*self.files, issue, &row.pipeline, step)?,
            None => None,
        };
        let payload = crate::findings::parse_event_payload(body)
            .map_err(Reaction::nothing)?
            .unwrap_or_default();
        let (computed, commit) = match &step_name {
            Some(step) => {
                self.plan_step_findings(worker, issue, role, step, gate.as_ref(), &payload)?
            }
            None => (None, None),
        };
        let effective = computed.as_ref().map_or(outcome, |o| o.0.as_str());
        match carry_on(issue, row, effective) {
            Ok(next) => Ok(next.map(|adv| (adv, commit))),
            Err(Reaction::Nothing(why)) => {
                if let (Some(project), Some(step)) = (project_of(issue), &step_name) {
                    let valid = row.definition.outcomes_of(&StepName(step.clone()));
                    let reply = format!(
                        "done refused: outcome `{effective}` is not valid for Step `{step}`. Valid outcomes: {}.",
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

    fn verify_step_evidence(
        &self,
        worker: &WorkerId,
        issue: &str,
        role: &str,
        pipeline: &str,
        step: &str,
        body: &Value,
    ) -> Result<(), Reaction> {
        let Some(req) = pipelines::step_evidence(&*self.files, issue, pipeline, step)? else {
            return Ok(());
        };
        let Some((project, number)) = issue.rsplit_once('#') else {
            return Err(Reaction::nothing(format!(
                "evidence required on malformed issue id {issue:?}"
            )));
        };
        let submitted = match parse_evidence_ids(body) {
            Ok(ids) => ids,
            Err(err) => {
                return self.refuse_evidence(
                    worker,
                    project,
                    issue,
                    role,
                    &format!("done refused: {err}"),
                );
            }
        };
        let title = self
            .store
            .issue(issue)?
            .map_or_else(String::new, |row| row.title);
        let branch = crate::brief::branch_of(number, &title);
        let head_tree = match self.branches.head_tree(project, &branch) {
            Ok(Some(tree)) => tree,
            Ok(None) => {
                return self.refuse_evidence(
                    worker,
                    project,
                    issue,
                    role,
                    &format!(
                        "done refused: branch `{branch}` does not exist on the Forge yet. Push your commits with `push`, run the required wrq job(s) ({}), and call `done` again.",
                        req.jobs.join(", ")
                    ),
                );
            }
            Err(why) => return Err(Reaction::Wait(format!("forge_branch_tree: {why}"))),
        };
        let now = clock::now_ms();
        let mut records = BTreeMap::new();
        let mut wrq_answered = false;
        let unique_ids: BTreeSet<&str> = submitted.iter().map(String::as_str).collect();
        for id in unique_ids {
            if !crate::wrq::valid_job_id(id) {
                continue;
            }
            match self.wrq.get_job(id) {
                Ok(rec) => {
                    wrq_answered = true;
                    records.insert(id.to_owned(), rec);
                }
                Err(crate::wrq::WrqError::NotFound(_)) => {
                    wrq_answered = true;
                }
                Err(err) => {
                    faults::wrq_down(
                        &*self.store,
                        self.wrq.name(),
                        project,
                        &err.to_string(),
                        now,
                    )?;
                    return Err(Reaction::Wait(format!("wrq_unavailable: {err}")));
                }
            }
        }
        if wrq_answered {
            faults::wrq_cleared(&*self.store, self.wrq.name(), now)?;
        }
        let expected = jidoka_domain::evidence::ExpectedContext {
            project: project.to_owned(),
            issue: issue.to_owned(),
            head_tree,
        };
        if let Err(mismatches) =
            jidoka_domain::evidence::verify_evidence(&req, &expected, &submitted, &records)
        {
            let reply = jidoka_domain::evidence::format_refusal(&mismatches);
            return self.refuse_evidence(worker, project, issue, role, &reply);
        }
        Ok(())
    }

    fn refuse_evidence(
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
        Err(Reaction::nothing(format!(
            "evidence refused for {issue} ({role})"
        )))
    }
}

const MAX_EVIDENCE_IDS: usize = 32;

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

impl<S: Store + Failures + Messages + Fleet + People + Findings + Usage> Driver<S> {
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
        let course = Course::begin(&pipeline);
        Ok(Some(advance(issue, outcome, &pipeline, &course)))
    }
}

/// A Worker of the Step a Course is at said it is done, with an outcome.
fn carry_on(issue: &str, row: &CourseRow, outcome: &str) -> Result<Option<Advance>, Reaction> {
    let pipeline = &row.definition;
    let mut course = row.course();
    course
        .done(pipeline, &Outcome(outcome.to_owned()))
        .map_err(|refusal| Reaction::nothing(format!("{refusal:?}: {outcome:?}")))?;
    Ok(Some(advance(issue, &row.pipeline, pipeline, &course)))
}

/// The change that a Course in its new state makes: stored, and with the Worker of the Step it stands at.
fn advance(issue: &str, pipeline_name: &str, pipeline: &Pipeline, course: &Course) -> Advance {
    let next = match course.state() {
        State::At(step) => pipeline.role_of(step).map(|role| {
            (
                role.to_owned(),
                worker_for(issue, role, course.visits().len()),
            )
        }),
        // An optional Step waits for a decision, and a completed Course has no Step: neither places a Worker.
        State::Deciding(_) | State::Completed => None,
    };
    // The Coordinator of the Project is asked whether an optional Step runs, with the Course that reaches it.
    let decision = match (course.state(), project_of(issue)) {
        (State::Deciding(step), Some(project)) => Some(Decision {
            project: project.to_owned(),
            step: step.0.clone(),
            body: format!(
                "The Pipeline {pipeline_name} of the issue {issue} reached the optional Step {}. Decide whether it runs, with `decide`.",
                step.0
            ),
        }),
        _ => None,
    };
    Advance {
        issue: issue.to_owned(),
        course: CourseRow::of(pipeline_name, pipeline, course),
        next,
        // Every Worker of the issue ends with the Course.
        close: *course.state() == State::Completed,
        decision,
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
    Ok(advance(issue, &row.pipeline, &row.definition, &course))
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
    Wait(String),
    Nothing(String),
    Store(jidoka_factory_store::Error),
}

impl Reaction {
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
            files @ LayerError::Files(_) => Self::Wait(files.to_string()),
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

/// The Worker that a person replaces the current one of an issue and Role with: its id is the Factory's own, made from the time.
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
