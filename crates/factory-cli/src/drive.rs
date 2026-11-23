//! Moving Courses: the Factory reads what the Agents of an Outpost said was done, and moves the issue's Course along its Pipeline, which
//! places the Worker of the next Step ([work](../../../docs/work.md#moving-a-pipeline-forward)).
//!
//! Only an explicit done moves a Course ([ADR 0004](../../../docs/adr/0004-only-an-explicit-done-advances-a-pipeline.md)): an Outpost
//! reports it as an `agent_done` Event, and the done of Triage names the Pipeline. Each Event is looked at once, in order, and the place
//! looked at is moved in the same transaction as what the Event changed.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::layers::{Files, LayerError, NoFiles, project_of, resolve};
use crate::pipelines;
use jidoka_domain::pipeline::{Course, Outcome, Pipeline, State, StepName};
use jidoka_factory_store::{
    Advance, CourseRow, Decision, Event, Failures, Messages, Store, WorkerId,
};
use serde_json::{Value, json};

use crate::clock;
use crate::faults;
use crate::poll::TRIAGE;

const PAGE: u32 = 100;

/// The Pipeline a Course is following: the one it was begun with, as its state keeps it, so that a layer changing a Pipeline does not change
/// the Courses already begun on it; a Course stored without one follows the Pipeline of the code of its name.
#[must_use]
pub fn pipeline_of(row: &CourseRow) -> Option<Pipeline> {
    snapshot(&row.state)
        .and_then(|text| pipelines::parse(&text).ok())
        .or_else(|| pipelines::built_in().remove(&row.pipeline))
}

/// The Pipeline a stored Course was begun with, as the text of the layer it came from.
fn snapshot(state: &str) -> Option<String> {
    let value: Value = serde_json::from_str(state).ok()?;
    value.get("definition").map(Value::to_string)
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
    outposts: Vec<String>,
    files: Arc<dyn Files>,
    /// The same files, remembered, for the limits of Workers that are looked at every pass.
    limits_files: Arc<dyn Files>,
    /// Where each Outpost's stream waited at the last pass that did, and why.
    waiting: Mutex<BTreeMap<String, (u64, String)>>,
}

