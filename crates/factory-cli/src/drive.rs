//! Moving Courses: the Factory reads what the Agents of an Outpost said was done, and moves the issue's Course along its Pipeline, which
//! places the Worker of the next Step ([work](../../../docs/work.md#moving-a-pipeline-forward)).
//!
//! Only an explicit done moves a Course ([ADR 0004](../../../docs/adr/0004-only-an-explicit-done-advances-a-pipeline.md)): an Outpost
//! reports it as an `agent_done` Event, and the done of Triage names the Pipeline. Each Event is looked at once, in order, and the place
//! looked at is moved in the same transaction as what the Event changed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::layers::{Files, LayerError, NoFiles, project_of, resolve};
use crate::outposts::Outposts;
use crate::pipelines;
use jidoka_domain::pipeline::{Course, Outcome, Pipeline, State, StepName};
use jidoka_factory_store::{
    Advance, CourseRow, Decision, Event, Failures, Findings, Fleet, Messages, People, Store,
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
}

impl<S: Store + Failures + Messages + Fleet + People + Findings> Driver<S> {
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
        }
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
        let looked = crate::silence::sweep(&*self.store, &*self.limits_files, &outposts, now)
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

    /// What an Event says of what the Factory keeps: an Agent that could not be started is a Failure, a Worker that says it is done is a Worker
    /// whose Agent runs, and an Agent that asks is a Decision request.
    fn note(&self, outpost: &str, event: &Event) -> Result<(), jidoka_factory_store::Error> {
        match event.kind.as_str() {
            "worker_start_failed" => faults::start_failed(&*self.store, &event.body),
            "host_fault" => faults::host_faulted(&*self.store, outpost, &event.body, event.at),
            "host_clear" => faults::host_cleared(&*self.store, outpost, &event.body, event.at),
            "agent_asked" => {
                working(&*self.store, &event.body)?;
                crate::asks::asked(&*self.store, &event.body).map(drop)
            }
            "agent_done" | "worker_started" | "worker_status" => working(&*self.store, &event.body),
            "worker_exited" => {
                if let Some(worker) = serde_json::from_str::<serde_json::Value>(&event.body)
                    .ok()
                    .and_then(|v| v.get("worker")?.as_str().map(|s| WorkerId(s.to_owned())))
                {
                    crate::coordinator::restart_on_exit(&*self.store, &worker, event.at)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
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
            None if key.role == TRIAGE => {
                Ok(self.begin(&key.issue, outcome)?.map(|adv| (adv, None)))
            }
            None => Err(Reaction::nothing(format!(
                "the done of {} on an issue with no Course",
                worker.0
            ))),
            Some(row) => self.carry_on_with_findings(&key.issue, &key.role, &row, outcome, &body),
        }
    }

    fn carry_on_with_findings(
        &self,
        issue: &str,
        role: &str,
        row: &CourseRow,
        outcome: &str,
        body: &Value,
    ) -> Result<Option<(Advance, Option<jidoka_factory_store::FindingsCommit>)>, Reaction> {
        let map_err = |err: crate::findings::FindingsError| match err {
            crate::findings::FindingsError::Store(e) => Reaction::Store(e),
            crate::findings::FindingsError::Invalid(msg) => Reaction::nothing(msg),
            crate::findings::FindingsError::Unanswered { missing_ids } => Reaction::nothing(
                format!("unanswered open blocking Findings: {missing_ids:?}"),
            ),
        };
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
        let gate = match &step_name {
            Some(step) => pipelines::step_gate(&*self.files, issue, &row.pipeline, step)?,
            None => None,
        };
        let payload = crate::findings::parse_event_payload(body)
            .map_err(Reaction::nothing)?
            .unwrap_or_default();
        let (computed, commit) = match &step_name {
            Some(step) => {
                let (out, c) = crate::findings::plan_done_findings(
                    &*self.store,
                    issue,
                    step,
                    role,
                    gate.as_ref(),
                    &payload,
                    crate::findings::DISPUTE_LIMIT,
                )
                .map_err(map_err)?;
                (out, Some(c))
            }
            None => (None, None),
        };
        let effective = computed.as_ref().map_or(outcome, |o| o.0.as_str());
        let next = carry_on(issue, row, effective)?;
        Ok(next.map(|adv| (adv, commit)))
    }
}

impl<S: Store + Failures + Messages + Fleet + People + Findings> Driver<S> {
    /// Triage said which Pipeline an issue goes through, by a name: the Pipeline of that name that the layers give the issue's Project, and
    /// the Course begins at its first Step.
    fn begin(&self, issue: &str, outcome: &str) -> Result<Option<Advance>, Reaction> {
        let Some(pipeline) = pipelines::resolve(&*self.store, &*self.files, issue, outcome)? else {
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
