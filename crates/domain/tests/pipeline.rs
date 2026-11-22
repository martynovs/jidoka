//! Pipelines and runs, as `docs/work.md` describes them: a development and review cycle, an optional UI review, an explicit done.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeMap;

use jidoka_domain::pipeline::{
    Course, Invalid, Next, Outcome, Pipeline, Refusal, State, Step, StepName,
};

fn name(text: &str) -> StepName {
    StepName(text.to_owned())
}

fn outcome(text: &str) -> Outcome {
    Outcome(text.to_owned())
}

fn step(step_name: &str, role: &str, optional: bool, routes: &[(&str, Option<&str>)]) -> Step {
    Step {
        name: name(step_name),
        role: role.to_owned(),
        optional,
        routes: routes
            .iter()
            .map(|(o, next)| {
                (
                    outcome(o),
                    next.map_or(Next::End, |target| Next::Step(name(target))),
                )
            })
            .collect::<BTreeMap<_, _>>(),
    }
}

/// plan, then development and review (review sends the work back), an optional UI review, then merge.
fn dev() -> Pipeline {
    Pipeline::new(vec![
        step("plan", "planner", false, &[("planned", Some("develop"))]),
        step("develop", "developer", false, &[("done", Some("review"))]),
        step(
            "review",
            "reviewer",
            false,
            &[
                ("approved", Some("ui")),
                ("changes_requested", Some("develop")),
            ],
        ),
        step(
            "ui",
            "ui_reviewer",
            true,
            &[
                ("approved", Some("merge")),
                ("changes_requested", Some("develop")),
                ("not_run", Some("merge")),
            ],
        ),
        step("merge", "merger", false, &[("merged", None)]),
    ])
    .unwrap()
}

#[test]
fn a_run_follows_the_routes_of_the_outcomes_and_completes() {
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    assert_eq!(course.state(), &State::At(name("plan")));
    course.done(&pipeline, &outcome("planned")).unwrap();
    course.done(&pipeline, &outcome("done")).unwrap();
    assert_eq!(course.state(), &State::At(name("review")));

    // Review sends the work back, as often as needed: each visit is its own.
    course
        .done(&pipeline, &outcome("changes_requested"))
        .unwrap();
    assert_eq!(course.state(), &State::At(name("develop")));
    course.done(&pipeline, &outcome("done")).unwrap();
    course.done(&pipeline, &outcome("approved")).unwrap();
    assert_eq!(
        course.state(),
        &State::Deciding(name("ui")),
        "an optional Step awaits the Coordinator"
    );

    course.decide(&pipeline, false).unwrap();
    assert_eq!(course.state(), &State::At(name("merge")));
    course.done(&pipeline, &outcome("merged")).unwrap();
    assert_eq!(course.state(), &State::Completed);
    let visited: Vec<&str> = course
        .visits()
        .iter()
        .map(|(step, _)| step.0.as_str())
        .collect();
    assert_eq!(
        visited,
        [
            "plan", "develop", "review", "develop", "review", "ui", "merge"
        ]
    );
    assert_eq!(course.visits()[5].1, Outcome::not_run());
}

#[test]
fn an_optional_step_that_runs_is_done_like_any_other() {
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    for done in ["planned", "done", "approved"] {
        course.done(&pipeline, &outcome(done)).unwrap();
    }
    course.decide(&pipeline, true).unwrap();
    assert_eq!(course.state(), &State::At(name("ui")));
    course
        .done(&pipeline, &outcome("changes_requested"))
        .unwrap();
    assert_eq!(course.state(), &State::At(name("develop")));
}

