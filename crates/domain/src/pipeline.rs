//! A Pipeline and an issue's Course through it ([work](../../../docs/work.md#moving-a-pipeline-forward)): Steps for Roles, and routes from each
//! Step's outcomes to the next Step, back to an earlier one, or to the end. A Course advances on a Worker's done, a Coordinator's decision,
//! or the Factory's mechanical merge outcome.

use std::borrow::Borrow;
use std::collections::{BTreeMap, BTreeSet};

/// The name of a Step in its Pipeline.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct StepName(pub String);

/// How a Step was marked done: one of the outcomes its Pipeline defines for it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Outcome(pub String);

impl Outcome {
    const NOT_RUN: &str = "not_run";

    /// Whether this visit records that the Coordinator skipped an optional Step.
    #[must_use]
    pub fn was_skipped(&self) -> bool {
        self.0 == Self::NOT_RUN
    }

    /// The outcome of an optional Step that the Coordinator decided not to run.
    #[must_use]
    pub fn not_run() -> Self {
        Self(Self::NOT_RUN.to_owned())
    }
}

impl Borrow<str> for Outcome {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// The Factory's outcome for a mechanical merge visit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MergeOutcome {
    /// The Forge confirmed the merge.
    Merged,
    /// The work needs development before it can be reviewed again.
    ReturnToDevelopment,
    /// The candidate needs a new review.
    ReturnToReview,
}

