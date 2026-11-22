//! A Pipeline and an issue's Course through it ([work](../../../docs/work.md#moving-a-pipeline-forward)): Steps for Roles, and routes from each
//! Step's outcomes to the next Step, back to an earlier one, or to the end. Only an explicit done with an outcome moves a Course; the
//! Coordinator's done on an optional Step means it was not run.

use std::collections::{BTreeMap, BTreeSet};

/// The name of a Step in its Pipeline.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StepName(pub String);

/// How a Step was marked done: one of the outcomes its Pipeline defines for it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Outcome(pub String);

impl Outcome {
    /// The outcome of an optional Step that the Coordinator decided not to run.
    #[must_use]
    pub fn not_run() -> Self {
        Self("not_run".to_owned())
    }
}

/// Where an outcome leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// To a Step, which may be an earlier one.
    Step(StepName),
    /// The Pipeline completes.
    End,
}

/// A Step: the Role that performs it, whether the Coordinator decides if it runs, and where each outcome leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// Its name.
    pub name: StepName,
    /// The name of the Role that performs it.
    pub role: String,
    /// Whether the Coordinator decides if it runs.
    pub optional: bool,
    /// Where each outcome leads. An optional Step has a `not_run` route.
    pub routes: BTreeMap<Outcome, Next>,
}

/// Why a Pipeline is not one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invalid {
    /// It has no Step.
    Empty,
    /// Two Steps have one name.
    Duplicate(StepName),
    /// A Step has no outcome, or an optional Step has only `not_run`: a Course that runs the Step could never leave it.
    NoRoute(StepName),
    /// A route leads to a Step that is not there.
    Dangling(StepName, StepName),
    /// An optional Step has no `not_run` route.
    NoNotRun(StepName),
    /// A Step that is not optional has a `not_run` route: only the Coordinator's decision on an optional Step means that.
    NotOptional(StepName),
    /// A Step cannot be reached from the first.
    Unreachable(StepName),
    /// No Step that a Course can reach has a route to the end.
    Endless,
    /// A Course that reaches the Step can never reach the end.
    NoWayOut(StepName),
}

/// A Pipeline: Steps, the first of which is where a Course begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pipeline {
    first: Step,
    others: Vec<Step>,
}

impl Pipeline {
    /// A Pipeline of `steps`, checked.
    ///
    /// # Errors
    /// [`Invalid`] when the Steps are not a Pipeline.
    pub fn new(steps: Vec<Step>) -> Result<Self, Invalid> {
        if steps.is_empty() {
            return Err(Invalid::Empty);
        }
        let names = names_of(&steps)?;
        for step in &steps {
            check(step, &names)?;
        }
        let mut others = steps;
        let first = others.remove(0);
        let pipeline = Self { first, others };
        pipeline.check_reach()?;
        Ok(pipeline)
    }

    /// Every Step can be reached from the first, some route of those reached leads to the end, and the end can be reached from every Step.
    /// The checks go by an index of the Steps, so that a long Pipeline costs no more than its length.
    fn check_reach(&self) -> Result<(), Invalid> {
        let index: BTreeMap<&StepName, &Step> =
            self.steps().map(|step| (&step.name, step)).collect();
        let mut reached = BTreeSet::from([&self.first.name]);
        let mut ending = false;
        let mut frontier = vec![&self.first];
        while let Some(step) = frontier.pop() {
            for next in step.routes.values() {
                match next {
                    Next::End => ending = true,
                    Next::Step(target) => {
                        if let Some(found) = index.get(target)
                            && reached.insert(target)
                        {
                            frontier.push(found);
                        }
                    }
                }
            }
        }
        if !ending {
            return Err(Invalid::Endless);
        }
        if let Some(step) = self.steps().find(|step| !reached.contains(&step.name)) {
            return Err(Invalid::Unreachable(step.name.clone()));
        }
        // The Steps from which the end can be reached: those with a route to it, and, going back along the routes, those that lead to them.
        let mut leads_to: BTreeMap<&StepName, Vec<&StepName>> = BTreeMap::new();
        let mut frontier: Vec<&StepName> = Vec::new();
        for step in self.steps() {
            for next in step.routes.values() {
                match next {
                    Next::End => frontier.push(&step.name),
                    Next::Step(target) => leads_to.entry(target).or_default().push(&step.name),
                }
            }
        }
        let mut can_end = BTreeSet::new();
        while let Some(name) = frontier.pop() {
            if can_end.insert(name) {
                frontier.extend(leads_to.get(name).into_iter().flatten());
            }
        }
        match self.steps().find(|step| !can_end.contains(&step.name)) {
            Some(step) => Err(Invalid::NoWayOut(step.name.clone())),
            None => Ok(()),
        }
    }