#[test]
fn only_an_explicit_done_with_a_known_outcome_moves_a_run() {
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    assert_eq!(
        course.done(&pipeline, &outcome("approved")),
        Err(Refusal::UnknownOutcome)
    );
    assert_eq!(
        course.done(&pipeline, &Outcome::not_run()),
        Err(Refusal::UnknownOutcome),
        "only the Coordinator's decision on an optional Step is not run"
    );
    assert_eq!(
        course.decide(&pipeline, true),
        Err(Refusal::NotAwaitingDecision)
    );
    assert_eq!(course.state(), &State::At(name("plan")));
    assert_eq!(course.visits().len(), 0);

    for done in ["planned", "done", "approved"] {
        course.done(&pipeline, &outcome(done)).unwrap();
    }
    assert_eq!(
        course.done(&pipeline, &outcome("approved")),
        Err(Refusal::NotAwaitingDone),
        "the Coordinator has yet to decide"
    );
    course.decide(&pipeline, false).unwrap();
    course.done(&pipeline, &outcome("merged")).unwrap();
    assert_eq!(
        course.done(&pipeline, &outcome("merged")),
        Err(Refusal::NotAwaitingDone),
        "a completed Course moves no more"
    );
    assert_eq!(
        course.decide(&pipeline, false),
        Err(Refusal::NotAwaitingDecision)
    );
}

#[test]
fn a_pipeline_that_is_not_one_is_refused() {
    assert_eq!(Pipeline::new(vec![]), Err(Invalid::Empty));
    let end = |n: &str| step(n, "r", false, &[("done", None)]);
    assert_eq!(
        Pipeline::new(vec![end("a"), end("a")]),
        Err(Invalid::Duplicate(name("a")))
    );
    assert_eq!(
        Pipeline::new(vec![step("a", "r", false, &[])]),
        Err(Invalid::NoRoute(name("a")))
    );
    assert_eq!(
        Pipeline::new(vec![step("a", "r", false, &[("done", Some("b"))])]),
        Err(Invalid::Dangling(name("a"), name("b")))
    );
    assert_eq!(
        Pipeline::new(vec![step("a", "r", true, &[("done", None)])]),
        Err(Invalid::NoNotRun(name("a")))
    );
    assert_eq!(
        Pipeline::new(vec![step(
            "a",
            "r",
            false,
            &[("done", None), ("not_run", None)]
        )]),
        Err(Invalid::NotOptional(name("a")))
    );
    assert_eq!(
        Pipeline::new(vec![step("a", "r", false, &[("done", Some("a"))])]),
        Err(Invalid::Endless)
    );
}

#[test]
fn a_run_whose_first_step_is_optional_waits_for_the_coordinator() {
    let pipeline = Pipeline::new(vec![step(
        "docs",
        "writer",
        true,
        &[("done", None), ("not_run", None)],
    )])
    .unwrap();
    let mut course = Course::begin(&pipeline);
    assert_eq!(course.state(), &State::Deciding(name("docs")));
    course.decide(&pipeline, false).unwrap();
    assert_eq!(course.state(), &State::Completed);
}

#[test]
fn a_step_no_run_can_reach_and_an_end_no_run_can_reach_are_refused() {
    // a and b only lead to each other: the end that c has cannot be reached.
    assert_eq!(
        Pipeline::new(vec![
            step("a", "r", false, &[("done", Some("b"))]),
            step("b", "r", false, &[("done", Some("a"))]),
            step("c", "r", false, &[("done", None)]),
        ]),
        Err(Invalid::Endless)
    );
    // The end is reachable, but c is not.
    assert_eq!(
        Pipeline::new(vec![
            step("a", "r", false, &[("done", None)]),
            step("c", "r", false, &[("done", None)]),
        ]),
        Err(Invalid::Unreachable(name("c")))
    );
    // The Coordinator may decide to run the optional a, which then has no outcome to leave it by.
    assert_eq!(
        Pipeline::new(vec![step("a", "r", true, &[("not_run", None)])]),
        Err(Invalid::NoRoute(name("a")))
    );
    // The end is reachable from a, but a Course that goes on to b is stuck there.
    assert_eq!(
        Pipeline::new(vec![
            step("a", "r", false, &[("go", Some("b")), ("end", None)]),
            step("b", "r", false, &[("again", Some("b"))]),
        ]),
        Err(Invalid::NoWayOut(name("b")))
    );
}