impl<S: Store + Failures + Messages> Driver<S> {
    /// A driver of the Courses that the Agents of `outposts` move.
    #[must_use]
    pub fn new(store: Arc<S>, outposts: Vec<String>) -> Self {
        Self {
            store,
            outposts,
            files: Arc::new(NoFiles),
            limits_files: Arc::new(NoFiles),
            waiting: Mutex::new(BTreeMap::new()),
        }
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
        if let Err(error) = faults::sweep_replaced(&*self.store) {
            return (skipped, Some(error));
        }

        for outpost in &self.outposts {
            if let Err(error) = self.drive(outpost, &mut skipped) {
                return (skipped, Some(error));
            }
        }
        // A Course that reached an optional Step has asked the Coordinator, which has a Worker from then on.
        if let Err(error) = crate::coordinator::ensure_where_waiting(&*self.store, clock::now_ms())
        {
            return (skipped, Some(error));
        }
        // After the Events: what they said of the Workers is noted before the Workers are looked at.
        let looked = crate::silence::sweep(
            &*self.store,
            &*self.limits_files,
            &self.outposts,
            clock::now_ms(),
        );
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
                self.note(event)?;
                let change = match self
                    .react(event)
                    .and_then(|change| self.runnable(outpost, change))
                {
                    Ok(change) => change,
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
                self.apply(outpost, event.seq, change.as_ref(), skipped)?;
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
        let Some((role, _)) = change.as_ref().and_then(|change| change.next.as_ref()) else {
            return Ok(change);
        };
        let issue = change.as_ref().map_or("", |change| change.issue.as_str());
        let kind = resolve(&*self.store, &*self.files, issue, role)?
            .kind
            .name();
        let said = self.store.kinds(outpost)?;
        if said.iter().any(|said| said == kind) {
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

    /// What an Event says of what the Factory keeps: an Agent that could not be started is a Failure, a Worker that says it is done is a Worker
    /// whose Agent runs, and an Agent that asks is a Decision request.
    fn note(&self, event: &Event) -> Result<(), jidoka_factory_store::Error> {
        match event.kind.as_str() {
            "worker_start_failed" => faults::start_failed(&*self.store, &event.body),
            "agent_asked" => {
                working(&*self.store, &event.body)?;
                crate::asks::asked(&*self.store, &event.body).map(drop)
            }
            "agent_done" | "worker_started" | "worker_status" => working(&*self.store, &event.body),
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
        skipped: &mut Vec<Skipped>,
    ) -> Result<(), jidoka_factory_store::Error> {
        let now = clock::now_ms();
        let advanced = self.store.advance(outpost, seq, change, now);
        // A Coordinator that was idle is asked: its time to answer starts now.
        if advanced.is_ok()
            && let Some(decision) = change.and_then(|change| change.decision.as_ref())
        {
            crate::coordinator::wake(&*self.store, &decision.project, now)?;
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
    fn react(&self, event: &Event) -> Result<Option<Advance>, Reaction> {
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
            None if key.role == TRIAGE => self.begin(&key.issue, outcome),
            None => Err(Reaction::nothing(format!(
                "the done of {} on an issue with no Course",
                worker.0
            ))),
            Some(row) => carry_on(&key.issue, &key.role, &row, outcome),
        }
    }
}

impl<S: Store + Failures + Messages> Driver<S> {
    /// Triage said which Pipeline an issue goes through, by a name: the Pipeline of that name that the layers give the issue's Project, and
    /// the Course begins at its first Step.
    fn begin(&self, issue: &str, outcome: &str) -> Result<Option<Advance>, Reaction> {
        let Some((pipeline, text)) =
            pipelines::resolve(&*self.store, &*self.files, issue, outcome)?
        else {
            return Err(Reaction::nothing(format!(
                "Triage named {outcome:?}, which is not a Pipeline"
            )));
        };
        let course = Course::begin(&pipeline);
        Ok(Some(advance(issue, outcome, &pipeline, &text, &course)))
    }
}

/// A Worker of the Step a Course is at said it is done, with an outcome.
fn carry_on(
    issue: &str,
    role: &str,
    row: &CourseRow,
    outcome: &str,
) -> Result<Option<Advance>, Reaction> {
    let pipeline = pipeline_of(row).ok_or_else(|| {
        Reaction::nothing(format!(
            "a Course of {:?}, which is not a Pipeline",
            row.pipeline
        ))
    })?;
    let mut course = from_json(&row.state).map_err(Reaction::nothing)?;
    if let State::At(step) = course.state()
        && pipeline.role_of(step) != Some(role)
    {
        return Err(Reaction::nothing(format!(
            "the done of the {role} Role on a Course at {}",
            step.0
        )));
    }
    course
        .done(&pipeline, &Outcome(outcome.to_owned()))
        .map_err(|refusal| Reaction::nothing(format!("{refusal:?}: {outcome:?}")))?;
    let text = snapshot(&row.state).unwrap_or_else(|| pipelines::body(&pipeline));
    Ok(Some(advance(
        issue,
        &row.pipeline,
        &pipeline,
        &text,
        &course,
    )))
}

/// The change that a Course in its new state makes: stored, and with the Worker of the Step it stands at.
fn advance(
    issue: &str,
    pipeline_name: &str,
    pipeline: &Pipeline,
    definition: &str,
    course: &Course,
) -> Advance {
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
        course: CourseRow {
            pipeline: pipeline_name.to_owned(),
            state: to_json_with(course, definition),
        },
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
    let pipeline = pipeline_of(row)
        .ok_or_else(|| format!("a Course of {:?}, which is not a Pipeline", row.pipeline))?;
    let mut course = from_json(&row.state)?;
    if *course.state() != State::Deciding(StepName(step.to_owned())) {
        return Err(format!("the Course is not deciding the Step {step}"));
    }
    course
        .decide(&pipeline, run)
        .map_err(|refusal| format!("{refusal:?}"))?;
    let text = snapshot(&row.state).unwrap_or_else(|| pipelines::body(&pipeline));
    Ok(advance(issue, &row.pipeline, &pipeline, &text, &course))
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

/// The state of a Course and its visits, as the store keeps them.
fn course_parts(course: &Course) -> (Value, Vec<Value>) {
    let state = match course.state() {
        State::At(step) => json!({"at": step.0}),
        State::Deciding(step) => json!({"deciding": step.0}),
        State::Completed => json!("completed"),
    };
    let visits: Vec<Value> = course
        .visits()
        .iter()
        .map(|(step, outcome)| json!([step.0, outcome.0]))
        .collect();
    (state, visits)
}

/// A Course from what the store keeps of it.
///
/// # Errors
/// What is wrong with the text.
pub fn from_json(text: &str) -> Result<Course, String> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| format!("a Course that is not JSON: {error}"))?;
    let state = match value.get("state") {
        Some(Value::String(done)) if done == "completed" => State::Completed,
        Some(state) => match (state.get("at"), state.get("deciding")) {
            (Some(Value::String(step)), None) => State::At(StepName(step.clone())),
            (None, Some(Value::String(step))) => State::Deciding(StepName(step.clone())),
            _ => return Err(format!("a Course in a state that is not one: {state}")),
        },
        None => return Err("a Course without a state".to_owned()),
    };
    let visits = value
        .get("visits")
        .and_then(Value::as_array)
        .ok_or("a Course without visits")?
        .iter()
        .map(|visit| match visit.as_array().map(Vec::as_slice) {
            Some([Value::String(step), Value::String(outcome)]) => {
                Ok((StepName(step.clone()), Outcome(outcome.clone())))
            }
            _ => Err(format!(
                "a visit that is not a Step and an outcome: {visit}"
            )),
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Course::restore(state, visits))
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

/// A Course as the store keeps it, with the Pipeline it follows as the text of the layer that gave it.
fn to_json_with(course: &Course, definition: &str) -> String {
    let (state, visits) = course_parts(course);
    let definition: Option<Value> = serde_json::from_str(definition).ok();
    json!({"state": state, "visits": visits, "definition": definition}).to_string()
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