    /// The Steps of the Pipeline, the first first.
    pub fn steps(&self) -> impl Iterator<Item = &Step> {
        std::iter::once(&self.first).chain(&self.others)
    }

    /// The Role that performs a Step, if the Pipeline has it.
    #[must_use]
    pub fn role_of(&self, step: &StepName) -> Option<&str> {
        self.step(step).map(|step| step.role.as_str())
    }

    /// The outcomes a Step is marked done with, in order: all its routes but `not_run`, which only the Coordinator's decision means.
    #[must_use]
    pub fn outcomes_of(&self, step: &StepName) -> Vec<&str> {
        self.step(step).map_or_else(Vec::new, |step| {
            step.routes
                .keys()
                .filter(|outcome| **outcome != Outcome::not_run())
                .map(|outcome| outcome.0.as_str())
                .collect()
        })
    }

    /// The Step where a Course begins.
    #[must_use]
    pub fn first_step(&self) -> &StepName {
        &self.first.name
    }

    fn step(&self, name: &StepName) -> Option<&Step> {
        self.steps().find(|step| &step.name == name)
    }

    fn first(&self) -> &Step {
        &self.first
    }
}

/// Where a Course stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// The Step's visit is under way and awaits its done.
    At(StepName),
    /// An optional Step was reached and the Coordinator decides whether it runs.
    Deciding(StepName),
    /// The Pipeline completed: its last Step was marked done.
    Completed,
}

/// Why a Course refuses a done or a decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A done came when no visit is awaiting one.
    NotAwaitingDone,
    /// A decision came when no optional Step is awaiting one.
    NotAwaitingDecision,
    /// The outcome is not one the Step defines.
    UnknownOutcome,
}

/// An issue's Course through a Pipeline, with the visits so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Course {
    state: State,
    visits: Vec<(StepName, Outcome)>,
}

impl Course {
    /// A Course as it was stored: where it stood and the visits marked done.
    #[must_use]
    pub fn restore(state: State, visits: Vec<(StepName, Outcome)>) -> Self {
        Self { state, visits }
    }

    /// A Course that has just reached the first Step.
    #[must_use]
    pub fn begin(pipeline: &Pipeline) -> Self {
        Self {
            state: enter(pipeline.first()),
            visits: Vec::new(),
        }
    }

    /// Where the Course stands.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    // One copy, in this crate: a function this small is copied into each crate that calls it, and the copy no test there reaches is measured as uncovered.
    /// The visits that were marked done, with their outcomes, in order.
    #[must_use]
    pub fn visits(&self) -> &[(StepName, Outcome)] {
        &self.visits
    }

    /// Mark the visit under way done with an outcome: the Course follows the Step's route for it.
    ///
    /// # Errors
    /// [`Refusal`] when no visit awaits a done, or the Step has no such outcome.
    pub fn done(&mut self, pipeline: &Pipeline, outcome: &Outcome) -> Result<(), Refusal> {
        let name = match &self.state {
            State::At(name) => name.clone(),
            State::Deciding(_) | State::Completed => return Err(Refusal::NotAwaitingDone),
        };
        if *outcome == Outcome::not_run() {
            return Err(Refusal::UnknownOutcome);
        }
        self.follow(pipeline, &name, outcome)
    }

