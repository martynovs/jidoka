//! Moving Courses from what Agents said was done: a Course follows its Pipeline, each Step's Worker is placed as it is reached, and
//! what moves nothing is gone past, not stuck on.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use jidoka_domain::pipeline::State;
use jidoka_factory_cli::app::drive_once;
use jidoka_factory_cli::drive::Driver;
use jidoka_factory_store::{
    Advance, Answer, CommandId, CourseRow, Dynamic, Error as StoreError, Event, Issue, Key, Store,
    Stored, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;

struct World {
    store: Arc<Sqlite>,
    driver: Driver<Sqlite>,
    seq: u64,
}

fn world() -> World {
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .adopt_issue(
            &Issue {
                project: "p".into(),
                number: 1,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-p-1".into()),
            1,
        )
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    // The Outpost is calling, as one that is up does.
    store
        .touch_outpost(
            "o1",
            jidoka_factory_cli::clock::now_ms(),
            jidoka_factory_cli::silence::LINK,
        )
        .unwrap();
    World {
        driver: Driver::new(Arc::clone(&store), vec!["o1".to_owned()]),
        store,
        seq: 0,
    }
}

impl World {
    /// The Outpost reports an Event, and the Factory looks at it.
    fn report(&mut self, kind: &str, body: &str) -> Vec<String> {
        self.seq += 1;
        self.store
            .accept_events(
                "o1",
                &[Event {
                    seq: self.seq,
                    at: 1,
                    kind: kind.to_owned(),
                    body: body.to_owned(),
                }],
            )
            .unwrap();
        let (skipped, failure) = self.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
        skipped.into_iter().map(|skip| skip.why).collect()
    }

    /// An Agent says its work is done.
    fn done(&mut self, worker: &str, outcome: &str) -> Vec<String> {
        self.report(
            "agent_done",
            &serde_json::json!({"worker": worker, "outcome": outcome}).to_string(),
        )
    }

    /// The Worker that was placed last for a Role.
    fn latest(&self, role: &str) -> String {
        self.store
            .commands_after(0, 100)
            .unwrap()
            .into_iter()
            .rfind(|command| command.key.role == role)
            .unwrap()
            .worker
            .0
    }

    fn stands(&self) -> State {
        self.store.course("p#1").unwrap().unwrap().state
    }
}

fn at(step: &str) -> State {
    State::At(jidoka_domain::pipeline::StepName(step.to_owned()))
}

#[test]
fn a_course_follows_its_pipeline_and_places_the_worker_of_each_step() {
    let mut world = world();
    assert_eq!(world.done("triage-p-1", "dev"), Vec::<String>::new());
    assert_eq!(world.store.course("p#1").unwrap().unwrap().pipeline, "dev");
    assert_eq!(world.stands(), at("plan"));

    let planner = world.latest("planner");
    assert_eq!(world.done(&planner, "planned"), Vec::<String>::new());
    assert_eq!(world.stands(), at("develop"));
    let first_developer = world.latest("developer");
    world.done(&first_developer, "done");
    assert_eq!(world.stands(), at("review"));
    let reviewer = world.latest("reviewer");
    world.done(&reviewer, "changes_requested");
    assert_eq!(world.stands(), at("develop"));

    // The second visit of the development Step is another Worker, which replaces the first.
    let second_developer = world.latest("developer");
    assert_ne!(second_developer, first_developer);
    let (_, current) = world
        .store
        .worker_standing(&WorkerId(first_developer.clone()))
        .unwrap()
        .unwrap();
    assert!(!current);
    assert_eq!(
        world.done(&first_developer, "done"),
        ["the done of ".to_owned()
            + &first_developer
            + ", which is not the current Worker of a Role"],
        "the old Worker's done moves nothing"
    );
    world.done(&second_developer, "done");
    let reviewer = world.latest("reviewer");
    world.done(&reviewer, "approved");
    assert_eq!(world.stands(), at("merge"));
    let merger = world.latest("merger");
    let commands = world.store.commands_after(0, 100).unwrap().len();
    world.done(&merger, "merged");
    assert_eq!(world.stands(), State::Completed);
    assert_eq!(
        world.store.commands_after(0, 100).unwrap().len(),
        commands,
        "a completed Course places no Worker"
    );
    // Every Worker of the issue is closed with it, whatever its Role, which its Outpost learns when it reconciles.
    for role in ["triage", "planner", "developer", "reviewer", "merger"] {
        let current = world.latest(role);
        assert_eq!(
            world
                .store
                .worker_standing(&WorkerId(current.clone()))
                .unwrap()
                .map(|standing| standing.1),
            Some(false),
            "{role}: {current}"
        );
    }
    let closed = world.store.superseded_after(0, 100).unwrap();
    assert!(closed.iter().any(|(_, worker)| worker.0 == merger));
    assert_eq!(
        world.done(&merger, "merged"),
        ["the done of ".to_owned() + &merger + ", which is not the current Worker of a Role"],
        "a closed Worker's done moves nothing"
    );
}

#[test]
fn what_moves_nothing_is_gone_past_with_its_reason() {
    let mut world = world();
    assert_eq!(
        world.report("worker_started", "{}"),
        Vec::<String>::new(),
        "an Event that is not a done is not looked at"
    );
    assert_eq!(world.report("agent_done", "not json").len(), 1);
    assert_eq!(
        world.report("agent_done", r#"{"worker": "x"}"#),
        ["a done without a Worker and an outcome"]
    );
    assert_eq!(
        world.done("nobody", "dev").len(),
        1,
        "a Worker that was never placed"
    );
    assert_eq!(
        world.done("triage-p-1", "nonsense"),
        ["Triage named \"nonsense\", which is not a Pipeline"]
    );
    assert!(world.store.course("p#1").unwrap().is_none());

    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    assert_eq!(
        world.done(&planner, "approved").len(),
        1,
        "an outcome the Step does not have"
    );
    assert_eq!(
        world.stands(),
        at("plan"),
        "and the Course stays where it was"
    );
    assert_eq!(
        world.done("triage-p-1", "dev").len(),
        1,
        "Triage is not heard again on an issue that has a Course"
    );
    assert_eq!(world.stands(), at("plan"));
    assert_eq!(
        world.store.driven("o1").unwrap(),
        world.seq,
        "every Event is gone past"
    );
    let (skipped, failure) = world.driver.pass();
    assert_eq!(skipped, vec![], "nothing is looked at twice");
    assert!(failure.is_none());
}

#[test]
fn a_course_that_stands_where_no_done_moves_it_goes_past_the_done() {
    let mut world = world();
    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    let stored = |state: State| jidoka_factory_store::Advance {
        issue: "p#1".to_owned(),
        course: jidoka_factory_store::CourseRow::of(
            "dev",
            &jidoka_domain::pipeline::dev(),
            &jidoka_domain::pipeline::Course::restore(state, Vec::new()),
        ),
        next: None,
        close: false,
        decision: None,
    };
    let say = |world: &mut World, row: &jidoka_factory_store::Advance| {
        world.store.advance("o1", world.seq, Some(row), 1).unwrap();
        world.done(&planner, "planned")
    };
    assert_eq!(
        say(&mut world, &stored(State::Completed)),
        ["NotAwaitingDone: \"planned\""]
    );
    // The Course is at the development Step, and the planner, still the current Worker of its Role, says done again.
    assert_eq!(
        say(&mut world, &stored(at("develop"))),
        ["the done of the planner Role on a Course at develop"]
    );
}

#[test]
fn a_store_that_fails_is_reported_and_the_events_wait_for_the_next_pass() {
    let dir = std::env::temp_dir().join(format!("jidoka-drive-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("factory.db");
    let store = Arc::new(Sqlite::open(&file).unwrap());
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 1,
                kind: "agent_done".to_owned(),
                body: r#"{"worker":"w","outcome":"dev"}"#.to_owned(),
            }],
        )
        .unwrap();
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("DROP TABLE commands; DROP TABLE ledgers;")
        .unwrap();
    let (skipped, failure) = driver.pass();
    assert_eq!(skipped, vec![]);
    assert!(
        failure.is_some(),
        "the store could not say who the Worker is"
    );
    assert_eq!(
        store.driven("o1").unwrap(),
        0,
        "so the Event is looked at again"
    );
    drop(std::fs::remove_dir_all(dir));
}

/// A store that panics when it is asked anything, as a bug in an engine would.
struct Panicking;

impl Store for Panicking {
    fn place(&self, _: &Key, _: WorkerId, _: i64) -> Result<CommandId, StoreError> {
        panic!("place")
    }
    fn supersede(&self, _: &Key, _: WorkerId, _: i64) -> Result<CommandId, StoreError> {
        panic!("supersede")
    }
    fn claim(&self, _: CommandId, _: i64) -> Result<Option<Answer>, StoreError> {
        panic!("claim")
    }
    fn adopt_issue(
        &self,
        _: &Issue,
        _: &str,
        _: WorkerId,
        _: i64,
    ) -> Result<Option<CommandId>, StoreError> {
        panic!("adopt_issue")
    }
    fn commands_after(&self, _: u64, _: u32) -> Result<Vec<Stored>, StoreError> {
        panic!("commands_after")
    }
    fn superseded_after(&self, _: u64, _: u32) -> Result<Vec<(u64, WorkerId)>, StoreError> {
        panic!("superseded_after")
    }
    fn accept_events(&self, _: &str, _: &[Event]) -> Result<u64, StoreError> {
        panic!("accept_events")
    }
    fn held(&self, _: &str) -> Result<u64, StoreError> {
        panic!("held")
    }
    fn events(&self, _: u64, _: u32) -> Result<Vec<Event>, StoreError> {
        panic!("events")
    }
    fn outpost_events(&self, _: &str, _: u64, _: u32) -> Result<Vec<Event>, StoreError> {
        panic!("outpost_events")
    }
    fn course(&self, _: &str) -> Result<Option<CourseRow>, StoreError> {
        panic!("course")
    }
    fn active_courses(&self) -> Result<Vec<(String, CourseRow)>, StoreError> {
        panic!("active_courses")
    }
    fn worker_standing(&self, _: &WorkerId) -> Result<Option<(Key, bool)>, StoreError> {
        panic!("worker_standing")
    }
    fn driven(&self, _: &str) -> Result<u64, StoreError> {
        panic!("driven")
    }
    fn advance(&self, _: &str, _: u64, _: Option<&Advance>, _: i64) -> Result<(), StoreError> {
        panic!("advance")
    }

    fn record_change(&self, _: &str, _: &str, _: i64) -> Result<(), jidoka_factory_store::Error> {
        panic!("record_change")
    }
    fn hear(
        &self,
        _: &WorkerId,
        _: i64,
        _: Option<i64>,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("hear")
    }
    fn unwait(&self, _: &WorkerId, _: i64) -> Result<(), jidoka_factory_store::Error> {
        panic!("unwait")
    }
    fn current_workers(
        &self,
    ) -> Result<Vec<jidoka_factory_store::Current>, jidoka_factory_store::Error> {
        panic!("current_workers")
    }
    fn touch_outpost(&self, _: &str, _: i64, _: i64) -> Result<(), jidoka_factory_store::Error> {
        panic!("hear")
    }
    fn outpost_contact(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Contact>, jidoka_factory_store::Error> {
        panic!("outpost_contact")
    }

    fn set_kinds(&self, _: &str, _: &[String]) -> Result<(), jidoka_factory_store::Error> {
        panic!("set_kinds")
    }
    fn kinds(&self, _: &str) -> Result<Vec<String>, jidoka_factory_store::Error> {
        panic!("kinds")
    }

    fn issue(&self, _: &str) -> Result<Option<Issue>, jidoka_factory_store::Error> {
        panic!("issue")
    }

    fn set_role_setting(
        &self,
        _: &str,
        _: &str,
        _: &jidoka_factory_store::RoleSetting,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("set_role_setting")
    }
    fn role_setting(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::RoleSetting>, jidoka_factory_store::Error> {
        panic!("role_setting")
    }

    fn set_pipeline(
        &self,
        _: &str,
        _: &str,
        _: Option<&jidoka_domain::pipeline::Pipeline>,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("set_pipeline")
    }
    fn pipeline(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_domain::pipeline::Pipeline>, jidoka_factory_store::Error> {
        panic!("pipeline")
    }
    fn pipeline_names(&self, _: &str) -> Result<Vec<String>, jidoka_factory_store::Error> {
        panic!("pipeline_names")
    }
}

#[tokio::test]
async fn a_pass_of_the_driver_goes_on_whatever_happens_in_it() {
    let event = |body: &str| Event {
        seq: 1,
        at: 1,
        kind: "agent_done".to_owned(),
        body: body.to_owned(),
    };
    // An Event that moves nothing is logged and gone past.
    let moving = Arc::new(Dynamic::new(Sqlite::memory().unwrap()));
    moving.accept_events("o1", &[event("not json")]).unwrap();
    drive_once(&Arc::new(Driver::new(
        Arc::clone(&moving),
        vec!["o1".to_owned()],
    )))
    .await;
    assert_eq!(moving.driven("o1").unwrap(), 1);

    // A store that fails is logged, and the Event waits for the next pass.
    let dir = std::env::temp_dir().join(format!("jidoka-drive-once-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("factory.db");
    let failing = Arc::new(Dynamic::new(Sqlite::open(&file).unwrap()));
    failing
        .accept_events("o1", &[event(r#"{"worker":"w","outcome":"dev"}"#)])
        .unwrap();
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("DROP TABLE commands; DROP TABLE ledgers;")
        .unwrap();
    drive_once(&Arc::new(Driver::new(
        Arc::clone(&failing),
        vec!["o1".to_owned()],
    )))
    .await;
    assert_eq!(failing.driven("o1").unwrap(), 0);
    drop(std::fs::remove_dir_all(dir));

    // A store that panics is not the end of the Factory.
    drive_once(&Arc::new(Driver::new(
        Arc::new(Dynamic::new(Panicking)),
        vec!["o1".to_owned()],
    )))
    .await;
}

#[test]
fn a_done_that_names_no_outcome_a_step_can_have_or_comes_before_any_course_moves_nothing() {
    let mut world = world();
    // A Worker of another issue, whose issue has no Course and is not in Triage.
    world
        .store
        .place(
            &jidoka_factory_store::Key {
                issue: "p#2".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("lone".to_owned()),
            1,
        )
        .unwrap();
    assert_eq!(
        world.done("lone", "done"),
        ["the done of lone on an issue with no Course"]
    );
    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    assert_eq!(
        world.done(&planner, "not_run"),
        ["UnknownOutcome: \"not_run\""],
        "only the Coordinator's decision on an optional Step is not run"
    );
    assert_eq!(world.stands(), at("plan"));
}

#[test]
fn a_course_that_waits_for_the_coordinator_is_stored_and_read_back() {
    use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, Step, StepName};
    let optional = Pipeline::new(vec![Step {
        name: StepName("ui".to_owned()),
        role: "ui_reviewer".to_owned(),
        optional: true,
        routes: [
            (Outcome("approved".to_owned()), Next::End),
            (Outcome::not_run(), Next::End),
        ]
        .into(),
    }])
    .unwrap();
    let course = Course::begin(&optional);
    let back = jidoka_factory_store::CourseRow::of("ui", &optional, &course).course();
    assert_eq!(back, course);
    assert!(matches!(back.state(), State::Deciding(_)));
}

#[test]
fn a_change_the_rules_refuse_is_gone_past_and_not_tried_for_ever() {
    let mut world = world();
    // The id of the planner's Worker, taken by another issue.
    let key = |issue: &str, role: &str| jidoka_factory_store::Key {
        issue: issue.to_owned(),
        role: role.to_owned(),
    };
    world
        .store
        .place(&key("p#9", "other"), WorkerId("triage-p-9".to_owned()), 1)
        .unwrap();
    let id = jidoka_factory_cli::drive::worker_for("p#1", "planner", 0);
    world.store.place(&key("p#9", "planner"), id, 1).unwrap();
    let skipped = world.done("triage-p-1", "dev");
    assert_eq!(skipped.len(), 1);
    assert!(
        skipped[0].starts_with("the rules refused it"),
        "{skipped:?}"
    );
    assert!(
        world.store.course("p#1").unwrap().is_none(),
        "nothing was written"
    );
    assert_eq!(world.store.driven("o1").unwrap(), world.seq);
}

#[test]
fn a_step_waits_for_an_outpost_that_has_not_said_what_it_runs_and_is_reached_when_it_has() {
    let mut world = world();
    world.store.set_kinds("o1", &[]).unwrap();
    let expected =
        ["the Outpost does not advertise claude-code, the kind of Agent of the planner Role"];
    assert_eq!(world.done("triage-p-1", "dev"), expected);
    assert!(
        world.store.course("p#1").unwrap().is_none(),
        "the Course did not begin"
    );
    assert_eq!(
        world.store.driven("o1").unwrap(),
        0,
        "and the Event is not gone past"
    );
    let (skipped, failure) = world.driver.pass();
    assert_eq!(skipped.len(), 1, "it is looked at again, and waits again");
    assert!(skipped[0].again, "for the reason it waited for before");
    assert!(failure.is_none());
    // The Outpost says what it runs: the same Event, looked at again, begins the Course.
    world
        .store
        .set_kinds("o1", &["claude-code".to_owned()])
        .unwrap();
    let (skipped, failure) = world.driver.pass();
    assert_eq!(skipped, vec![]);
    assert!(failure.is_none());
    assert_eq!(world.stands(), at("plan"));
    assert_eq!(world.store.driven("o1").unwrap(), world.seq);
    // Waiting once more, later, is news again.
    world.store.set_kinds("o1", &[]).unwrap();
    assert_eq!(
        world
            .done(
                &jidoka_factory_cli::drive::worker_for("p#1", "planner", 0).0,
                "planned"
            )
            .len(),
        1
    );
    let (skipped, _) = world.driver.pass();
    assert!(skipped[0].again);
}

#[test]
fn a_kind_no_outpost_runs_is_gone_past_and_stops_no_other_issue() {
    let mut world = world();
    // The Project says its planners are Pi's, which this Outpost, that says it runs Claude Code and Codex, does not run.
    world
        .store
        .set_kinds("o1", &["claude-code".to_owned(), "codex".to_owned()])
        .unwrap();
    world
        .store
        .set_role_setting(
            &jidoka_factory_store::project_scope("p"),
            "planner",
            &jidoka_factory_store::RoleSetting {
                section: None,
                kind: Some("pi".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        world.done("triage-p-1", "dev"),
        ["the Outpost does not advertise pi, the kind of Agent of the planner Role"]
    );
    assert!(world.store.course("p#1").unwrap().is_none());
    assert_eq!(
        world.store.driven("o1").unwrap(),
        world.seq,
        "the Event is gone past"
    );
    // Another Project's issue, on the same Outpost, goes on.
    world
        .store
        .adopt_issue(
            &Issue {
                project: "q".into(),
                number: 1,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-q-1".into()),
            1,
        )
        .unwrap();
    assert_eq!(world.done("triage-q-1", "dev"), Vec::<String>::new());
    assert!(world.store.course("q#1").unwrap().is_some());
}

#[test]
fn the_kind_a_project_configures_for_a_role_is_the_one_the_outpost_must_run() {
    let mut world = world();
    world.done("triage-p-1", "dev");
    world
        .store
        .set_role_setting(
            &jidoka_factory_store::project_scope("p"),
            "developer",
            &jidoka_factory_store::RoleSetting {
                section: None,
                kind: Some("codex".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    let planner = world.latest("planner");
    // The Outpost runs Claude Code only, and the next Step's Role is now Codex's.
    assert_eq!(
        world.done(&planner, "planned"),
        ["the Outpost does not advertise codex, the kind of Agent of the developer Role"]
    );
    assert_eq!(world.stands(), at("plan"), "the Course stays where it was");
    // The Outpost now runs Codex too, and the planner says done again.
    world
        .store
        .set_kinds("o1", &["claude-code".to_owned(), "codex".to_owned()])
        .unwrap();
    assert_eq!(world.done(&planner, "planned"), Vec::<String>::new());
    assert_eq!(world.stands(), at("develop"));
}

const DOCS: &str = r#"[[steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[steps]]
name = "publish"
role = "merger"
ends = ["published"]
"#;

/// The same Pipeline as a Project's repository holds it, named `docs`.
const DOCS_FILE: &str = r#"[[docs.steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[docs.steps]]
name = "publish"
role = "merger"
ends = ["published"]
"#;

#[test]
fn triage_names_a_pipeline_the_layers_define_and_the_course_follows_it() {
    let mut world = world();
    world
        .store
        .set_pipeline(
            jidoka_factory_store::GLOBAL,
            "docs",
            Some(&jidoka_factory_cli::pipelines::parse(DOCS).unwrap()),
        )
        .unwrap();
    assert_eq!(world.done("triage-p-1", "docs"), Vec::<String>::new());
    assert_eq!(world.store.course("p#1").unwrap().unwrap().pipeline, "docs");
    assert_eq!(world.stands(), at("write"));
    let writer = world.latest("writer");
    world.done(&writer, "written");
    assert_eq!(world.stands(), at("publish"));
    let merger = world.latest("merger");
    world.done(&merger, "published");
    assert_eq!(world.stands(), State::Completed);
}

#[test]
fn a_course_keeps_the_pipeline_it_began_with_when_a_layer_changes_it() {
    let mut world = world();
    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    // The default `dev` is replaced by a Pipeline with no `develop` Step while this Course is on it.
    world
        .store
        .set_pipeline(
            jidoka_factory_store::GLOBAL,
            "dev",
            Some(&jidoka_factory_cli::pipelines::parse(DOCS).unwrap()),
        )
        .unwrap();
    world.done(&planner, "planned");
    assert_eq!(
        world.stands(),
        at("develop"),
        "it goes on along the Pipeline it began with"
    );
    // A Course begun now follows the new one.
    world
        .store
        .adopt_issue(
            &Issue {
                project: "q".into(),
                number: 1,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-q-1".into()),
            1,
        )
        .unwrap();
    world.done("triage-q-1", "dev");
    let row = world.store.course("q#1").unwrap().unwrap();
    assert_eq!(row.state, at("write"));
}

#[test]
fn a_done_waits_while_the_repository_cannot_be_read_and_is_not_answered_by_a_layer_below() {
    use jidoka_factory_cli::layers::Files;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A repository that is down until it is told it is up, and then has a Pipeline of its own that the code does not.
    struct Flaky(AtomicBool);
    impl Files for Flaky {
        fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
            if !self.0.load(Ordering::Relaxed) {
                return Err("no answer".to_owned());
            }
            Ok((path == ".jidoka/pipelines.toml").then(|| DOCS_FILE.to_owned()))
        }
    }
    let up = Arc::new(Flaky(AtomicBool::new(false)));
    let mut world = world();
    world.driver = Driver::new(Arc::clone(&world.store), vec!["o1".to_owned()])
        .with_files(Arc::clone(&up) as Arc<dyn Files>);
    let waiting = world.done("triage-p-1", "docs");
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].contains("could not be read"), "{waiting:?}");
    assert!(world.store.course("p#1").unwrap().is_none());
    assert_eq!(
        world.store.driven("o1").unwrap(),
        0,
        "the Event waits, it is not gone past"
    );
    up.0.store(true, Ordering::Relaxed);
    let (skipped, failure) = world.driver.pass();
    assert_eq!(skipped, vec![]);
    assert!(failure.is_none());
    assert_eq!(
        world.stands(),
        at("write"),
        "the Course follows the Pipeline of the repository"
    );
}

#[test]
fn a_store_that_cannot_give_the_layers_stops_the_pass_and_the_event_waits() {
    let dir = std::env::temp_dir().join(format!("jidoka-drive-layers-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("factory.db");
    let store = Arc::new(Sqlite::open(&file).unwrap());
    store
        .adopt_issue(
            &Issue {
                project: "p".into(),
                number: 1,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-p-1".into()),
            1,
        )
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 1,
                kind: "agent_done".to_owned(),
                body: r#"{"worker":"triage-p-1","outcome":"dev"}"#.to_owned(),
            }],
        )
        .unwrap();
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("DROP TABLE pipelines;")
        .unwrap();
    let (skipped, failure) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]).pass();
    assert_eq!(skipped, vec![]);
    assert!(failure.is_some());
    assert_eq!(store.driven("o1").unwrap(), 0);
    drop(std::fs::remove_dir_all(dir));
}

/// A Pipeline of the Project whose second Step is optional: a UI review the Coordinator decides on.
#[test]
fn a_course_that_reaches_an_optional_step_waits_with_no_worker_for_a_decision() {
    use jidoka_factory_store::Messages as _;

    let mut world = world();
    world
        .store
        .set_pipeline(
            &jidoka_factory_store::project_scope("p"),
            "ui",
            Some(
                &jidoka_factory_cli::pipelines::parse(
                    "[[steps]]\nname = \"write\"\nrole = \"writer\"\nroutes = { written = \"look\" }\n\n[[steps]]\nname = \"look\"\nrole = \"ui_reviewer\"\noptional = true\nends = [\"approved\", \"not_run\"]\n",
                )
                .unwrap(),
            ),
        )
        .unwrap();
    world.done("triage-p-1", "ui");
    let before = world.store.commands_after(0, 100).unwrap().len();
    let writer = world.latest("writer");
    assert_eq!(world.done(&writer, "written"), Vec::<String>::new());
    assert!(matches!(
        world.store.course("p#1").unwrap().unwrap().state,
        State::Deciding(_)
    ));
    // No Worker is placed for a Step that nothing has decided: the one Command is the Coordinator's, which is asked.
    let after = world.store.commands_after(0, 100).unwrap();
    assert_eq!(after.len(), before + 1);
    assert_eq!(after.last().unwrap().key.role, "coordinator");
    assert_eq!(
        world
            .store
            .inbox(
                Some("p"),
                &jidoka_factory_store::Inbox::Coordinator,
                true,
                jidoka_factory_store::MessageId(0),
                10
            )
            .unwrap()
            .len(),
        1,
        "the Coordinator is asked whether the Step runs"
    );
}

impl jidoka_factory_store::Messages for Panicking {
    fn send_request(
        &self,
        _: &str,
        _: jidoka_factory_store::Sender,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_request")
    }
    fn send_handoff(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_handoff")
    }
    fn send_handoff_for_head(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_handoff_for_head")
    }
    fn record_checks_awaiting_approval(
        &self,
        _: &str,
        _: &str,
        _: &[String],
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("record_checks_awaiting_approval")
    }
    fn send_notice(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_notice")
    }
    fn send_input(
        &self,
        _: &str,
        _: jidoka_factory_store::Inbox,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_input")
    }
    fn send_reply(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("send_reply")
    }
    fn escalate(
        &self,
        _: jidoka_factory_store::MessageId,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::MessageId, StoreError> {
        panic!("escalate")
    }
    fn follow_up(
        &self,
        _: jidoka_factory_store::MessageId,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("follow_up")
    }
    fn reply_for_head(
        &self,
        _: jidoka_factory_store::MessageId,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: Option<&str>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, StoreError> {
        panic!("reply_for_head")
    }
    fn message_extras(
        &self,
        _: jidoka_factory_store::MessageId,
    ) -> Result<jidoka_factory_store::MessageExtras, StoreError> {
        panic!("message_extras")
    }
    fn reply(
        &self,
        _: jidoka_factory_store::MessageId,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, StoreError> {
        panic!("reply")
    }
    fn decide(
        &self,
        _: jidoka_factory_store::MessageId,
        _: &jidoka_factory_store::Advance,
        _: jidoka_factory_store::Replier,
        _: Option<jidoka_auth::UserId>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Replied, StoreError> {
        panic!("decide")
    }
    fn message(
        &self,
        _: jidoka_factory_store::MessageId,
    ) -> Result<Option<jidoka_factory_store::Message>, StoreError> {
        panic!("message")
    }
    fn inbox(
        &self,
        _: Option<&str>,
        _: &jidoka_factory_store::Inbox,
        _: bool,
        _: jidoka_factory_store::MessageId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::MessageId,
            jidoka_factory_store::Message,
        )>,
        StoreError,
    > {
        panic!("inbox")
    }
}

impl jidoka_factory_store::Failures for Panicking {
    fn report_failure(
        &self,
        _: &str,
        _: &jidoka_factory_store::Subject,
        _: &[String],
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::Reported, StoreError> {
        panic!("report_failure")
    }
    fn resolve_failure(
        &self,
        _: jidoka_factory_store::FailureId,
        _: jidoka_factory_store::Resolution,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("resolve_failure")
    }
    fn failure(
        &self,
        _: jidoka_factory_store::FailureId,
    ) -> Result<Option<jidoka_factory_store::Failure>, StoreError> {
        panic!("failure")
    }
    fn project_failures(
        &self,
        _: &str,
        _: bool,
        _: jidoka_factory_store::FailureId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::FailureId,
            jidoka_factory_store::Failure,
        )>,
        StoreError,
    > {
        panic!("project_failures")
    }
    fn failures(
        &self,
        _: Option<&str>,
        _: bool,
        _: jidoka_factory_store::FailureId,
        _: u32,
    ) -> Result<
        Vec<(
            jidoka_factory_store::FailureId,
            jidoka_factory_store::Failure,
        )>,
        StoreError,
    > {
        panic!("failures")
    }
}

impl jidoka_factory_store::People for Panicking {
    fn directory(
        &self,
        _: &jidoka_factory_store::Admins,
    ) -> Result<jidoka_factory_store::Directory, StoreError> {
        panic!("directory")
    }
    fn change_directory(
        &self,
        _: &jidoka_factory_store::Admins,
        _: i64,
        _: &str,
        _: &mut dyn FnMut(
            &mut jidoka_factory_store::Directory,
        ) -> Result<(), jidoka_factory_store::AccessRefusal>,
    ) -> Result<(), StoreError> {
        panic!("change_directory")
    }
    fn register_passkey(
        &self,
        _: &jidoka_factory_store::Admins,
        _: i64,
        _: jidoka_auth::UserId,
        _: &[u8],
        _: &str,
    ) -> Result<(), StoreError> {
        panic!("register_passkey")
    }
    fn passkey_records(
        &self,
        _: jidoka_auth::UserId,
    ) -> Result<Vec<(Vec<u8>, String)>, StoreError> {
        panic!("passkey_records")
    }
    fn update_passkey_record(&self, _: &[u8], _: &str) -> Result<(), StoreError> {
        panic!("update_passkey_record")
    }
}

impl jidoka_factory_store::Quotas for Panicking {
    fn set_capabilities(
        &self,
        _: &str,
        _: &[jidoka_domain::strategy::Capability],
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn capabilities(
        &self,
    ) -> Result<Vec<jidoka_domain::strategy::Capability>, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn upsert_quotas(
        &self,
        _: &[jidoka_domain::strategy::QuotaReport],
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn quotas(
        &self,
    ) -> Result<
        std::collections::BTreeMap<
            jidoka_domain::strategy::SubscriptionId,
            jidoka_domain::strategy::QuotaReport,
        >,
        jidoka_factory_store::Error,
    > {
        panic!("panicking store")
    }
}

impl jidoka_factory_store::Usage for Panicking {
    fn record_usage(
        &self,
        _: &str,
        _: u64,
        _: &jidoka_domain::usage::UsageRecord,
    ) -> Result<(), StoreError> {
        panic!("panicking store")
    }
    fn usage_records(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::UsageRecord>, StoreError> {
        panic!("panicking store")
    }
    fn placed_workers(
        &self,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_domain::usage::WorkerMeta>, StoreError> {
        panic!("panicking store")
    }
}

impl jidoka_factory_store::Updates for Panicking {
    fn record_outpost_version(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("panicking store")
    }
    fn outpost_versions(&self) -> Result<Vec<jidoka_factory_store::OutpostVersionRow>, StoreError> {
        panic!("panicking store")
    }
    fn request_update(
        &self,
        _: &jidoka_factory_store::NewUpdateRequest,
    ) -> Result<jidoka_factory_store::UpdateQueued, StoreError> {
        panic!("panicking store")
    }
    fn pending_update_for_outpost(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::UpdateRequestRow>, StoreError> {
        panic!("panicking store")
    }
    fn pending_update_for_factory(
        &self,
    ) -> Result<Option<jidoka_factory_store::UpdateRequestRow>, StoreError> {
        panic!("panicking store")
    }
    fn mark_update_in_progress(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<bool, StoreError> {
        panic!("panicking store")
    }
    fn complete_update(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<bool, StoreError> {
        panic!("panicking store")
    }
    fn fail_update(&self, _: &str, _: &str, _: &str, _: &str, _: i64) -> Result<bool, StoreError> {
        panic!("panicking store")
    }
    fn list_updates(
        &self,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::UpdateRequestRow>, StoreError> {
        panic!("panicking store")
    }
}

impl jidoka_factory_store::Findings for Panicking {
    fn record_finding(
        &self,
        _: &jidoka_factory_store::NewFinding,
        _: i64,
    ) -> Result<u64, StoreError> {
        panic!("panicking store")
    }
    fn open_findings(
        &self,
        _: &str,
        _: Option<&str>,
    ) -> Result<Vec<jidoka_factory_store::StoredFinding>, StoreError> {
        panic!("panicking store")
    }
    fn update_finding(
        &self,
        _: u64,
        _: jidoka_domain::finding::FindingStatus,
        _: u32,
        _: i64,
    ) -> Result<bool, StoreError> {
        panic!("panicking store")
    }
    fn close_non_blocking(&self, _: &str, _: &str, _: i64) -> Result<usize, StoreError> {
        panic!("panicking store")
    }
    fn set_review_head(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("panicking store")
    }
    fn review_head(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ReviewHead>, StoreError> {
        panic!("panicking store")
    }
    fn record_post_merge_actions(
        &self,
        _: &str,
        _: &[jidoka_domain::finding::PostMergeAction],
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("panicking store")
    }
    fn post_merge_actions(
        &self,
        _: &str,
    ) -> Result<Vec<jidoka_domain::finding::PostMergeAction>, StoreError> {
        panic!("panicking store")
    }
    fn advance_with_findings(
        &self,
        _: &str,
        _: u64,
        _: Option<&jidoka_factory_store::Advance>,
        _: Option<&jidoka_factory_store::FindingsCommit>,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("panicking store")
    }
}

impl jidoka_factory_store::Intents for Panicking {
    fn record_intent(
        &self,
        _: &jidoka_factory_store::ForgeIntent,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn intent_by_id(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ForgeIntent>, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn pending_intents(
        &self,
        _: &str,
    ) -> Result<Vec<jidoka_factory_store::ForgeIntent>, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn complete_intent(&self, _: &str, _: i64) -> Result<(), jidoka_factory_store::Error> {
        panic!("panicking store")
    }
}

impl jidoka_factory_store::Enrolments for Panicking {
    fn create_enrolment(
        &self,
        _: &str,
        _: jidoka_auth::UserId,
        _: &[u8; 32],
        _: i64,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("create_enrolment")
    }
    fn list_enrolments(
        &self,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::Enrolment>, StoreError> {
        panic!("list_enrolments")
    }
    fn cancel_enrolment(
        &self,
        _: &str,
        _: jidoka_auth::UserId,
        _: bool,
        _: i64,
    ) -> Result<jidoka_factory_store::CancelEnrolment, StoreError> {
        panic!("cancel_enrolment")
    }
    fn redeem_enrolment(
        &self,
        _: &jidoka_factory_store::Admins,
        _: &str,
        _: &[u8; 32],
        _: i64,
    ) -> Result<Result<jidoka_auth::UserId, jidoka_factory_store::EnrolRefusal>, StoreError> {
        panic!("redeem_enrolment")
    }
    fn record_enrolment_refusal(&self, _: &str, _: &str, _: i64) -> Result<(), StoreError> {
        panic!("record_enrolment_refusal")
    }
    fn count_enrolment_refusals(&self, _: i64) -> Result<u32, StoreError> {
        panic!("count_enrolment_refusals")
    }
    fn reregister_outpost(&self, _: &str, _: i64) -> Result<u64, StoreError> {
        panic!("reregister_outpost")
    }
}

fn start_failed(worker: &str, reason: &str) -> String {
    serde_json::json!({"kind": "worker_start_failed", "worker": worker, "reason": reason})
        .to_string()
}

fn open_failures(world: &World) -> Vec<jidoka_factory_store::Failure> {
    use jidoka_factory_store::{FailureId, Failures};
    world
        .store
        .failures(None, true, FailureId(0), 100)
        .unwrap()
        .into_iter()
        .map(|(_, failure)| failure)
        .collect()
}

fn told(world: &World, project: &str, inbox: &jidoka_factory_store::Inbox) -> usize {
    use jidoka_factory_store::{MessageId, Messages};
    world
        .store
        .inbox(Some(project), inbox, false, MessageId(0), 100)
        .unwrap()
        .len()
}

#[test]
fn an_agent_that_could_not_be_started_is_a_failure_told_to_the_coordinator_and_the_people_until_it_says_it_is_working()
 {
    use jidoka_factory_store::{FailureId, Failures, Inbox, Standing, Thing};

    let mut world = world();
    world.report(
        "worker_start_failed",
        &start_failed("triage-p-1", "a Codex configuration defines jidoka"),
    );
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].kind.as_str(), open[0].subject.thing),
        ("start_failed", Thing::Worker)
    );
    assert_eq!(open[0].subject.name, "triage-p-1");
    assert_eq!(told(&world, "p", &Inbox::Coordinator), 1);
    assert_eq!(told(&world, "p", &Inbox::Human), 1);

    // The same again joins it and tells no one more.
    world.report("worker_start_failed", &start_failed("triage-p-1", "again"));
    assert_eq!(open_failures(&world)[0].events, 2);
    assert_eq!(told(&world, "p", &Inbox::Human), 1);

    // Another Worker's Agent could not be started either, and it stays a Failure when the first says something.
    world
        .store
        .place(
            &Key {
                issue: "p#1".to_owned(),
                role: "planner".to_owned(),
            },
            WorkerId("planner-x".to_owned()),
            4,
        )
        .unwrap();
    world.report("worker_start_failed", &start_failed("planner-x", "no kind"));
    assert_eq!(open_failures(&world).len(), 2);

    // The Worker says something: its Agent runs, and the Failure is over, its Alerts hidden.
    world.done("triage-p-1", "nonsense");
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].subject.name, "planner-x");
    assert_eq!(
        world.store.failure(FailureId(1)).unwrap().unwrap().standing,
        Standing::Resolved(jidoka_factory_store::Resolution::Cleared)
    );
    assert_eq!(
        told(&world, "p", &Inbox::Human),
        1,
        "the other Failure's Alert stays"
    );
}

#[test]
fn the_start_failure_of_a_worker_that_was_replaced_is_over_and_what_names_no_worker_is_none() {
    use jidoka_factory_store::{FailureId, Failures, Inbox, Resolution, Standing, Thing};

    let mut world = world();
    world.report(
        "worker_start_failed",
        &start_failed("triage-p-1", "no kind"),
    );
    assert_eq!(open_failures(&world).len(), 1);
    world
        .store
        .supersede(
            &Key {
                issue: "p#1".to_owned(),
                role: "triage".to_owned(),
            },
            WorkerId("triage-p-1b".to_owned()),
            5,
        )
        .unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none());
    assert_eq!(
        world.store.failure(FailureId(1)).unwrap().unwrap().standing,
        Standing::Resolved(Resolution::Replaced)
    );

    // A report that names no Worker, or one the Factory never placed, or is not JSON, is no Failure.
    for body in [
        "not json".to_owned(),
        r#"{"worker": "triage-p-1b"}"#.to_owned(),
        start_failed("nobody", "x"),
    ] {
        world.report("worker_start_failed", &body);
    }
    assert_eq!(open_failures(&world), []);

    // The Coordinator's Worker is a Failure of the Coordinator, which only the people are told of.
    world
        .store
        .place(
            &Key {
                issue: "p#0".to_owned(),
                role: "coordinator".to_owned(),
            },
            WorkerId("coordinator-p".to_owned()),
            6,
        )
        .unwrap();
    world.report("worker_start_failed", &start_failed("coordinator-p", "x"));
    let open = open_failures(&world);
    assert_eq!(open[0].subject.thing, Thing::Coordinator);
    assert_eq!(told(&world, "p", &Inbox::Human), 1);
    assert_eq!(told(&world, "p", &Inbox::Coordinator), 0);
}

impl jidoka_factory_store::SignIns for Panicking {
    fn sign_in(
        &self,
        _: &jidoka_auth::SignInId,
        _: jidoka_auth::UserId,
        _: jidoka_auth::Method,
        _: i64,
    ) -> Result<(), StoreError> {
        panic!("sign_in")
    }
    fn look_up_sign_in(
        &self,
        _: &jidoka_auth::SignInId,
        _: i64,
        _: jidoka_auth::Lifetime,
    ) -> Result<Option<jidoka_auth::UserId>, StoreError> {
        panic!("look_up_sign_in")
    }
    fn sign_out(&self, _: &jidoka_auth::SignInId, _: i64) -> Result<bool, StoreError> {
        panic!("sign_out")
    }
    fn sweep_sign_ins(&self, _: i64, _: jidoka_auth::Lifetime) -> Result<usize, StoreError> {
        panic!("sweep_sign_ins")
    }
    fn sign_ins_of(
        &self,
        _: jidoka_auth::UserId,
    ) -> Result<Vec<(jidoka_auth::SignInId, jidoka_auth::SignIn)>, StoreError> {
        panic!("sign_ins_of")
    }
}

impl jidoka_factory_store::Pendings for Panicking {
    fn keep_pending(
        &self,
        _: &jidoka_auth::PendingId,
        _: &jidoka_auth::Pending,
    ) -> Result<(), StoreError> {
        panic!("keep_pending")
    }
    fn take_pending(
        &self,
        _: &jidoka_auth::PendingId,
        _: &str,
        _: i64,
    ) -> Result<Option<String>, StoreError> {
        panic!("take_pending")
    }
    fn sweep_pendings(&self, _: i64) -> Result<usize, StoreError> {
        panic!("sweep_pendings")
    }
}

impl jidoka_factory_store::Registry for Panicking {
    fn keep_secret(
        &self,
        _: &str,
        _: &jidoka_factory_store::Sealed,
    ) -> Result<bool, jidoka_factory_store::Error> {
        panic!("keep_secret")
    }
    fn settings(&self) -> Result<jidoka_factory_store::Settings, jidoka_factory_store::Error> {
        panic!("settings")
    }
    fn set_settings(
        &self,
        _: &jidoka_factory_store::Settings,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("settings")
    }
    fn sign_in_forges(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeRow>, jidoka_factory_store::Error> {
        panic!("forges")
    }
    fn set_sign_in_forge(
        &self,
        _: &jidoka_factory_store::ForgeRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("forges")
    }
    fn remove_sign_in_forge(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        panic!("forges")
    }
    fn projects(&self) -> Result<Vec<jidoka_factory_store::ProjectRow>, StoreError> {
        panic!("projects")
    }
    fn set_project(
        &self,
        _: &jidoka_factory_store::ProjectRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), StoreError> {
        panic!("set_project")
    }
    fn remove_project(&self, _: &str) -> Result<bool, StoreError> {
        panic!("remove_project")
    }
    fn secret(&self, _: &str) -> Result<Option<jidoka_factory_store::Sealed>, StoreError> {
        panic!("secret")
    }
    fn rewrap_secrets(
        &self,
        _: &str,
        _: &dyn Fn(
            &str,
            &jidoka_factory_store::Sealed,
        )
            -> Result<jidoka_factory_store::Sealed, jidoka_factory_store::SecretError>,
    ) -> Result<usize, StoreError> {
        panic!("rewrap_secrets")
    }
}

impl jidoka_factory_store::Fleet for Panicking {
    fn set_hosts(&self, _: &str, _: &[(String, u32)]) -> Result<(), jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn hosts(&self) -> Result<Vec<jidoka_factory_store::HostRow>, jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn set_hosts_with_vitals(
        &self,
        _: &str,
        _: &[(String, u32, Option<jidoka_factory_store::HostVitals>)],
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn set_fault(
        &self,
        _: &str,
        _: &str,
        _: Option<i64>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn bind(
        &self,
        _: &jidoka_factory_store::WorkerId,
        _: &str,
        _: &str,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn bound(&self) -> Result<Vec<jidoka_factory_store::Bound>, jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn commands_for(
        &self,
        _: &str,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        panic!("fleet")
    }
    fn routed_to(
        &self,
        _: jidoka_factory_store::CommandId,
    ) -> Result<Option<String>, jidoka_factory_store::Error> {
        panic!("fleet")
    }
}

#[test]
fn a_host_that_an_outpost_says_has_a_fault_is_one_failure_and_is_open_to_work_again_when_it_says_it_is_clear()
 {
    use jidoka_factory_store::{Fleet, Inbox, MessageId, Messages, Thing};
    let mut world = world();
    world
        .store
        .set_hosts("o1", &[("a".to_owned(), 2), ("b".to_owned(), 1)])
        .unwrap();
    let faulty_since = |world: &World| -> Vec<Option<i64>> {
        world
            .store
            .hosts()
            .unwrap()
            .into_iter()
            .map(|host| host.faulty_since)
            .collect()
    };

    world.report(
        "host_fault",
        &serde_json::json!({"host": "a", "reason": "disk full"}).to_string(),
    );
    assert_eq!(faulty_since(&world), [Some(1), None]);
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(
        (open[0].kind.as_str(), open[0].subject.thing),
        ("host_fault", Thing::Host)
    );
    assert_eq!(
        (
            open[0].subject.name.as_str(),
            open[0].subject.outpost.as_deref()
        ),
        ("a", Some("o1"))
    );
    let outpost_inbox = |world: &World| {
        world
            .store
            .inbox(
                None,
                &Inbox::Outpost("o1".to_owned()),
                false,
                MessageId(0),
                100,
            )
            .unwrap()
            .len()
    };
    assert_eq!(outpost_inbox(&world), 1);

    // Said again, it joins the Failure and tells no one more; a body that says no Host is no fault.
    world.report("host_fault", &serde_json::json!({"host": "a"}).to_string());
    world.report("host_fault", "not json");
    world.report("host_fault", &serde_json::json!({"disk": "a"}).to_string());
    assert_eq!(open_failures(&world)[0].events, 2);
    assert_eq!(outpost_inbox(&world), 1);

    // A Host that was never said is a fault all the same, and the other Host is not affected.
    world.report("host_fault", &serde_json::json!({"host": "z"}).to_string());
    assert_eq!(open_failures(&world).len(), 2);
    assert_eq!(faulty_since(&world), [Some(1), None]);

    // A clear opens the Host to work again and ends its Failure only.
    world.report("host_clear", &serde_json::json!({"host": "a"}).to_string());
    world.report("host_clear", "not json");
    assert_eq!(faulty_since(&world), [None, None]);
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].subject.name, "z");
}

#[test]
fn a_host_fault_that_names_a_project_is_told_to_that_projects_inboxes_as_well_and_a_tools_event_is_only_recorded()
 {
    use jidoka_factory_store::Inbox;
    let mut world = world();
    world.report(
        "tools_installed",
        &serde_json::json!({"scope": "project", "host": "a", "project": "p", "tools": ["node@22"], "duration_ms": 5}).to_string(),
    );
    assert_eq!(open_failures(&world).len(), 0);

    world.report(
        "host_fault",
        &serde_json::json!({"host": "a", "reason": "node: could not be installed from mise.toml", "project": "p"}).to_string(),
    );
    assert_eq!(open_failures(&world).len(), 1);
    assert_eq!(told(&world, "p", &Inbox::Human), 1);
    assert_eq!(told(&world, "p", &Inbox::Coordinator), 1);

    world.report(
        "host_fault",
        &serde_json::json!({"host": "b", "reason": "disk full"}).to_string(),
    );
    assert_eq!(open_failures(&world).len(), 2);
    assert_eq!(told(&world, "p", &Inbox::Human), 1);

    // The Host is clear: both its Failures are over, the one a Project sees too.
    world.report("host_clear", &serde_json::json!({"host": "a"}).to_string());
    assert_eq!(open_failures(&world).len(), 1);
}

fn host_of(world: &World, worker: &str) -> Option<String> {
    use jidoka_factory_store::Fleet;
    world
        .store
        .bound()
        .unwrap()
        .into_iter()
        .find(|bound| bound.worker.0 == worker)
        .map(|bound| bound.host)
}

fn two_hosts(world: &World) {
    use jidoka_factory_store::Fleet;
    world
        .store
        .set_hosts("o1", &[("a".to_owned(), 1), ("b".to_owned(), 1)])
        .unwrap();
}

#[test]
fn a_worker_goes_on_the_lowest_named_host_with_room_and_its_step_waits_when_there_is_none() {
    let mut world = world();
    two_hosts(&world);
    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    assert_eq!(host_of(&world, &planner).as_deref(), Some("a"));

    // The Planner holds the slot of a, so the Developer goes on b.
    world.done(&planner, "planned");
    let developer = world.latest("developer");
    assert_eq!(host_of(&world, &developer).as_deref(), Some("b"));

    // Both hold a Worker: the Reviewer has no room, its Step waits and the Event is looked at again.
    let waited = world.done(&developer, "done");
    assert_eq!(
        waited,
        ["no Host of the Outpost takes new work of the reviewer Role"]
    );
    assert_eq!(world.stands(), at("develop"));

    // The Planner said its Step was done, so its slot is free, and the Reviewer goes there.
    world
        .store
        .hear(&WorkerId(planner), 5, Some(i64::MAX))
        .unwrap();
    let (skipped, failure) = world.driver.pass();
    assert_eq!((skipped.len(), failure.is_none()), (0, true));
    assert_eq!(world.stands(), at("review"));
    assert_eq!(
        host_of(&world, &world.latest("reviewer")).as_deref(),
        Some("a")
    );
}

#[test]
fn a_host_that_stays_faulty_past_the_slow_threshold_has_its_workers_replaced_on_another_host() {
    use jidoka_factory_store::Fleet;
    let world = world();
    two_hosts(&world);
    let worker = WorkerId("triage-p-1".to_owned());
    world.store.bind(&worker, "o1", "a").unwrap();
    let now = jidoka_factory_cli::clock::now_ms();

    // Past the fast threshold (five minutes) and not yet the slow one (fifteen): it stays.
    world
        .store
        .set_fault("o1", "a", Some(now - 10 * 60_000))
        .unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none());
    assert!(world.store.worker_standing(&worker).unwrap().unwrap().1);

    // Past the slow one: a new Worker takes its place on b, and it is superseded.
    world.store.set_fault("o1", "a", None).unwrap();
    world
        .store
        .set_fault("o1", "a", Some(now - 20 * 60_000))
        .unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none());
    let (key, current) = world.store.worker_standing(&worker).unwrap().unwrap();
    assert!(!current);
    let replacement = world
        .store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key == key)
        .unwrap()
        .worker;
    assert_ne!(replacement, worker);
    assert_eq!(host_of(&world, &replacement.0).as_deref(), Some("b"));

    // With both Hosts faulty there is nowhere to go, and the Worker stays.
    world
        .store
        .set_fault("o1", "b", Some(now - 20 * 60_000))
        .unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none());
    assert!(
        world
            .store
            .worker_standing(&replacement)
            .unwrap()
            .unwrap()
            .1
    );
}

/// Bob adopts the Project `p` and owns the Outposts `o0` to `o3`, but for `o2` when `o2_is_eve`: Eve owns it, and has no Access to `p`; she
/// adopts `q`.
fn owned(store: &Sqlite, o2_is_eve: bool) {
    use jidoka_auth::{Account, ProjectId};
    use jidoka_factory_store::People;
    let account = |id: &str, name: &str| Account {
        forge: "gitlab".to_owned(),
        id: id.to_owned(),
        username: name.to_owned(),
    };
    let admins = [("gitlab".to_owned(), "root".to_owned())];
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let root = directory.forge_sign_in(&account("1", "root"), 1)?;
            directory.invite(root, "gitlab", "bob", 1_000)?;
            directory.invite(root, "gitlab", "eve", 1_000)?;
            let bob = directory.forge_sign_in(&account("2", "bob"), 2)?;
            let eve = directory.forge_sign_in(&account("3", "eve"), 2)?;
            directory.adopt(bob, &ProjectId("p".to_owned()))?;
            directory.adopt(eve, &ProjectId("q".to_owned()))?;
            for outpost in ["o0", "o1", "o3"] {
                directory.register_outpost(bob, outpost)?;
            }
            directory.register_outpost(if o2_is_eve { eve } else { bob }, "o2")
        })
        .unwrap();
}

#[test]
fn a_worker_with_no_room_on_its_own_outpost_is_replaced_on_a_host_of_another_that_may_take_its_work()
 {
    use jidoka_factory_cli::silence::LINK;
    use jidoka_factory_store::Fleet;
    let now = jidoka_factory_cli::clock::now_ms();
    let worker = WorkerId("triage-p-1".to_owned());
    // The Worker is on o1's a, and o1 has b too; o2 has c and o3 has d, and o0 has room but is not an Outpost the Driver drives. Bob adopted
    // the Project and owns the Outposts; `o2` says what keeps o2 from taking the work, if anything does.
    let faulted = |faulty: &[(&str, &str)], o2: &str| {
        let mut world = world();
        world.driver = Driver::new(
            Arc::clone(&world.store),
            vec!["o1".to_owned(), "o2".to_owned(), "o3".to_owned()],
        );
        owned(&world.store, o2 == "no access");
        for outpost in ["o0", "o2", "o3"] {
            if !(outpost == "o2" && o2 == "quiet") {
                world.store.touch_outpost(outpost, now, LINK).unwrap();
            }
            let kind = if outpost == "o2" && o2 == "other kind" {
                "codex"
            } else {
                "claude-code"
            };
            world.store.set_kinds(outpost, &[kind.to_owned()]).unwrap();
        }
        world.store.set_hosts("o0", &[("z".to_owned(), 1)]).unwrap();
        two_hosts(&world);
        world.store.set_hosts("o2", &[("c".to_owned(), 1)]).unwrap();
        world.store.set_hosts("o3", &[("d".to_owned(), 1)]).unwrap();
        world.store.bind(&worker, "o1", "a").unwrap();
        for (outpost, host) in faulty {
            world
                .store
                .set_fault(outpost, host, Some(now - 20 * 60_000))
                .unwrap();
        }
        let (_, failure) = world.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
        world
    };
    let replaced_by = |world: &World| {
        let (key, current) = world.store.worker_standing(&worker).unwrap().unwrap();
        assert!(!current);
        let replacement = world
            .store
            .current_workers()
            .unwrap()
            .into_iter()
            .find(|one| one.key == key)
            .unwrap()
            .worker;
        let bound = world
            .store
            .bound()
            .unwrap()
            .into_iter()
            .find(|bound| bound.worker == replacement)
            .map(|bound| (bound.outpost, bound.host));
        (replacement, bound)
    };
    let commanded = |world: &World, outpost: &str, replacement: &WorkerId| {
        world
            .store
            .commands_for(outpost, 0, 100)
            .unwrap()
            .into_iter()
            .any(|command| command.worker == *replacement)
    };
    let own = [("o1", "a"), ("o1", "b")];

    // A Host of its own Outpost comes first.
    let world = faulted(&[("o1", "a")], "");
    let (_, bound) = replaced_by(&world);
    assert_eq!(bound, Some(("o1".to_owned(), "b".to_owned())));

    // With no Host of its own Outpost to take it, the replacement goes to the other Outpost, and its Command with it.
    let world = faulted(&own, "");
    let (replacement, bound) = replaced_by(&world);
    assert_eq!(bound, Some(("o2".to_owned(), "c".to_owned())));
    assert_eq!(host_of(&world, &replacement.0).as_deref(), Some("c"));
    assert!(commanded(&world, "o2", &replacement));
    assert!(!commanded(&world, "o1", &replacement));

    // An Outpost whose link is quiet, that does not run the Role's kind of Agent, or whose owner may not be sent the Project's work is gone
    // past, for the next that may take it.
    for why in ["quiet", "other kind", "no access"] {
        let world = faulted(&own, why);
        let (replacement, bound) = replaced_by(&world);
        assert_eq!(bound, Some(("o3".to_owned(), "d".to_owned())), "{why}");
        assert!(!commanded(&world, "o2", &replacement), "{why}");
        assert!(commanded(&world, "o3", &replacement), "{why}");
    }

    // With only such an Outpost left to take it, the Worker stays.
    let world = faulted(&[("o1", "a"), ("o1", "b"), ("o3", "d")], "quiet");
    assert!(world.store.worker_standing(&worker).unwrap().unwrap().1);
}

#[test]
fn a_worker_that_may_not_go_to_another_outpost_does_not_hold_its_slot_from_one_that_may() {
    use jidoka_factory_cli::silence::LINK;
    use jidoka_factory_store::Fleet;
    let now = jidoka_factory_cli::clock::now_ms();
    let mut world = world();
    world.driver = Driver::new(
        Arc::clone(&world.store),
        vec!["o1".to_owned(), "o2".to_owned()],
    );
    world
        .store
        .adopt_issue(
            &Issue {
                project: "q".into(),
                number: 1,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-q-1".into()),
            1,
        )
        .unwrap();
    // Both Workers are on o1's only Host, which is faulty; o2 has one slot, and Eve, who owns it, takes q's work and not p's.
    owned(&world.store, true);
    world.store.touch_outpost("o2", now, LINK).unwrap();
    world
        .store
        .set_kinds("o2", &["claude-code".to_owned()])
        .unwrap();
    world.store.set_hosts("o1", &[("a".to_owned(), 2)]).unwrap();
    world.store.set_hosts("o2", &[("c".to_owned(), 1)]).unwrap();
    let (p, q) = (WorkerId("triage-p-1".into()), WorkerId("triage-q-1".into()));
    world.store.bind(&p, "o1", "a").unwrap();
    world.store.bind(&q, "o1", "a").unwrap();
    world
        .store
        .set_fault("o1", "a", Some(now - 20 * 60_000))
        .unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none(), "{failure:?}");

    // p's Worker, first by id, could not go to o2 and stays; q's takes the slot all the same.
    assert!(world.store.worker_standing(&p).unwrap().unwrap().1);
    assert!(!world.store.worker_standing(&q).unwrap().unwrap().1);
    let replacement = world
        .store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key.issue == "q#1")
        .unwrap()
        .worker;
    assert_eq!(host_of(&world, &replacement.0).as_deref(), Some("c"));
}

#[test]
fn a_worker_on_a_host_with_a_fault_is_not_silent_for_it_and_is_when_the_fault_is_over() {
    use jidoka_factory_cli::layers::NoFiles;
    use jidoka_factory_cli::silence::{LINK, sweep};
    use jidoka_factory_store::Fleet;
    let world = world();
    world.store.set_hosts("o1", &[("a".to_owned(), 1)]).unwrap();
    let worker = WorkerId("triage-p-1".to_owned());
    world.store.bind(&worker, "o1", "a").unwrap();
    let outposts = ["o1".to_owned()];
    let start = jidoka_factory_cli::clock::now_ms();
    // The first look times the Worker from then; the Outpost keeps calling, as one that is up does, until two hours later.
    sweep(&*world.store, &NoFiles, &outposts, start).unwrap();
    let mut at = start;
    while at < start + 2 * 60 * 60_000 {
        at += LINK - 60_000;
        world.store.touch_outpost("o1", at, LINK).unwrap();
    }
    let silent = |world: &World| {
        open_failures(world)
            .into_iter()
            .filter(|failure| failure.kind == "silent")
            .count()
    };
    world.store.set_fault("o1", "a", Some(start)).unwrap();
    sweep(&*world.store, &NoFiles, &outposts, at).unwrap();
    assert_eq!(silent(&world), 0);
    world.store.set_fault("o1", "a", None).unwrap();
    sweep(&*world.store, &NoFiles, &outposts, at).unwrap();
    assert_eq!(silent(&world), 1);
}

impl jidoka_factory_store::Managers for Panicking {
    fn live_requests(
        &self,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn end_request(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn open_request(
        &self,
        _: &jidoka_factory_store::ManagerRequest,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn manager_request(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn pending_requests(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn answer_request(
        &self,
        _: &str,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn issue_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        panic!("managers")
    }
    fn manager_of(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::Manager>, jidoka_factory_store::Error> {
        panic!("managers")
    }
}
