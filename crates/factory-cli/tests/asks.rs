//! What an Agent asks: the Outpost reports the question, and the Factory sends the Project's Coordinator a Decision request in the Worker's
//! name, once; the reply comes back to the Inbox of the Agent that asked.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::Arc;

use jidoka_factory_cli::drive::Driver;
use jidoka_factory_store::{
    Event, Inbox, Issue, MessageId, Messages, Replier, Sender, Store, WorkerId,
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
    fn ask(&mut self, worker: &str, question: &str) {
        self.report(
            "agent_asked",
            &serde_json::json!({"worker": worker, "question": question}).to_string(),
        );
    }

    fn report(&mut self, kind: &str, body: &str) {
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
        let (_, failure) = self.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
    }

    fn coordinator(&self) -> Vec<(MessageId, jidoka_factory_store::Message)> {
        self.store
            .inbox(Some("p"), &Inbox::Coordinator, false, MessageId(0), 100)
            .unwrap()
    }
}

#[test]
fn a_question_of_the_current_worker_is_a_decision_request_in_its_name_and_the_answer_comes_back() {
    let mut world = world();
    world.ask("triage-p-1", "Which database?");
    let asked = world.coordinator();
    assert_eq!(asked.len(), 1);
    let (id, request) = &asked[0];
    assert_eq!(request.body, "Which database?");
    assert_eq!(
        request.from,
        Some(Sender::Agent {
            issue: "p#1".to_owned(),
            role: "triage".to_owned()
        })
    );

    // The Coordinator answers, and the Reply is in the Inbox of the Agent that asked.
    let replied = world
        .store
        .reply(*id, Replier::Coordinator, None, "Postgres", 5)
        .unwrap();
    assert!(replied.delivered.is_some());
    let inbox = world
        .store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#1".to_owned(),
                role: "triage".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].1.body, "Postgres");
}

#[test]
fn a_question_that_waits_is_not_asked_twice_and_one_that_was_answered_may_be_asked_again() {
    let mut world = world();
    world.ask("triage-p-1", "Which database?");
    world.ask("triage-p-1", "Which database?");
    world.ask("triage-p-1", "Which cache?");
    assert_eq!(world.coordinator().len(), 2);
    let first = world.coordinator()[0].0;
    world
        .store
        .reply(first, Replier::Coordinator, None, "Postgres", 5)
        .unwrap();
    world.ask("triage-p-1", "Which database?");
    assert_eq!(world.coordinator().len(), 3);
}

#[test]
fn what_is_not_the_question_of_a_current_worker_is_no_ones() {
    let mut world = world();
    world.ask("nobody", "Who am I?");
    world.ask("triage-p-1", "a\u{0}b");
    world.report("agent_asked", "not json");
    world.report("agent_asked", r#"{"worker": "triage-p-1"}"#);
    world.report("agent_asked", r#"{"question": "Whose?"}"#);
    // Another issue's Worker, which is current, asks in its own name.
    world
        .store
        .adopt_issue(
            &Issue {
                project: "p".into(),
                number: 2,
                title: "t".into(),
            },
            "triage",
            WorkerId("triage-p-2".into()),
            2,
        )
        .unwrap();
    assert_eq!(world.coordinator().len(), 0);
    world.ask("triage-p-2", "Mine?");
    assert_eq!(world.coordinator().len(), 1);
}