    /// The Coordinator's decision on an optional Step: run it, or not, which is the Step's `not_run` outcome.
    ///
    /// # Errors
    /// [`Refusal::NotAwaitingDecision`] when no optional Step awaits one.
    pub fn decide(&mut self, pipeline: &Pipeline, run: bool) -> Result<(), Refusal> {
        let State::Deciding(name) = &self.state else {
            return Err(Refusal::NotAwaitingDecision);
        };
        let name = name.clone();
        if run {
            self.state = State::At(name);
            return Ok(());
        }
        self.follow(pipeline, &name, &Outcome::not_run())
    }

    fn follow(
        &mut self,
        pipeline: &Pipeline,
        name: &StepName,
        outcome: &Outcome,
    ) -> Result<(), Refusal> {
        let step = pipeline.step(name).ok_or(Refusal::NotAwaitingDone)?;
        let next = step.routes.get(outcome).ok_or(Refusal::UnknownOutcome)?;
        self.visits.push((name.clone(), outcome.clone()));
        self.state = match next {
            Next::End => State::Completed,
            Next::Step(target) => pipeline.step(target).map_or(State::Completed, enter),
        };
        Ok(())
    }
}

/// The default Pipeline, `dev`: plan, then development and review as often as review sends the work back, then merge.
///
/// # Panics
/// Never: the Steps are fixed and a test holds them to [`Pipeline::new`].
#[must_use]
pub fn dev() -> Pipeline {
    let step = |name: &str, role: &str, routes: &[(&str, Option<&str>)]| Step {
        name: StepName(name.to_owned()),
        role: role.to_owned(),
        optional: false,
        routes: routes
            .iter()
            .map(|(outcome, next)| {
                (
                    Outcome((*outcome).to_owned()),
                    next.map_or(Next::End, |next| Next::Step(StepName(next.to_owned()))),
                )
            })
            .collect(),
    };
    Pipeline {
        first: step("plan", "planner", &[("planned", Some("develop"))]),
        others: vec![
            step("develop", "developer", &[("done", Some("review"))]),
            step(
                "review",
                "reviewer",
                &[
                    ("approved", Some("merge")),
                    ("changes_requested", Some("develop")),
                ],
            ),
            step("merge", "merger", &[("merged", None)]),
        ],
    }
}

fn enter(step: &Step) -> State {
    if step.optional {
        State::Deciding(step.name.clone())
    } else {
        State::At(step.name.clone())
    }
}

fn names_of(steps: &[Step]) -> Result<BTreeSet<StepName>, Invalid> {
    let mut names = BTreeSet::new();
    for step in steps {
        if !names.insert(step.name.clone()) {
            return Err(Invalid::Duplicate(step.name.clone()));
        }
    }
    Ok(names)
}

/// One Step is sound: it has a route, a `not_run` route exactly when it is optional, and routes to Steps that are there.
fn check(step: &Step, names: &BTreeSet<StepName>) -> Result<(), Invalid> {
    if step.routes.is_empty() {
        return Err(Invalid::NoRoute(step.name.clone()));
    }
    let not_run = step.routes.contains_key(&Outcome::not_run());
    if step.optional && !not_run {
        return Err(Invalid::NoNotRun(step.name.clone()));
    }
    if step.optional && step.routes.len() == 1 {
        return Err(Invalid::NoRoute(step.name.clone()));
    }
    if !step.optional && not_run {
        return Err(Invalid::NotOptional(step.name.clone()));
    }
    for next in step.routes.values() {
        if let Next::Step(target) = next
            && !names.contains(target)
        {
            return Err(Invalid::Dangling(step.name.clone(), target.clone()));
        }
    }
    Ok(())
}
