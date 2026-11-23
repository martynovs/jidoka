//! An optional Step ([work](../../../docs/work.md)): a Course that reaches one asks the Project's Coordinator whether it runs, and the
//! decision, which the Coordinator or a person makes, is what the Course follows.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use jidoka_domain::message::{Refusal, Sender};
use jidoka_domain::pipeline::State;
use jidoka_factory_cli::coordinator;
use jidoka_factory_cli::decisions::{decide, is_about_a_step};
use jidoka_factory_cli::drive::{Driver, from_json};
use jidoka_factory_store::{
    Error, Event, Inbox, Issue, Kind, MessageId, Messages, Replier, Store, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;

/// A Project whose Pipeline `ui` has an optional Step, with its issue at the second Step, waiting for a decision.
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
                project: "p".to_owned(),
                number: 1,
                title: "t".to_owned(),
            },
            "triage",
            WorkerId("triage-p-1".to_owned()),
            1,
        )
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store
        .touch_outpost(
            "o1",
            jidoka_factory_cli::clock::now_ms(),
            jidoka_factory_cli::silence::LINK,
        )
        .unwrap();
    store
        .set_pipeline(
            &jidoka_factory_store::project_scope("p"),
            "ui",
            Some(
                &jidoka_factory_cli::pipelines::parse(
                    r#"{"steps": [
                    {"name": "write", "role": "writer", "routes": {"written": "look"}},
                    {"name": "look", "role": "ui_reviewer", "optional": true,
                     "routes": {"approved": null, "not_run": null}}
                ]}"#,
                )
                .unwrap(),
            ),
        )
        .unwrap();
    World {
        driver: Driver::new(Arc::clone(&store), vec!["o1".to_owned()]),
        store,
        seq: 0,
    }
}

impl World {
    fn done(&mut self, worker: &str, outcome: &str) {
        self.seq += 1;
        self.store
            .accept_events(
                "o1",
                &[Event {
                    seq: self.seq,
                    at: 1,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({"worker": worker, "outcome": outcome}).to_string(),
                }],
            )
            .unwrap();
        let (skipped, failure) = self.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
        assert_eq!(skipped, vec![]);
    }

    /// The Course has reached the optional Step: the Decision request about it.
    fn reach_the_step(&mut self) -> MessageId {
        self.done("triage-p-1", "ui");
        let writer = self
            .store
            .current_workers()
            .unwrap()
            .into_iter()
            .find(|one| one.key.role == "writer")
            .unwrap()
            .worker
            .0;
        self.done(&writer, "written");
        self.requests().first().unwrap().0
    }

    fn requests(&self) -> Vec<(MessageId, jidoka_factory_store::Message)> {
        self.store
            .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
            .unwrap()
    }

    fn state(&self) -> State {
        from_json(&self.store.course("p#1").unwrap().unwrap().state)
            .unwrap()
            .state()
            .clone()
    }

    fn roles(&self) -> Vec<String> {
        self.store
            .current_workers()
            .unwrap()
            .into_iter()
            .map(|one| one.key.role)
            .collect()
    }
}

#[test]
fn a_course_that_reaches_an_optional_step_asks_the_coordinator_which_is_placed_for_it() {
    let mut world = world();
    let request = world.reach_the_step();
    let message = world.store.message(request).unwrap().unwrap();
    assert_eq!(message.kind, Kind::DecisionRequest);
    assert_eq!(
        message.from,
        Some(Sender::Step {
            issue: "p#1".to_owned(),
            step: "look".to_owned()
        })
    );
    assert!(message.body.contains("look"), "{}", message.body);
    assert!(matches!(world.state(), State::Deciding(_)));
    assert!(world.roles().contains(&"coordinator".to_owned()));
    assert!(!world.roles().contains(&"ui_reviewer".to_owned()));
    assert!(is_about_a_step(&*world.store, request).unwrap());
    // Asked once, however often the Driver looks.
    world.driver.pass();
    assert_eq!(world.requests().len(), 1);
}

#[test]
fn deciding_that_the_step_runs_places_its_worker_and_closes_the_request() {
    let mut world = world();
    let request = world.reach_the_step();
    let replied = decide(&*world.store, request, true, Replier::Coordinator, None, 5).unwrap();
    assert_eq!(replied.closed, [request]);
    assert!(matches!(world.state(), State::At(_)));
    assert!(world.roles().contains(&"ui_reviewer".to_owned()));
    assert_eq!(world.requests(), []);
    // It is decided once.
    assert!(matches!(
        decide(&*world.store, request, false, Replier::Coordinator, None, 6).unwrap_err(),
        Error::Message(Refusal::NotOpen)
    ));
}

#[test]
fn deciding_that_the_step_does_not_run_follows_its_route_for_that_and_ends_the_course() {
    let mut world = world();
    let request = world.reach_the_step();
    decide(&*world.store, request, false, Replier::Coordinator, None, 5).unwrap();
    assert_eq!(world.state(), State::Completed);
    assert!(!world.roles().contains(&"ui_reviewer".to_owned()));
    assert_eq!(
        world.roles(),
        ["coordinator"],
        "every Worker of the issue ended with the Course"
    );
    let state = world.store.course("p#1").unwrap().unwrap().state;
    assert!(state.contains("not_run"), "{state}");
}