#[test]
fn a_worker_cannot_say_not_run_for_a_step_the_coordinator_decided_to_run() {
    let pipeline = Pipeline::new(vec![step(
        "docs",
        "writer",
        true,
        &[("done", None), ("not_run", None)],
    )])
    .unwrap();
    let mut course = Course::begin(&pipeline);
    course.decide(&pipeline, true).unwrap();
    assert_eq!(
        course.done(&pipeline, &outcome("not_run")),
        Err(Refusal::UnknownOutcome)
    );
    assert_eq!(course.state(), &State::At(name("docs")));
}

#[test]
fn a_course_that_was_stored_goes_on_where_it_stood() {
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    course.done(&pipeline, &outcome("planned")).unwrap();
    let mut restored = Course::restore(course.state().clone(), course.visits().to_vec());
    assert_eq!(restored, course);
    restored.done(&pipeline, &outcome("done")).unwrap();
    assert_eq!(restored.state(), &State::At(name("review")));
    assert_eq!(pipeline.first_step(), &name("plan"));
    assert_eq!(pipeline.role_of(&name("review")), Some("reviewer"));
    assert_eq!(pipeline.role_of(&name("nowhere")), None);
    assert_eq!(
        pipeline.outcomes_of(&name("review")),
        ["approved", "changes_requested"]
    );
    assert_eq!(pipeline.outcomes_of(&name("nowhere")), Vec::<&str>::new());
    assert_eq!(
        pipeline.outcomes_of(&name("ui")),
        ["approved", "changes_requested"],
        "not_run is the Coordinator's, not an outcome an Agent names"
    );
}

#[test]
fn the_default_pipeline_is_a_pipeline_and_goes_plan_then_development_and_review_then_merge() {
    let pipeline = jidoka_domain::pipeline::dev();
    // What it is built of is what `Pipeline::new` accepts: the same Steps, checked.
    assert_eq!(
        Pipeline::new(vec![
            step("plan", "planner", false, &[("planned", Some("develop"))]),
            step("develop", "developer", false, &[("done", Some("review"))]),
            step(
                "review",
                "reviewer",
                false,
                &[
                    ("approved", Some("merge")),
                    ("changes_requested", Some("develop")),
                ],
            ),
            step("merge", "merger", false, &[("merged", None)]),
        ])
        .unwrap(),
        pipeline
    );
    let mut course = Course::begin(&pipeline);
    for (said, now) in [
        ("planned", "develop"),
        ("done", "review"),
        ("changes_requested", "develop"),
        ("done", "review"),
        ("approved", "merge"),
    ] {
        course.done(&pipeline, &outcome(said)).unwrap();
        assert_eq!(course.state(), &State::At(name(now)));
    }
    course.done(&pipeline, &outcome("merged")).unwrap();
    assert_eq!(course.state(), &State::Completed);
}

#[test]
fn a_course_that_has_not_moved_has_no_visits() {
    let course = Course::begin(&jidoka_domain::pipeline::dev());
    assert_eq!(course.visits(), []);
}

#[test]
fn a_long_pipeline_costs_no_more_than_its_length_to_check() {
    // A chain of three thousand Steps, each leading to the next, the last to the end.
    let count = 3000;
    let steps: Vec<Step> = (0..count)
        .map(|number| {
            let next = format!("s{}", number + 1);
            step(
                &format!("s{number}"),
                "r",
                false,
                &[("done", (number + 1 < count).then_some(next.as_str()))],
            )
        })
        .collect();
    let began = std::time::Instant::now();
    Pipeline::new(steps).unwrap();
    assert!(
        began.elapsed() < std::time::Duration::from_secs(2),
        "checking it took {:?}",
        began.elapsed()
    );
}