impl MergeOutcome {
    /// The outcome key in a Pipeline's routes and the Course's visits.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Merged => "merged",
            Self::ReturnToDevelopment => "return_to_development",
            Self::ReturnToReview => "return_to_review",
        }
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
    /// Its Role, including the Role whose settings apply to a mechanical merge.
    pub role: String,
    /// Whether the Coordinator decides if it runs.
    pub optional: bool,
    /// Whether the Factory performs the merge without a Worker.
    pub factory_merge: bool,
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
    /// A Factory-owned merge Step cannot be optional.
    OptionalFactoryMerge(StepName),
    /// A Factory-owned merge Step must end on `merged` and return to distinct development and review Steps, with no additional outcomes.
    InvalidFactoryMergeRoutes(StepName),
    /// The merge Step can only be entered by an approving outcome of its review Step.
    MissingMergeApproval(StepName),
    /// A merge can be reached without the required development Step.
    MergeWithoutDevelopment(StepName),
    /// A route ends a Pipeline that requires a Factory merge before it reaches that merge.
    EndsWithoutMerge(StepName),
    /// A Pipeline can have only one Factory-owned merge Step.
    MultipleFactoryMerges,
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
        if let Some(merge) = pipeline.steps().find(|step| step.factory_merge) {
            pipeline.check_merge_entry(&merge.name)?;
        }
        Ok(pipeline)
    }

    fn check_merge_entry(&self, merge: &StepName) -> Result<(), Invalid> {
        if let Some(ends) = self.steps().find(|step| {
            &step.name != merge && step.routes.values().any(|next| matches!(next, Next::End))
        }) {
            return Err(Invalid::EndsWithoutMerge(ends.name.clone()));
        }
        let review = self.merge_source(merge, MergeOutcome::ReturnToReview);
        let development = self.merge_source(merge, MergeOutcome::ReturnToDevelopment);
        if !self.steps().any(|step| {
            Some(&step.name) == review
                && step
                    .routes
                    .keys()
                    .any(|outcome| self.approves_merge(merge, outcome))
        }) || self.steps().any(|step| {
            step.routes.iter().any(|(outcome, next)| {
                matches!(next, Next::Step(target) if target == merge)
                    && (Some(&step.name) != review || outcome.was_skipped())
            })
        }) {
            return Err(Invalid::MissingMergeApproval(merge.clone()));
        }

        let mut visited = BTreeSet::new();
        let mut frontier = vec![self.first_step()];
        while let Some(step) = frontier.pop() {
            if !visited.insert(step) {
                continue;
            }
            if step == merge {
                return Err(Invalid::MergeWithoutDevelopment(merge.clone()));
            }
            if let Some(step) = self.step(step) {
                frontier.extend(step.routes.iter().filter_map(|(outcome, next)| {
                    if Some(&step.name) == development && !outcome.was_skipped() {
                        return None;
                    }
                    match next {
                        Next::Step(target) => Some(target),
                        Next::End => None,
                    }
                }));
            }
        }
        Ok(())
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

    /// The Step's Role, including the Role whose settings apply to a mechanical merge.
    #[must_use]
    pub fn role_of(&self, step: &StepName) -> Option<&str> {
        self.step(step).map(|step| step.role.as_str())
    }

    /// Whether this Step is a Factory-owned merge.
    #[must_use]
    pub fn is_factory_merge(&self, step: &StepName) -> bool {
        self.step(step).is_some_and(|step| step.factory_merge)
    }

    /// Whether the Pipeline has a Factory-owned merge Step.
    #[must_use]
    pub fn has_factory_merge(&self) -> bool {
        self.steps().any(|step| step.factory_merge)
    }

    /// The Role of the Worker that performs this Step, if it has one.
    #[must_use]
    pub fn worker_role_of(&self, step: &StepName) -> Option<&str> {
        self.step(step)
            .filter(|step| !step.factory_merge)
            .map(|step| step.role.as_str())
    }

    /// The Step whose work supplies the merge candidate, as named by the corresponding return route.
    #[must_use]
    pub fn merge_source(&self, step: &StepName, outcome: MergeOutcome) -> Option<&StepName> {
        let merge = self.step(step).filter(|step| step.factory_merge)?;
        match merge.routes.get(outcome.as_str())? {
            Next::Step(source) => Some(source),
            Next::End => None,
        }
    }

    /// Whether this outcome of the review Step accepts the work for the merge Step.
    #[must_use]
    pub fn approves_merge(&self, merge: &StepName, outcome: &Outcome) -> bool {
        !outcome.was_skipped()
            && self
                .merge_source(merge, MergeOutcome::ReturnToReview)
                .and_then(|review| self.step(review))
                .and_then(|review| review.routes.get(outcome))
                .is_some_and(|next| matches!(next, Next::Step(target) if target == merge))
    }

    /// The outcomes a Step is marked done with, in order: all its routes but `not_run`, which only the Coordinator's decision means.
    #[must_use]
    pub fn outcomes_of(&self, step: &StepName) -> Vec<&str> {
        self.step(step).map_or_else(Vec::new, |step| {
            step.routes
                .keys()
                .filter(|outcome| outcome.0 != Outcome::NOT_RUN)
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

    /// Mark a Worker's visit done with an outcome: the Course follows the Step's route for it.
    ///
    /// # Errors
    /// [`Refusal`] when no Worker visit awaits a done, or the Step has no such outcome.
    pub fn done(&mut self, pipeline: &Pipeline, outcome: &Outcome) -> Result<(), Refusal> {
        let step = self.awaiting_done(pipeline, false)?;
        if outcome.0 == Outcome::NOT_RUN {
            return Err(Refusal::UnknownOutcome);
        }
        self.follow(pipeline, step, &outcome.0)
    }

    /// Record the Factory's merge outcome and follow its route.
    ///
    /// # Errors
    /// [`Refusal`] when no Factory-owned merge visit awaits an outcome.
    pub fn merge_done(
        &mut self,
        pipeline: &Pipeline,
        outcome: MergeOutcome,
    ) -> Result<(), Refusal> {
        let step = self.awaiting_done(pipeline, true)?;
        self.follow(pipeline, step, outcome.as_str())
    }

    fn awaiting_done<'a>(
        &self,
        pipeline: &'a Pipeline,
        factory_merge: bool,
    ) -> Result<&'a Step, Refusal> {
        let State::At(name) = &self.state else {
            return Err(Refusal::NotAwaitingDone);
        };
        pipeline
            .step(name)
            .filter(|step| step.factory_merge == factory_merge)
            .ok_or(Refusal::NotAwaitingDone)
    }

    /// The Coordinator's decision on an optional Step: run it, or not, which is the Step's `not_run` outcome.
    ///
    /// # Errors
    /// [`Refusal::NotAwaitingDecision`] when no optional Step awaits one.
    pub fn decide(&mut self, pipeline: &Pipeline, run: bool) -> Result<(), Refusal> {
        let State::Deciding(name) = &self.state else {
            return Err(Refusal::NotAwaitingDecision);
        };
        if run {
            self.state = State::At(name.clone());
            return Ok(());
        }
        let step = pipeline.step(name).ok_or(Refusal::NotAwaitingDone)?;
        self.follow(pipeline, step, Outcome::NOT_RUN)
    }

    fn follow(&mut self, pipeline: &Pipeline, step: &Step, outcome: &str) -> Result<(), Refusal> {
        let (outcome, next) = step
            .routes
            .get_key_value(outcome)
            .ok_or(Refusal::UnknownOutcome)?;
        self.visits.push((step.name.clone(), outcome.clone()));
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
        factory_merge: false,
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
            Step {
                factory_merge: true,
                ..step(
                    "merge",
                    "merger",
                    &[
                        (MergeOutcome::Merged.as_str(), None),
                        (MergeOutcome::ReturnToDevelopment.as_str(), Some("develop")),
                        (MergeOutcome::ReturnToReview.as_str(), Some("review")),
                    ],
                )
            },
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
    let mut factory_merge = false;
    for step in steps {
        if !names.insert(step.name.clone()) {
            return Err(Invalid::Duplicate(step.name.clone()));
        }
        if step.factory_merge && std::mem::replace(&mut factory_merge, true) {
            return Err(Invalid::MultipleFactoryMerges);
        }
    }
    Ok(names)
}

/// One Step is sound: it has a route, a `not_run` route exactly when it is optional, and routes to Steps that are there.
fn check(step: &Step, names: &BTreeSet<StepName>) -> Result<(), Invalid> {
    if step.factory_merge {
        check_factory_merge(step)?;
    }
    if step.routes.is_empty() {
        return Err(Invalid::NoRoute(step.name.clone()));
    }
    let not_run = step.routes.contains_key(Outcome::NOT_RUN);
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

fn check_factory_merge(step: &Step) -> Result<(), Invalid> {
    if step.optional {
        return Err(Invalid::OptionalFactoryMerge(step.name.clone()));
    }
    let development = step.routes.get(MergeOutcome::ReturnToDevelopment.as_str());
    let review = step.routes.get(MergeOutcome::ReturnToReview.as_str());
    let valid_returns = matches!(
        (development, review),
        (Some(Next::Step(development)), Some(Next::Step(review)))
            if development != review && development != &step.name && review != &step.name
    );
    if step.routes.len() != 3
        || step.routes.get(MergeOutcome::Merged.as_str()) != Some(&Next::End)
        || !valid_returns
    {
        return Err(Invalid::InvalidFactoryMergeRoutes(step.name.clone()));
    }
    Ok(())
}