#[test]
fn what_is_not_a_step_request_and_what_the_rules_forbid_is_refused_and_changes_nothing() {
    let mut world = world();
    let request = world.reach_the_step();
    // A request that is not about a Step, and a Message that is not there.
    let other = world
        .store
        .send_request(
            "p",
            Sender::Agent {
                issue: "p#1".to_owned(),
                role: "writer".to_owned(),
            },
            "Which?",
            3,
        )
        .unwrap();
    assert!(matches!(
        decide(&*world.store, other, true, Replier::Coordinator, None, 5).unwrap_err(),
        Error::Message(Refusal::NotARequest)
    ));
    assert!(matches!(
        decide(
            &*world.store,
            MessageId(999),
            true,
            Replier::Coordinator,
            None,
            5
        )
        .unwrap_err(),
        Error::Message(Refusal::NoSuchMessage)
    ));
    assert!(!is_about_a_step(&*world.store, other).unwrap());
    assert!(!is_about_a_step(&*world.store, MessageId(999)).unwrap());
    // A person decides only what was passed to them; the Coordinator, what was not.
    assert!(matches!(
        decide(&*world.store, request, true, Replier::Person, None, 5).unwrap_err(),
        Error::Message(Refusal::NotYours)
    ));
    assert!(matches!(world.state(), State::Deciding(_)));
    world
        .store
        .escalate(request, "A person must decide", 6)
        .unwrap();
    assert!(matches!(
        decide(&*world.store, request, true, Replier::Coordinator, None, 7).unwrap_err(),
        Error::Message(Refusal::NotYours)
    ));
    assert!(matches!(world.state(), State::Deciding(_)));
    // A decision on a Course that is not at the Step is refused: the Step request of a Course that was dropped from under it.
    let escalation = world
        .store
        .inbox(Some("p"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap()[0]
        .0;
    assert!(is_about_a_step(&*world.store, escalation).unwrap());
    decide(
        &*world.store,
        request,
        true,
        Replier::Person,
        Some(jidoka_auth::UserId(1)),
        8,
    )
    .unwrap();
    assert!(matches!(world.state(), State::At(_)));
    assert_eq!(
        world
            .store
            .inbox(Some("p"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap(),
        [],
        "the Escalation is closed with the request"
    );
}

#[test]
fn the_coordinator_cannot_answer_a_step_request_with_text_and_a_waiting_coordinator_is_placed_by_the_driver()
 {
    let mut world = world();
    let request = world.reach_the_step();
    let project = "p";
    assert!(matches!(
        coordinator::answer(&*world.store, project, request, "yes", 5).unwrap_err(),
        Error::Message(Refusal::NotARequest)
    ));
    assert!(matches!(world.state(), State::Deciding(_)));
    // Where no Coordinator is current, the next look places one for the request that waits.
    world
        .store
        .supersede(
            &coordinator::key_of("p"),
            WorkerId("coordinator-p-again".to_owned()),
            9,
        )
        .unwrap();
    assert_eq!(
        coordinator::ensure_where_waiting(&*world.store, 10).unwrap(),
        0
    );
}

#[tokio::test]
async fn the_coordinator_decides_over_the_link_and_only_what_is_its_own_to_decide() {
    use jidoka_factory_cli::service::Service;
    use jidoka_protocol::client::Error as LinkError;
    use jidoka_protocol::client::jidoka_link::{Api, decide_step, read_requests};
    use jidoka_protocol::types::CoordinatorDecides;

    let mut world = world();
    let request = world.reach_the_step();
    let other = world
        .store
        .send_request(
            "p",
            Sender::Agent {
                issue: "p#1".to_owned(),
                role: "writer".to_owned(),
            },
            "Which?",
            3,
        )
        .unwrap();
    let service = Service::new(Arc::clone(&world.store), "o1".to_owned());
    let boss = world
        .store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|one| one.key == coordinator::key_of("p"))
        .unwrap()
        .worker
        .0;
    let asked = service
        .read_requests(read_requests::Request {
            id: boss.clone(),
            after: Some("0".to_owned()),
            limit: None,
        })
        .await
        .unwrap();
    assert_eq!(asked.requests[0].from, "p#1 step look");
    let call = |id: &str, message: MessageId, run: bool| {
        let (service, id) = (&service, id.to_owned());
        async move {
            service
                .decide_step(decide_step::Request {
                    id,
                    message: message.0.to_string(),
                    body: CoordinatorDecides { run },
                })
                .await
        }
    };
    assert!(matches!(
        call("triage-p-1", request, true).await.unwrap_err(),
        LinkError::Refused(decide_step::Refusal::Status404)
    ));
    assert!(matches!(
        call(&boss, other, true).await.unwrap_err(),
        LinkError::Refused(decide_step::Refusal::Status409)
    ));
    assert!(matches!(world.state(), State::Deciding(_)));
    let decided = call(&boss, request, true).await.unwrap();
    assert_eq!(decided.closed.len(), 1);
    assert!(matches!(world.state(), State::At(_)));
    assert!(matches!(
        call(&boss, request, true).await.unwrap_err(),
        LinkError::Refused(decide_step::Refusal::Status409)
    ));
}

#[test]
fn a_decision_on_a_course_that_is_not_a_pipelines_or_is_not_at_the_step_is_refused() {
    use jidoka_factory_cli::drive::decided;
    use jidoka_factory_store::CourseRow;

    let row = |pipeline: &str, state: &str| CourseRow {
        pipeline: pipeline.to_owned(),
        state: state.to_owned(),
    };
    let deciding = r#"{"state":{"deciding":"look"},"visits":[]}"#;
    decided("p#1", &row("nothing", deciding), "look", true).unwrap_err();
    decided("p#1", &row("dev", "not json"), "look", true).unwrap_err();
    decided(
        "p#1",
        &row("dev", r#"{"state":{"at":"plan"},"visits":[]}"#),
        "look",
        true,
    )
    .unwrap_err();
    decided("p#1", &row("dev", deciding), "plan", true).unwrap_err();
    // The Step is not one of the Pipeline's: the Course cannot follow the route for not running it.
    decided("p#1", &row("dev", deciding), "look", false).unwrap_err();
}
