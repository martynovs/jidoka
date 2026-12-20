//! The Outpost against a Factory that answers as the test says: what it does with answers the contract allows but the Outpost cannot use,
//! and with a store or a driver that fails.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeSet;
use std::future::{Future, ready};
use std::path::PathBuf;
use std::sync::Arc;

use jidoka_outpost_cli::events::to_wire;
use jidoka_outpost_cli::sync::{Error, Outpost, Settings};
use jidoka_outpost_driver::{Driver, Observation, Open, Probe, Terminal, TerminalId};
use jidoka_outpost_store::{Claim, CommandId, Event, Known, Outcome, OutpostStore, WorkerId};
use jidoka_outpost_store_sqlite::Sqlite;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, answer_request, ask_for_manager, claim, decide_step, escalate_request,
    manager_decide, manager_inbox, manager_reply, read_brief, read_commands, read_held,
    read_replies, read_requests, read_superseded, report_events, send_notice, take_manager_token,
};
use jidoka_protocol::types as wire;
use jidoka_testkit::FakeDriver;

#[path = "support/mise.rs"]
mod mise;

/// A Factory that answers each operation with a function of the test's choosing.
struct Link {
    read_commands: fn() -> Result<read_commands::Answer, read_commands::Error>,
    claim: fn() -> Result<claim::Answer, claim::Error>,
    read_held: fn() -> Result<read_held::Answer, read_held::Error>,
    report_events:
        fn(&report_events::Request) -> Result<report_events::Answer, report_events::Error>,
    read_superseded: fn() -> Result<read_superseded::Answer, read_superseded::Error>,
    advertise: fn(&advertise::Request) -> Result<advertise::Answer, advertise::Error>,
    read_brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
    read_replies: fn() -> Result<read_replies::Answer, read_replies::Error>,
}

fn cursor(value: i64) -> wire::Cursor {
    wire::Cursor(value)
}

fn start(id: &str, worker: &str) -> wire::Command {
    wire::Command {
        id: wire::CommandId(id.to_owned()),
        seq: cursor(id.parse().unwrap_or(0)),
        body: wire::CommandBody::StartWorker(wire::StartWorker {
            kind: "start_worker".to_owned(),
            worker: wire::WorkerId(worker.to_owned()),
            issue: wire::IssueId("i1".to_owned()),
            role: wire::RoleName("developer".to_owned()),
        }),
    }
}

fn silent() -> Link {
    Link {
        read_commands: || {
            Ok(wire::CommandPage {
                commands: vec![],
                next: cursor(0),
            })
        },
        claim: || {
            Err(LinkError::Refused(claim::Refusal::Status409(wire::Anon1 {
                reason: wire::RefusalReason::NotFound,
            })))
        },
        read_held: || Ok(wire::Held { held: cursor(0) }),
        report_events: |request| {
            Ok(wire::Held {
                held: request
                    .body
                    .events
                    .last()
                    .map_or(cursor(0), |event| event.seq.clone()),
            })
        },
        read_superseded: || {
            Ok(wire::SupersededPage {
                superseded: vec![],
                next: cursor(0),
            })
        },
        advertise: |request| {
            Ok(wire::Advertised {
                kinds: request.body.kinds.clone(),
                hosts: None,
                capabilities: request.body.capabilities.clone(),
                quotas: request.body.quotas.clone(),
                version: request.body.version.clone(),
                build_sha: request.body.build_sha.clone(),
            })
        },
        read_brief: || Err(LinkError::Refused(read_brief::Refusal::Status404)),
        read_replies: || {
            Ok(wire::ReplyPage {
                replies: vec![],
                next: cursor(0),
            })
        },
    }
}

impl Api for Link {
    fn read_commands(
        &self,
        _: read_commands::Request,
    ) -> impl Future<Output = Result<read_commands::Answer, read_commands::Error>> + Send {
        ready((self.read_commands)())
    }

    fn claim(
        &self,
        _: claim::Request,
    ) -> impl Future<Output = Result<claim::Answer, claim::Error>> + Send {
        ready((self.claim)())
    }

    fn report_events(
        &self,
        request: report_events::Request,
    ) -> impl Future<Output = Result<report_events::Answer, report_events::Error>> + Send {
        ready((self.report_events)(&request))
    }

    fn read_held(
        &self,
        _: read_held::Request,
    ) -> impl Future<Output = Result<read_held::Answer, read_held::Error>> + Send {
        ready((self.read_held)())
    }

    fn read_superseded(
        &self,
        _: read_superseded::Request,
    ) -> impl Future<Output = Result<read_superseded::Answer, read_superseded::Error>> + Send {
        ready((self.read_superseded)())
    }

    fn advertise(
        &self,
        request: advertise::Request,
    ) -> impl Future<Output = Result<advertise::Answer, advertise::Error>> + Send {
        ready((self.advertise)(&request))
    }

    fn read_requests(
        &self,
        _: read_requests::Request,
    ) -> impl Future<Output = Result<read_requests::Answer, read_requests::Error>> + Send {
        ready(Err(LinkError::Request("the link is down".to_owned())))
    }

    fn answer_request(
        &self,
        _: answer_request::Request,
    ) -> impl Future<Output = Result<answer_request::Answer, answer_request::Error>> + Send {
        ready(Err(LinkError::Refused(answer_request::Refusal::Status404)))
    }

    fn decide_step(
        &self,
        _: decide_step::Request,
    ) -> impl Future<Output = Result<decide_step::Answer, decide_step::Error>> + Send {
        ready(Err(LinkError::Refused(decide_step::Refusal::Status404)))
    }

    fn escalate_request(
        &self,
        _: escalate_request::Request,
    ) -> impl Future<Output = Result<escalate_request::Answer, escalate_request::Error>> + Send
    {
        ready(Err(LinkError::Refused(
            escalate_request::Refusal::Status404,
        )))
    }

    fn send_notice(
        &self,
        _: send_notice::Request,
    ) -> impl Future<Output = Result<send_notice::Answer, send_notice::Error>> + Send {
        ready(Err(LinkError::Refused(send_notice::Refusal::Status404)))
    }

    fn ask_for_manager(
        &self,
        _: ask_for_manager::Request,
    ) -> impl Future<Output = Result<ask_for_manager::Answer, ask_for_manager::Error>> + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn take_manager_token(
        &self,
        _: take_manager_token::Request,
    ) -> impl Future<Output = Result<take_manager_token::Answer, take_manager_token::Error>> + Send
    {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn manager_reply(
        &self,
        _: manager_reply::Request,
    ) -> impl Future<Output = Result<manager_reply::Answer, manager_reply::Error>> + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn manager_inbox(
        &self,
        _: manager_inbox::Request,
    ) -> impl Future<Output = Result<manager_inbox::Answer, manager_inbox::Error>> + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn manager_decide(
        &self,
        _: manager_decide::Request,
    ) -> impl Future<Output = Result<manager_decide::Answer, manager_decide::Error>> + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn read_replies(
        &self,
        _: read_replies::Request,
    ) -> impl Future<Output = Result<read_replies::Answer, read_replies::Error>> + Send {
        ready((self.read_replies)())
    }

    fn read_brief(
        &self,
        _: read_brief::Request,
    ) -> impl Future<Output = Result<read_brief::Answer, read_brief::Error>> + Send {
        ready((self.read_brief)())
    }

    fn read_pending_update(
        &self,
        _: jidoka_protocol::client::jidoka_link::read_pending_update::Request,
    ) -> impl Future<
        Output = Result<
            jidoka_protocol::client::jidoka_link::read_pending_update::Answer,
            jidoka_protocol::client::jidoka_link::read_pending_update::Error,
        >,
    > + Send {
        ready(Ok(wire::UpdateCheck { pending: None }))
    }

    fn report_update_status(
        &self,
        _: jidoka_protocol::client::jidoka_link::report_update_status::Request,
    ) -> impl Future<
        Output = Result<
            jidoka_protocol::client::jidoka_link::report_update_status::Answer,
            jidoka_protocol::client::jidoka_link::report_update_status::Error,
        >,
    > + Send {
        ready(Ok(wire::UpdateAck { recorded: true }))
    }

    fn enrol(
        &self,
        _: jidoka_protocol::client::jidoka_link::enrol::Request,
    ) -> impl Future<
        Output = Result<
            jidoka_protocol::client::jidoka_link::enrol::Answer,
            jidoka_protocol::client::jidoka_link::enrol::Error,
        >,
    > + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }
}

fn settings() -> Settings {
    Settings {
        agent: vec!["agent".to_owned()],
        work_dir: std::env::temp_dir().join(format!("jidoka-contract-{}", std::process::id())),
        page: 10,
        mcp: None,
    }
}

fn outpost(link: Link) -> Outpost<Link, Sqlite, FakeDriver> {
    Outpost::new(
        link,
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FakeDriver::default()),
        settings(),
    )
}

fn contract(outcome: &Result<jidoka_outpost_cli::sync::Report, Error>) -> bool {
    matches!(outcome, Err(Error::Contract(_)))
}

#[tokio::test]
async fn an_answer_the_outpost_cannot_use_is_a_contract_error() {
    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![wire::Command {
                id: wire::CommandId("one".to_owned()),
                ..start("1", "w1")
            }],
            next: cursor(1),
        })
    };
    assert!(contract(&outpost(link).pass().await));

    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![wire::Command {
                body: wire::CommandBody::StopWorker(wire::StopWorker {
                    kind: "stop_worker".to_owned(),
                    worker: wire::WorkerId("w1".to_owned()),
                }),
                ..start("1", "w1")
            }],
            next: cursor(1),
        })
    };
    assert!(contract(&outpost(link).pass().await));

    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(-1),
        })
    };
    assert!(contract(&outpost(link).pass().await));

    let mut link = silent();
    link.read_superseded = || {
        Ok(wire::SupersededPage {
            superseded: vec![wire::Superseded {
                seq: cursor(-1),
                worker: wire::WorkerId("w1".to_owned()),
            }],
            next: cursor(1),
        })
    };
    assert!(contract(&outpost(link).pass().await));

    let mut link = silent();
    link.read_superseded = || {
        Ok(wire::SupersededPage {
            superseded: vec![wire::Superseded {
                seq: cursor(1),
                worker: wire::WorkerId("w1".to_owned()),
            }],
            next: cursor(-1),
        })
    };
    assert!(contract(&outpost(link).pass().await));

    let mut link = silent();
    link.read_held = || Ok(wire::Held { held: cursor(-3) });
    assert!(contract(&outpost(link).pass().await));
}

#[tokio::test]
async fn a_page_that_does_not_move_the_cursor_ends_the_reading() {
    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(0),
        })
    };
    link.read_superseded = || {
        Ok(wire::SupersededPage {
            superseded: vec![wire::Superseded {
                seq: cursor(1),
                worker: wire::WorkerId("w9".to_owned()),
            }],
            next: cursor(0),
        })
    };
    let report = outpost(link).pass().await.unwrap();
    assert_eq!((report.read, report.stopped), (0, 0));
}

#[tokio::test]
async fn events_are_sent_again_only_while_the_factory_moves_its_cursor() {
    let driver = Arc::new(FakeDriver::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .record_event("worker_exited", r#"{"worker":"w1","status":1}"#, 1_000)
        .unwrap();
    let mut link = silent();
    link.report_events = |_| Ok(wire::Held { held: cursor(0) });
    let stuck = Outpost::new(link, Arc::clone(&store), Arc::clone(&driver), settings())
        .pass()
        .await
        .unwrap();
    assert_eq!(
        stuck.held, 0,
        "an answer that holds nothing new ends the sending"
    );
}

#[tokio::test]
async fn a_link_that_fails_is_a_link_error() {
    let mut link = silent();
    link.read_commands = || Err(LinkError::Request("down".to_owned()));
    assert!(matches!(outpost(link).pass().await, Err(Error::Link(_))));

    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = || Err(LinkError::Request("down".to_owned()));
    assert!(matches!(outpost(link).pass().await, Err(Error::Link(_))));

    let mut link = silent();
    link.read_superseded = || Err(LinkError::Request("down".to_owned()));
    assert!(matches!(outpost(link).pass().await, Err(Error::Link(_))));

    let mut link = silent();
    link.read_held = || Err(LinkError::Request("down".to_owned()));
    assert!(matches!(outpost(link).pass().await, Err(Error::Link(_))));

    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .record_event("worker_exited", r#"{"worker":"w1","status":1}"#, 1_000)
        .unwrap();
    let mut link = silent();
    link.report_events = |_| Err(LinkError::Request("down".to_owned()));
    let failing = Outpost::new(link, store, Arc::new(FakeDriver::default()), settings());
    assert!(matches!(failing.pass().await, Err(Error::Link(_))));
}

#[tokio::test]
async fn an_event_the_contract_cannot_carry_is_a_contract_error() {
    let store = Arc::new(Sqlite::memory().unwrap());
    store.record_event("something_new", "{}", 1).unwrap();
    let outpost = Outpost::new(silent(), store, Arc::new(FakeDriver::default()), settings());
    assert!(contract(&outpost.pass().await));
}

fn event(kind: &str, body: &str, at: i64, seq: u64) -> Event {
    Event {
        seq,
        at,
        kind: kind.to_owned(),
        body: body.to_owned(),
    }
}

#[test]
fn an_event_becomes_a_tagged_body_with_the_command_as_text() {
    let started = to_wire(&event(
        "worker_started",
        r#"{"worker":"w1","command":7}"#,
        0,
        3,
    ))
    .unwrap();
    assert_eq!(started.seq, cursor(3));
    assert_eq!(started.at, "1970-01-01T00:00:00Z");
    let wire::EventBody::WorkerStarted(body) = started.body else {
        panic!("started")
    };
    assert_eq!(
        (
            body.kind.as_str(),
            body.worker.0.as_str(),
            body.command.0.as_str()
        ),
        ("worker_started", "w1", "7")
    );
    let signalled = to_wire(&event(
        "worker_exited",
        r#"{"worker":"w1","status":"SIGKILL"}"#,
        0,
        1,
    ))
    .unwrap();
    assert!(matches!(signalled.body, wire::EventBody::WorkerExited(_)));
}

#[test]
fn an_event_that_is_not_one_is_refused_with_its_place() {
    assert!(
        to_wire(&event("worker_started", "not json", 0, 5))
            .unwrap_err()
            .contains("Event 5")
    );
    assert!(
        to_wire(&event("worker_started", "[1]", 0, 6))
            .unwrap_err()
            .contains("not an object")
    );
    assert!(
        to_wire(&event("unheard_of", "{}", 0, 7))
            .unwrap_err()
            .contains("unheard_of")
    );
    assert!(
        to_wire(&event("worker_stopped", r#"{"worker":"w"}"#, i64::MAX, 8)).is_err(),
        "a time out of range"
    );
    assert!(
        to_wire(&event("worker_stopped", r#"{"worker":"w"}"#, 0, u64::MAX)).is_err(),
        "a place out of range"
    );
}

/// A store that fails every call.
struct FaultStore;

fn fault() -> jidoka_outpost_store::Error {
    jidoka_outpost_store::Error::Storage("the disk is gone".to_owned())
}

impl OutpostStore for FaultStore {
    fn record_commands(&self, _: &[Known]) -> Result<(), jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn commands_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn unapplied(&self) -> Result<Vec<Known>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn receive(&self, _: &Claim, _: i64) -> Result<Outcome, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn reconcile(
        &self,
        _: &[(u64, WorkerId)],
        _: i64,
    ) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn superseded_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn seen(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn record_exit(
        &self,
        _: &str,
        _: &WorkerId,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn running(&self) -> Result<Vec<Known>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn exited(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn agents(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn record_event(&self, _: &str, _: &str, _: i64) -> Result<u64, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn events_after(&self, _: u64, _: u32) -> Result<Vec<Event>, jidoka_outpost_store::Error> {
        Err(fault())
    }
}

impl jidoka_outpost_store::Sessions for FaultStore {
    fn append_session_chunk(
        &self,
        _: &WorkerId,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
        _: &str,
        _: i64,
    ) -> Result<(), jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn session_offset(&self, _: &WorkerId, _: &str) -> Result<u64, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn list_sessions(
        &self,
    ) -> Result<Vec<jidoka_outpost_store::SessionRecord>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn session_content(&self, _: &WorkerId) -> Result<String, jidoka_outpost_store::Error> {
        Err(fault())
    }
}

/// A driver that fails every call.
struct FaultDriver;

fn broken() -> jidoka_outpost_driver::Error {
    jidoka_outpost_driver::Error::Driver("the driver is gone".to_owned())
}

impl Driver for FaultDriver {
    fn probe(&self) -> Result<Probe, jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn open(&self, _: &Open) -> Result<TerminalId, jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn list(&self) -> Result<Vec<Terminal>, jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn send(
        &self,
        _: &TerminalId,
        _: &jidoka_outpost_driver::Input,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn read(&self, _: &TerminalId, _: usize) -> Result<String, jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn observe(&self, _: u64) -> Result<Vec<Observation>, jidoka_outpost_driver::Error> {
        Err(broken())
    }
    fn close(&self, _: &TerminalId) -> Result<(), jidoka_outpost_driver::Error> {
        Err(broken())
    }
}

#[tokio::test]
async fn a_store_or_a_driver_that_fails_is_reported_as_such() {
    let on_store = Outpost::new(
        silent(),
        Arc::new(FaultStore),
        Arc::new(FakeDriver::default()),
        settings(),
    );
    assert!(matches!(on_store.pass().await, Err(Error::Store(_))));

    let on_driver = Outpost::new(
        silent(),
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FaultDriver),
        settings(),
    );
    assert!(
        matches!(on_driver.pass().await, Err(Error::Driver(_))),
        "the Agents are watched on every pass"
    );

    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .receive(
            &Claim {
                id: CommandId(1),
                worker: WorkerId("w1".to_owned()),
                granted: true,
            },
            1,
        )
        .unwrap();
    let adopting = Outpost::new(
        silent(),
        Arc::clone(&store),
        Arc::new(FaultDriver),
        settings(),
    );
    assert!(matches!(adopting.pass().await, Err(Error::Driver(_))));

    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = || {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    let opening = Outpost::new(
        link,
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FaultDriver),
        settings(),
    );
    assert!(matches!(opening.pass().await, Err(Error::Driver(_))));
}

/// A store with nothing in it that cannot say which supersessions it has recorded.
struct Hollow;

impl OutpostStore for Hollow {
    fn record_commands(&self, _: &[Known]) -> Result<(), jidoka_outpost_store::Error> {
        Ok(())
    }
    fn commands_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(0)
    }
    fn unapplied(&self) -> Result<Vec<Known>, jidoka_outpost_store::Error> {
        Ok(Vec::new())
    }
    fn receive(&self, _: &Claim, _: i64) -> Result<Outcome, jidoka_outpost_store::Error> {
        Ok(Outcome::Refused)
    }
    fn reconcile(
        &self,
        _: &[(u64, WorkerId)],
        _: i64,
    ) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(BTreeSet::new())
    }
    fn superseded_cursor(&self) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(0)
    }
    fn seen(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Err(fault())
    }
    fn record_exit(
        &self,
        _: &str,
        _: &WorkerId,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_outpost_store::Error> {
        Ok(false)
    }
    fn running(&self) -> Result<Vec<Known>, jidoka_outpost_store::Error> {
        Ok(Vec::new())
    }
    fn exited(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(BTreeSet::new())
    }
    fn agents(&self) -> Result<BTreeSet<WorkerId>, jidoka_outpost_store::Error> {
        Ok(BTreeSet::new())
    }
    fn record_event(&self, _: &str, _: &str, _: i64) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(1)
    }
    fn events_after(&self, _: u64, _: u32) -> Result<Vec<Event>, jidoka_outpost_store::Error> {
        Ok(Vec::new())
    }
}

impl jidoka_outpost_store::Sessions for Hollow {
    fn append_session_chunk(
        &self,
        _: &WorkerId,
        _: &str,
        _: &str,
        _: &str,
        _: u64,
        _: &str,
        _: i64,
    ) -> Result<(), jidoka_outpost_store::Error> {
        Ok(())
    }
    fn session_offset(&self, _: &WorkerId, _: &str) -> Result<u64, jidoka_outpost_store::Error> {
        Ok(0)
    }
    fn list_sessions(
        &self,
    ) -> Result<Vec<jidoka_outpost_store::SessionRecord>, jidoka_outpost_store::Error> {
        Ok(Vec::new())
    }
    fn session_content(&self, _: &WorkerId) -> Result<String, jidoka_outpost_store::Error> {
        Ok(String::new())
    }
}

#[tokio::test]
async fn a_failure_that_is_not_the_drivers_ends_the_pass_at_once() {
    let outpost = Outpost::new(
        silent(),
        Arc::new(Hollow),
        Arc::new(FakeDriver::default()),
        settings(),
    );
    assert!(matches!(outpost.pass().await, Err(Error::Store(_))));
}

#[tokio::test]
async fn a_work_directory_that_cannot_be_made_is_a_driver_error() {
    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = || {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    let in_a_file = Settings {
        work_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
        ..settings()
    };
    let outpost = Outpost::new(
        link,
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FakeDriver::default()),
        in_a_file,
    );
    let outcome = outpost.pass().await;
    assert!(
        matches!(&outcome, Err(Error::Driver(message)) if message.contains("Cargo.toml")),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn an_agent_that_ends_while_the_link_is_down_is_recorded_when_it_is_seen() {
    let driver = Arc::new(FakeDriver::default());
    let terminal = driver
        .open(&Open {
            name: "w-w1".to_owned(),
            argv: vec!["agent".to_owned()],
            cwd: std::env::temp_dir(),
            env: std::collections::BTreeMap::new(),
            labels: std::collections::BTreeMap::from([("worker".to_owned(), "w1".to_owned())]),
        })
        .unwrap();
    driver.exit(&terminal, jidoka_outpost_driver::Exit::Code(1));
    let store = Arc::new(Sqlite::memory().unwrap());
    let mut link = silent();
    link.read_held = || Err(LinkError::Request("down".to_owned()));
    let outpost = Outpost::new(link, Arc::clone(&store), driver, settings());
    assert!(matches!(outpost.pass().await, Err(Error::Link(_))));
    let kinds: Vec<String> = store
        .events_after(0, 10)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert_eq!(
        kinds,
        ["worker_exited"],
        "recorded in the outage, not after it"
    );
}

#[tokio::test]
async fn a_grant_for_a_worker_the_outpost_knows_is_superseded_starts_nothing() {
    // The Factory superseded w1 after the Outpost asked, and still grants the claim it was asked before.
    let mut link = silent();
    link.read_superseded = || {
        Ok(wire::SupersededPage {
            superseded: vec![wire::Superseded {
                seq: cursor(1),
                worker: wire::WorkerId("w1".to_owned()),
            }],
            next: cursor(1),
        })
    };
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = || {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    let driver = Arc::new(FakeDriver::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let outpost = Outpost::new(link, Arc::clone(&store), Arc::clone(&driver), settings());
    let report = outpost.pass().await.unwrap();
    assert_eq!(report.started, 0);
    assert_eq!(
        driver.started(),
        0,
        "no Agent for a Worker that is not current"
    );
    let kinds: Vec<String> = store
        .events_after(0, 10)
        .unwrap()
        .into_iter()
        .map(|event| event.kind)
        .collect();
    assert!(kinds.contains(&"grant_dropped".to_owned()), "{kinds:?}");
}

/// An Outpost with no program of its own, which asks the Factory for the kind of Agent of each Worker and its Brief.
fn kinds_outpost(link: Link) -> Outpost<Link, Sqlite, FakeDriver> {
    use jidoka_outpost_cli::sync::Mcp;
    Outpost::new(
        link,
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FakeDriver::default()),
        Settings {
            agent: vec![],
            mcp: Some(Mcp {
                tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                url: "http://127.0.0.1:1/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
            ..settings()
        },
    )
}

fn granting(read_brief: fn() -> Result<read_brief::Answer, read_brief::Error>) -> Link {
    let mut link = silent();
    link.read_commands = || {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = || {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    link.read_brief = read_brief;
    link
}

fn brief_of(kind: &str) -> wire::Brief {
    wire::Brief {
        tools: vec!["done".to_owned()],
        kind: wire::AgentKind(kind.to_owned()),
        text: "Do it.".to_owned(),
        host: None,
        repository: None,
        model: None,
        effort: None,
        subscription: None,
        read_only: None,
    }
}

#[tokio::test]
async fn a_kind_of_agent_this_outpost_does_not_run_is_not_started() {
    for link in [granting(|| Ok(brief_of("gemini")))] {
        let error = kinds_outpost(link).pass().await.unwrap_err();
        assert!(matches!(error, Error::Driver(_)), "{error}");
        assert!(error.to_string().contains("cannot run"), "{error}");
    }
    let refused = kinds_outpost(granting(|| Err(LinkError::Request("down".to_owned()))));
    assert!(matches!(refused.pass().await, Err(Error::Link(_))));
}

#[tokio::test]
async fn a_pi_agent_is_started_with_a_file_that_registers_the_endpoint_and_the_session_of_its_issue_and_role()
 {
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};
    let driver = Arc::new(FakeDriver::default());
    let outpost = Outpost::new(
        granting(|| Ok(brief_of("pi"))),
        Arc::new(Sqlite::memory().unwrap()),
        Arc::clone(&driver),
        Settings {
            agent: vec![],
            mcp: Some(Mcp {
                tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                url: "http://127.0.0.1:1/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
            ..settings()
        },
    );
    outpost.pass().await.unwrap();
    let terminal = driver.list().unwrap().remove(0).id;
    let argv = driver.argv(&terminal).unwrap();
    assert_eq!(argv.first().map(String::as_str), Some("pi"));
    let after = |flag: &str| {
        argv.iter()
            .position(|argument| argument == flag)
            .and_then(|at| argv.get(at + 1))
            .cloned()
            .unwrap_or_default()
    };
    let session = terminal_name(&jidoka_domain::command::WorkerId("i1-developer".to_owned()));
    assert_eq!(after("--session-id"), session);
    let text = std::fs::read_to_string(after("-e")).unwrap();
    assert!(
        text.contains("registerMcpServer") && text.contains("header --file"),
        "{text}"
    );
    assert!(text.contains("--raw"), "{text}");
}

/// A probe that finds no fault.
struct Well;

impl jidoka_outpost_cli::hosts::Probe for Well {
    fn fault(&self, _: &jidoka_outpost_cli::hosts::Host) -> Option<String> {
        None
    }
}

#[tokio::test]
async fn an_agent_works_in_the_directory_of_the_host_the_factory_bound_it_to_when_this_outpost_has_it()
 {
    use jidoka_outpost_cli::hosts::Host;
    use jidoka_outpost_cli::sync::terminal_name;

    let worker = jidoka_domain::command::WorkerId("w1".to_owned());
    let root = std::env::temp_dir().join(format!("jidoka-hosts-{}", std::process::id()));
    let host_dir = root.join("big");
    let outpost = |link: Link| {
        kinds_outpost(link).with_hosts(
            vec![Host {
                name: "big".to_owned(),
                slots: 1,
                dir: host_dir.clone(),
            }],
            Arc::new(Well),
        )
    };
    let bound =
        |name: Option<&'static str>| -> fn() -> Result<read_brief::Answer, read_brief::Error> {
            match name {
                Some("big") => || {
                    Ok(wire::Brief {
                        host: Some("big".to_owned()),
                        ..brief_of("claude-code")
                    })
                },
                Some(_) => || {
                    Ok(wire::Brief {
                        host: Some("elsewhere".to_owned()),
                        ..brief_of("claude-code")
                    })
                },
                None => || Ok(brief_of("claude-code")),
            }
        };

    // A Host that the Factory named and this Outpost has is where the Worker's directory is made; one it does not have, or none, is not.
    outpost(granting(bound(Some("elsewhere"))))
        .pass()
        .await
        .unwrap();
    assert!(!host_dir.join(terminal_name(&worker)).exists());
    outpost(granting(bound(None))).pass().await.unwrap();
    assert!(!host_dir.join(terminal_name(&worker)).exists());
    outpost(granting(bound(Some("big")))).pass().await.unwrap();
    assert!(host_dir.join(terminal_name(&worker)).exists());
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn an_agent_works_in_the_worktree_of_its_issue_and_role_which_is_made_once_and_kept() {
    use std::os::unix::fs::PermissionsExt as _;

    use jidoka_outpost_cli::worktree::Worktrees;

    let root = std::env::temp_dir().join(format!("jidoka-trees-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let program = root.join("git");
    std::fs::write(
        &program,
        "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/log\"\nif [ \"$1\" = clone ]; then for last; do :; done; mkdir -p \"$last/.git\"; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let with_repository = || {
        Ok(wire::Brief {
            repository: Some(wire::Repository {
                url: "https://forge.example/acme/widgets.git".to_owned(),
                branch: "jidoka/1".to_owned(),
                fresh: None,
            }),
            ..brief_of("claude-code")
        })
    };
    let process = |driver: &Arc<FakeDriver>| {
        use jidoka_outpost_cli::sync::Mcp;
        Outpost::new(
            granting(with_repository),
            Arc::new(Sqlite::memory().unwrap()),
            Arc::clone(driver),
            Settings {
                agent: vec![],
                mcp: Some(Mcp {
                    tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    tools: vec!["done".to_owned()],
                }),
                ..settings()
            },
        )
        .with_worktrees(Worktrees::new(program.clone()))
    };
    let argv_of = |driver: &Arc<FakeDriver>| {
        let terminal = driver.list().unwrap().remove(0).id;
        driver.argv(&terminal).unwrap()
    };
    // The Worker of the issue and Role starts, and its Worktree is made; a Worker of the same issue and Role after it, in another process,
    // finds the Worktree there and goes on with the conversation the first left in it.
    let (first, second) = (
        Arc::new(FakeDriver::default()),
        Arc::new(FakeDriver::default()),
    );
    process(&first).pass().await.unwrap();
    assert!(!argv_of(&first).contains(&"--continue".to_owned()));
    process(&second).pass().await.unwrap();
    assert!(argv_of(&second).contains(&"--continue".to_owned()));
    let log = std::fs::read_to_string(root.join("log")).unwrap();
    let clones = log
        .lines()
        .filter(|line| line.starts_with("clone "))
        .count();
    assert_eq!(clones, 1, "{log}");
    assert!(log.contains("fetch"), "{log}");
    let trees = std::fs::read_dir(settings().work_dir.join("worktrees"));
    // The Worktree is under the work directory of the Outpost, which has no Host here.
    assert!(trees.is_ok_and(|mut trees| trees.next().is_some()));

    // A Worktree that cannot be made keeps the Agent from starting, and the next pass tries again.
    std::fs::write(
        &program,
        "#!/bin/sh\necho \"no such repository\" >&2\nexit 128\n",
    )
    .unwrap();
    drop(std::fs::remove_dir_all(
        settings().work_dir.join("worktrees"),
    ));
    let error = process(&Arc::new(FakeDriver::default()))
        .pass()
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Driver(_)), "{error}");
    assert!(error.to_string().contains("no such repository"), "{error}");
    drop(std::fs::remove_dir_all(root));
}

/// Where the Forge of the fresh-start test is: a bare repository, found by a Brief that is a function and holds nothing of the test.
fn fresh_root() -> PathBuf {
    std::env::temp_dir().join(format!("jidoka-fresh-{}", std::process::id()))
}

/// The Brief of a Worker of the fresh-start test, of a kind and starting fresh or not.
fn brief(kind: &str, fresh: Option<bool>) -> wire::Brief {
    wire::Brief {
        repository: Some(wire::Repository {
            url: fresh_root().join("forge.git").display().to_string(),
            branch: "jidoka/1".to_owned(),
            fresh,
        }),
        ..brief_of(kind)
    }
}

/// Run git in `dir`, which must succeed, and what it printed.
fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=jidoka",
            "-c",
            "user.email=jidoka@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A Forge under `root`, made anew, whose branch `jidoka/1` holds one commit: the address to clone it from.
fn forge_with_branch(root: &std::path::Path) -> String {
    drop(std::fs::remove_dir_all(root));
    std::fs::create_dir_all(root).unwrap();
    git(
        root,
        &["init", "--quiet", "--bare", "-b", "main", "forge.git"],
    );
    git(root, &["clone", "--quiet", "forge.git", "seed"]);
    let seed = root.join("seed");
    git(
        &seed,
        &["commit", "--quiet", "--allow-empty", "-m", "first"],
    );
    git(
        &seed,
        &["push", "--quiet", "origin", "HEAD:main", "HEAD:jidoka/1"],
    );
    root.join("forge.git").display().to_string()
}

/// An initialized submodule in the Worktree at `dir`, of a repository made under `root`: git moves no Worktree that has one.
fn with_submodule(root: &std::path::Path, dir: &std::path::Path) {
    git(root, &["init", "--quiet", "-b", "main", "sub"]);
    git(
        &root.join("sub"),
        &["commit", "--quiet", "--allow-empty", "-m", "sub"],
    );
    let sub = root.join("sub").display().to_string();
    git(
        dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "--quiet",
            "add",
            sub.as_str(),
            "sub",
        ],
    );
}

/// The Worker on another Host, in a Worktree of its own under `root`, pushes a commit to `jidoka/1` and leaves what it did not commit: the
/// commit it pushed.
fn pushed_elsewhere(root: &std::path::Path, url: &str) -> String {
    let elsewhere = root.join("elsewhere");
    jidoka_outpost_cli::worktree::Worktrees::new("git")
        .ready(
            &elsewhere.join("repo"),
            &elsewhere.join("tree"),
            url,
            "jidoka/1",
            "jidoka/1-developer",
            None,
        )
        .unwrap();
    let tree = elsewhere.join("tree");
    std::fs::write(tree.join("pushed.txt"), "").unwrap();
    git(&tree, &["add", "pushed.txt"]);
    git(&tree, &["commit", "--quiet", "-m", "pushed"]);
    git(&tree, &["push", "--quiet", "origin", "HEAD:jidoka/1"]);
    std::fs::write(tree.join("left-elsewhere.txt"), "").unwrap();
    git(&tree, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn a_replacement_on_another_host_starts_from_the_pushed_branch_whatever_worktree_an_earlier_worker_left_there()
 {
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};
    use jidoka_outpost_cli::worktree::Worktrees;

    let root = fresh_root();
    let url = forge_with_branch(&root);
    let work_dir = root.join("here");
    let process = |read_brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
                   driver: &Arc<FakeDriver>| {
        Outpost::new(
            granting(read_brief),
            Arc::new(Sqlite::memory().unwrap()),
            Arc::clone(driver),
            Settings {
                agent: vec![],
                work_dir: work_dir.clone(),
                mcp: Some(Mcp {
                    tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    tools: vec!["done".to_owned()],
                }),
                ..settings()
            },
        )
        .with_worktrees(Worktrees::new("git"))
    };
    let argv_of = |driver: &Arc<FakeDriver>| {
        let terminal = driver.list().unwrap().remove(0).id;
        driver.argv(&terminal).unwrap()
    };

    // An earlier Worker of the issue and Role ran on this Host, and left what it did not commit, a submodule among it.
    process(
        || Ok(brief("claude-code", None)),
        &Arc::new(FakeDriver::default()),
    )
    .pass()
    .await
    .unwrap();
    let dir = work_dir
        .join("worktrees")
        .join(terminal_name(&WorkerId("i1-developer".to_owned())));
    std::fs::write(dir.join("left-here.txt"), "").unwrap();
    with_submodule(&root, &dir);

    let pushed = pushed_elsewhere(&root, &url);

    // Its replacement comes back here: it starts from what was pushed, with nothing of either, and with a conversation of its own.
    let replacement = Arc::new(FakeDriver::default());
    process(|| Ok(brief("claude-code", Some(true))), &replacement)
        .pass()
        .await
        .unwrap();
    assert!(!argv_of(&replacement).contains(&"--continue".to_owned()));
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let w1 = terminal_name(&WorkerId("w1".to_owned()));
    let mine = dir.with_file_name(format!("{name}.{w1}"));
    assert_eq!(git(&mine, &["rev-parse", "HEAD"]), pushed);
    assert_eq!(git(&mine, &["status", "--porcelain"]), "");
    assert!(mine.join("pushed.txt").exists());

    // What the earlier Worker here left stays where it was, on its branch, with the note of its conversation.
    assert!(dir.join("left-here.txt").exists() && dir.join("sub").join(".git").exists());
    assert!(dir.with_file_name(format!("{name}.session")).exists());
    assert_eq!(
        git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "jidoka/1-developer"
    );

    // The replacement started again keeps its Worktree, with what it did there, and goes on with its own conversation.
    std::fs::write(mine.join("kept.txt"), "").unwrap();
    let again = Arc::new(FakeDriver::default());
    process(|| Ok(brief("claude-code", Some(true))), &again)
        .pass()
        .await
        .unwrap();
    assert!(argv_of(&again).contains(&"--continue".to_owned()));
    assert!(mine.join("kept.txt").exists());
    drop(std::fs::remove_dir_all(root));
}

#[test]
fn a_fresh_start_with_no_issue_branch_starts_from_the_default_branch_the_forge_has_now() {
    use jidoka_outpost_cli::worktree::Worktrees;

    let root = std::env::temp_dir().join(format!("jidoka-default-{}", std::process::id()));
    let url = forge_with_branch(&root);
    let (repo, old) = (root.join("repo"), root.join("trees").join("old"));
    let ready = |fresh: Option<&str>| {
        Worktrees::new("git")
            .ready(&repo, &old, &url, "jidoka/1", "jidoka/1-developer", fresh)
            .unwrap()
    };
    // This Host's clone and a Worktree of it are from when the Forge's branches were at the first commit.
    ready(None);
    let first = git(&old, &["rev-parse", "HEAD"]);

    // The issue branch is gone from the Forge, and its default branch has moved on: a fresh start begins from it, not from the clone's.
    let seed = root.join("seed");
    git(
        &seed,
        &["push", "--quiet", "origin", "--delete", "jidoka/1"],
    );
    git(
        &seed,
        &["commit", "--quiet", "--allow-empty", "-m", "second"],
    );
    git(&seed, &["push", "--quiet", "origin", "HEAD:main"]);
    let second = git(&seed, &["rev-parse", "HEAD"]);
    let mine = ready(Some("w-r1"));
    assert_eq!(git(&mine, &["rev-parse", "HEAD"]), second);
    assert_eq!(git(&old, &["rev-parse", "HEAD"]), first);

    // A Forge whose default branch is another now has its Worktrees begin from that one.
    git(
        &seed,
        &["commit", "--quiet", "--allow-empty", "-m", "third"],
    );
    git(&seed, &["push", "--quiet", "origin", "HEAD:trunk"]);
    let third = git(&seed, &["rev-parse", "HEAD"]);
    git(
        &root.join("forge.git"),
        &["symbolic-ref", "HEAD", "refs/heads/trunk"],
    );
    let next = ready(Some("w-r2"));
    assert_eq!(git(&next, &["rev-parse", "HEAD"]), third);
    assert!(old.join(".git").exists() && mine.join(".git").exists());
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn an_outpost_with_hosts_and_a_program_asks_for_the_host_and_starts_where_it_is_not_named() {
    use jidoka_outpost_cli::hosts::Host;
    let hosts = vec![Host {
        name: "big".to_owned(),
        slots: 1,
        dir: std::env::temp_dir().join(format!("jidoka-hosts-program-{}", std::process::id())),
    }];
    let with_hosts = |link: Link| outpost(link).with_hosts(hosts.clone(), Arc::new(Well));
    // A Worker the Factory has no Brief for goes where Workers go without a Host.
    let refused = with_hosts(granting(|| {
        Err(LinkError::Refused(read_brief::Refusal::Status404))
    }));
    assert_eq!(refused.pass().await.unwrap().started, 1);
    // A Factory that cannot be asked is a link that failed, and the start is tried again on the next pass.
    let down = with_hosts(granting(|| Err(LinkError::Request("down".to_owned()))));
    assert!(matches!(down.pass().await, Err(Error::Link(_))));
}

#[tokio::test]
async fn an_agent_that_runs_on_through_a_restart_gets_the_tools_the_factory_says_or_none() {
    use jidoka_outpost_cli::mcp::{Replies as _, Tokens, Trouble};
    use jidoka_outpost_cli::sync::Mcp;

    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let process = |link: Link, tokens: &Arc<Tokens>| {
        Outpost::new(
            link,
            Arc::clone(&store),
            Arc::clone(&driver),
            Settings {
                agent: vec![],
                mcp: Some(Mcp {
                    tokens: Arc::clone(tokens),
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    tools: vec!["done".to_owned(), "requests".to_owned()],
                }),
                ..settings()
            },
        )
    };
    let tokens = Arc::new(Tokens::default());
    process(granting(|| Ok(brief_of("claude-code"))), &tokens)
        .pass()
        .await
        .unwrap();
    assert!(tokens.has(&jidoka_domain::command::WorkerId("w1".to_owned())));

    // The Outpost starts again with no bearers: the Factory says the Worker is no longer the current one, and it has none.
    let tokens = Arc::new(Tokens::default());
    process(
        granting(|| Err(LinkError::Refused(read_brief::Refusal::Status404))),
        &tokens,
    )
    .pass()
    .await
    .unwrap();
    assert!(tokens.has(&jidoka_domain::command::WorkerId("w1".to_owned())));
    // Or the Factory cannot be asked: the pass goes on, and the Agent has no bearer until it can be.
    let tokens = Arc::new(Tokens::default());
    process(
        granting(|| Err(LinkError::Request("down".to_owned()))),
        &tokens,
    )
    .pass()
    .await
    .unwrap();
    assert!(!tokens.has(&jidoka_domain::command::WorkerId("w1".to_owned())));

    // The Coordinator's calls over a link that is down are not a refusal, and over one that refuses are.
    let over = jidoka_outpost_cli::mcp::OverLink(silent());
    let w = jidoka_domain::command::WorkerId("c1".to_owned());
    assert!(matches!(over.requests(&w, 0).await, Err(Trouble::Down(_))));
    assert!(matches!(
        over.answer(&w, 1, "x").await,
        Err(Trouble::Refused)
    ));
    assert!(matches!(
        over.escalate(&w, 1, "x").await,
        Err(Trouble::Refused)
    ));
    assert!(matches!(over.notice(&w, "x").await, Err(Trouble::Refused)));
    assert!(matches!(
        over.decide(&w, 1, true).await,
        Err(Trouble::Refused)
    ));
}

#[tokio::test]
async fn outpost_advertises_configured_capabilities_and_probed_quotas() {
    use jidoka_outpost_cli::quota::{CapabilitySpec, QuotaProbeSpec};

    let dir = std::env::temp_dir().join(format!("jidoka-adv-quota-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let quota_file = dir.join("sub.json");
    std::fs::write(&quota_file, r#"{"utilization_pct": 42, "window": "5h"}"#).unwrap();

    let cap: CapabilitySpec = "mac-a:pi:gemini-neon:sub-agy".parse().unwrap();
    let probe: QuotaProbeSpec = format!("sub-agy=json:{}", quota_file.display())
        .parse()
        .unwrap();

    let mut link = silent();
    link.advertise = |request| {
        let caps = request
            .body
            .capabilities
            .as_ref()
            .expect("capabilities sent");
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].model, "gemini-neon");
        let quotas = request.body.quotas.as_ref().expect("quotas sent");
        assert_eq!(quotas.len(), 1);
        assert_eq!(quotas[0].utilization_pct, 42);
        Ok(wire::Advertised {
            kinds: request.body.kinds.clone(),
            hosts: request.body.hosts.clone(),
            capabilities: request.body.capabilities.clone(),
            quotas: request.body.quotas.clone(),
            version: request.body.version.clone(),
            build_sha: request.body.build_sha.clone(),
        })
    };

    let outpost = Outpost::new(
        link,
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FakeDriver::default()),
        settings(),
    )
    .with_capabilities_and_quotas(vec![cap], vec![probe]);
    // Two passes: first runs the probe, second hits the cached quota branch.
    outpost.pass().await.unwrap();
    outpost.pass().await.unwrap();
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn outpost_injects_git_config_count_hooks_when_default_branch_enables_strip_ai_trailers() {
    use jidoka_outpost_cli::mcp::WorkerGit;
    use jidoka_outpost_cli::mirror::Mirrors;
    use jidoka_outpost_cli::sync::Mcp;

    let root = fresh_root();
    drop(std::fs::remove_dir_all(&root));
    let origin = root.join("forge.git");
    let seed = root.join("seed");
    std::fs::create_dir_all(&origin).unwrap();
    std::fs::create_dir_all(&seed).unwrap();
    git(&origin, &["init", "--bare", "-b", "main"]);
    git(&seed, &["init", "-b", "main"]);
    std::fs::create_dir_all(seed.join(".jidoka")).unwrap();
    std::fs::write(
        seed.join(".jidoka/teardown.toml"),
        "cleanup = [\"exit 1\"]\nstrip_ai_trailers = true\n",
    )
    .unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-m", "enable trailer stripping"]);
    git(
        &seed,
        &["remote", "add", "origin", &origin.display().to_string()],
    );
    git(&seed, &["push", "-u", "origin", "main"]);

    let driver = Arc::new(FakeDriver::default());
    let mirrors = Arc::new(Mirrors::new("git", root.join("mirrors")));
    let work_dir = root.join("work");
    let store = Arc::new(Sqlite::memory().unwrap());
    let link = granting(|| {
        Ok(wire::Brief {
            read_only: Some(true),
            ..brief("claude-code", None)
        })
    });
    let outpost = Outpost::new(
        link,
        Arc::clone(&store),
        Arc::clone(&driver),
        Settings {
            agent: vec![],
            work_dir,
            mcp: Some(Mcp {
                tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                url: "http://127.0.0.1:1/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
            ..settings()
        },
    )
    .with_git(Arc::new(WorkerGit::new(mirrors)));
    outpost.pass().await.unwrap();
    let terminal = driver.list().unwrap().remove(0).id;
    let env = driver.env(&terminal).unwrap();
    assert_eq!(env.get("GIT_CONFIG_COUNT").map(String::as_str), Some("1"));
    assert_eq!(
        env.get("GIT_CONFIG_KEY_0").map(String::as_str),
        Some("core.hooksPath")
    );
    assert!(root.join("work/hooks/commit-msg").exists());

    // Mark w1 superseded in the Outpost store; next pass closes it and runs Outpost::retire_binding.
    store
        .reconcile(&[(1, jidoka_domain::command::WorkerId("w1".to_owned()))], 1)
        .unwrap();
    outpost.pass().await.unwrap();
    assert_eq!(driver.list().unwrap().len(), 0);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        drop(std::fs::set_permissions(
            root.join("work/hooks"),
            std::fs::Permissions::from_mode(0o755),
        ));
    }
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn watchdogs_pass_detects_startup_dialog_and_nudges_spin_loop() {
    let dir = std::env::temp_dir().join(format!(
        "jidoka-watchdogs-pass-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let driver = Arc::new(FakeDriver::default());
    let tid = driver
        .open(&Open {
            name: "w-spin".to_owned(),
            argv: vec!["agent".to_owned()],
            cwd: dir.clone(),
            env: std::collections::BTreeMap::new(),
            labels: std::collections::BTreeMap::from([("worker".to_owned(), "w-spin".to_owned())]),
        })
        .unwrap();
    // Simulate a startup trust dialog in the terminal buffer.
    driver
        .send(
            &tid,
            &jidoka_outpost_driver::Input::Text(
                "Do you trust the files in this folder? [y/N]".to_owned(),
            ),
        )
        .unwrap();
    // Simulate 3 identical failing tool calls + outage + refusal + failed Pi thinking + context_overflow + provider_auth_failed.
    let line =
        r#"{"tool_name":"bash","arguments":{"cmd":"false"},"result":"exit 1","is_error":true}"#;
    let outage = r#"{"http_status":503}"#;
    let refusal = r#"{"http_status":400}"#;
    let pi_err = r#"{"role":"assistant","stopReason":"error","content":[{"type":"thinking","thinking":"x"},{"type":"text","text":"err"}]}"#;
    let overflow = r#"{"error_code":"context_length_exceeded"}"#;
    let auth_err = r#"{"http_status":401}"#;
    std::fs::write(
        dir.join(".jidoka-session.jsonl"),
        format!("{line}\n{line}\n{line}\n{outage}\n{refusal}\n{pi_err}\n{overflow}\n{auth_err}\n"),
    )
    .unwrap();

    let store = Arc::new(Sqlite::memory().unwrap());
    let outpost = Outpost::new(
        silent(),
        Arc::clone(&store),
        Arc::clone(&driver),
        settings(),
    );
    outpost.pass().await.unwrap();

    // Verify spin-loop steering nudge and context-overflow renewal note were sent via Driver::send.
    let sent = driver.sent(&tid);
    assert!(
        sent.iter().any(|input| matches!(
            input,
            jidoka_outpost_driver::Input::Text(t) if t.contains("failing `bash`")
        )),
        "expected spin-loop nudge in sent inputs: {sent:?}"
    );
    assert!(
        sent.iter().any(|input| matches!(
            input,
            jidoka_outpost_driver::Input::Text(t) if t.contains("context window overflow")
        )),
        "expected context overflow renewal note in sent inputs: {sent:?}"
    );
    // Verify startup dialog and provider_auth_failed were reported as agent_asked events.
    let events = store.events_after(0, 100).unwrap();
    assert!(
        events.iter().any(|e| e.kind == "agent_asked"
            && e.body.contains("startup dialog waiting for human input")),
        "expected startup dialog agent_asked event: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e.kind == "agent_asked" && e.body.contains("provider_auth_failed")),
        "expected provider_auth_failed agent_asked event: {events:?}"
    );
    drop(std::fs::remove_dir_all(&dir));
}

#[tokio::test]
async fn advertise_reports_sampled_host_vitals() {
    use jidoka_outpost_cli::hosts::{Host, HostVitals, Probe, VitalsProbe};
    struct NoFault;
    impl Probe for NoFault {
        fn fault(&self, _: &Host) -> Option<String> {
            None
        }
    }
    struct FixedVitals;
    impl VitalsProbe for FixedVitals {
        fn sample(&self, _: &Host) -> HostVitals {
            HostVitals {
                avail_ram_mb: Some(2048),
                free_disk_mb: Some(4096),
                cpu_load_pct: Some(55),
            }
        }
    }
    let link = Link {
        advertise: |request| {
            let hosts = request.body.hosts.as_ref().unwrap();
            assert_eq!(hosts.len(), 1);
            let v = hosts[0].vitals.as_ref().unwrap();
            assert_eq!(v.avail_ram_mb, Some(2048));
            assert_eq!(v.free_disk_mb, Some(4096));
            assert_eq!(v.cpu_load_pct, Some(55));
            Ok(wire::Advertised {
                kinds: request.body.kinds.clone(),
                hosts: request.body.hosts.clone(),
                capabilities: None,
                quotas: None,
                version: None,
                build_sha: None,
            })
        },
        ..silent()
    };
    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let outpost = Outpost::new(link, store, driver, settings())
        .with_hosts(
            vec![Host {
                name: "h1".to_owned(),
                slots: 2,
                dir: PathBuf::from("."),
            }],
            Arc::new(NoFault),
        )
        .with_vitals_probe(Arc::new(FixedVitals));
    outpost.pass().await.unwrap();
}

fn on_big_with_a_repository() -> wire::Brief {
    wire::Brief {
        host: Some("big".to_owned()),
        repository: Some(wire::Repository {
            url: "https://forge.example/acme/widgets.git".to_owned(),
            branch: "jidoka/1".to_owned(),
            fresh: None,
        }),
        ..brief_of("claude-code")
    }
}

/// A `git` that makes the directory it is asked to clone into, as the Worktree of an issue and Role is made.
fn fake_git(root: &std::path::Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let program = root.join("git");
    std::fs::write(
        &program,
        "#!/bin/sh\nif [ \"$1\" = clone ]; then for last; do :; done; mkdir -p \"$last/.git\"; fi\nif [ \"$3\" = worktree ]; then mkdir -p \"$8\"; fi\n",
    )
    .unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

/// An Outpost in kinds mode that installs the Agents and the tools of a Project with the fake mise, and the events it recorded.
fn toolchained(
    link: Link,
    fake: &mise::Fake,
) -> (
    Outpost<Link, Sqlite, FakeDriver>,
    Arc<Sqlite>,
    Arc<FakeDriver>,
) {
    use jidoka_outpost_cli::hosts::Host;
    use jidoka_outpost_cli::sync::Mcp;
    use jidoka_outpost_cli::worktree::Worktrees;

    let (store, driver) = (
        Arc::new(Sqlite::memory().unwrap()),
        Arc::new(FakeDriver::default()),
    );
    let outpost = Outpost::new(
        link,
        Arc::clone(&store),
        Arc::clone(&driver),
        Settings {
            agent: vec![],
            work_dir: fake.root.join("work"),
            mcp: Some(Mcp {
                tokens: Arc::new(jidoka_outpost_cli::mcp::Tokens::default()),
                url: "http://127.0.0.1:1/mcp".to_owned(),
                tools: vec!["done".to_owned()],
            }),
            ..settings()
        },
    )
    .with_agents(vec![])
    .with_worktrees(Worktrees::new(fake_git(&fake.root)))
    .with_hosts(
        vec![Host {
            name: "big".to_owned(),
            slots: 1,
            dir: fake.root.join("big"),
        }],
        Arc::new(Well),
    )
    .with_toolchain(fake.toolchain());
    (outpost, store, driver)
}

/// The events an Outpost recorded of `kinds`, as their kind and body.
fn recorded(store: &Sqlite, kinds: &[&str]) -> Vec<(String, serde_json::Value)> {
    store
        .events_after(0, 100)
        .unwrap()
        .into_iter()
        .filter(|event| kinds.contains(&event.kind.as_str()))
        .map(|event| (event.kind, serde_json::from_str(&event.body).unwrap()))
        .collect()
}

#[tokio::test]
async fn with_a_toolchain_the_outpost_advertises_what_it_installed_and_starts_the_agent_by_its_pinned_path_after_installing_the_tools_of_its_worktree()
 {
    use std::sync::Mutex;
    static ADVERTISED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    let fake = mise::Fake::new("start");
    let mut link = granting(|| Ok(on_big_with_a_repository()));
    link.advertise = |request| {
        *ADVERTISED.lock().unwrap() = request
            .body
            .kinds
            .iter()
            .map(|kind| kind.0.clone())
            .collect();
        Ok(wire::Advertised {
            kinds: request.body.kinds.clone(),
            hosts: None,
            capabilities: None,
            quotas: None,
            version: None,
            build_sha: None,
        })
    };
    let (outpost, store, driver) = toolchained(link, &fake);
    outpost.pass().await.unwrap();

    // Claude Code, Codex, Pi and Antigravity are what this Host advertises, though none of them is on its `PATH`.
    assert_eq!(
        *ADVERTISED.lock().unwrap(),
        ["claude-code", "codex", "pi", "agy", "opencode"]
    );
    let terminal = driver.list().unwrap().remove(0).id;
    let argv = driver.argv(&terminal).unwrap();
    assert_eq!(
        argv[0],
        fake.binary(jidoka_domain::agent::AgentKind::ClaudeCode)
            .display()
            .to_string()
    );

    // The Agents were installed, then the tools of the Project in its Worktree, before the Agent was started.
    let installed = recorded(&store, &["tools_installed"]);
    assert_eq!(installed.len(), 2, "{installed:?}");
    assert_eq!(installed[0].1["scope"], "agents");
    assert_eq!(installed[1].1["scope"], "project");
    assert_eq!(installed[1].1["host"], "big");
    assert_eq!(installed[1].1["project"], "i1");
    for (_, body) in &installed {
        assert_eq!(body["tools"], serde_json::json!(["node@22.1.0"]));
        assert!(body["duration_ms"].as_i64().unwrap() >= 0, "{body}");
    }
    let runs = fake.runs();
    let project = runs.iter().rfind(|run| run.contains(":: install")).unwrap();
    assert!(project.contains("/big/worktrees/"), "{project}");
    assert!(
        store
            .events_after(0, 100)
            .unwrap()
            .iter()
            .all(|event| to_wire(event).is_ok()),
        "the Factory can read every one"
    );
}

#[tokio::test]
async fn a_kind_the_toolchain_could_not_provision_is_not_advertised_or_started_from_the_path_and_the_hosts_have_a_fault_until_it_is_mended()
 {
    use std::sync::Mutex;
    static ADVERTISED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    let fake = mise::Fake::new("unprovisioned");
    fake.agent(
        jidoka_domain::agent::AgentKind::OpenCode,
        Some("--standalone"),
    );
    let mut link = granting(|| Ok(brief_of("opencode")));
    link.advertise = |request| {
        *ADVERTISED.lock().unwrap() = request
            .body
            .kinds
            .iter()
            .map(|kind| kind.0.clone())
            .collect();
        Ok(wire::Advertised {
            kinds: request.body.kinds.clone(),
            hosts: None,
            capabilities: None,
            quotas: None,
            version: None,
            build_sha: None,
        })
    };
    let (outpost, store, driver) = toolchained(link, &fake);
    let error = outpost.pass().await.unwrap_err();
    assert!(
        error.to_string().contains("opencode is not provisioned")
            && error
                .to_string()
                .contains("missing read_only CLI flag(s): --standalone"),
        "{error}"
    );
    assert_eq!(
        *ADVERTISED.lock().unwrap(),
        ["claude-code", "codex", "pi", "agy"]
    );
    assert_eq!(driver.started(), 0);
    outpost.pass().await.unwrap_err();
    let told = recorded(
        &store,
        &[
            "host_fault",
            "host_clear",
            "worker_start_failed",
            "tools_installed",
        ],
    );
    let kinds: Vec<&str> = told.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        ["host_fault", "worker_start_failed"],
        "once each, and no install is told that is not complete"
    );
    assert!(
        told[0].1["reason"]
            .as_str()
            .unwrap()
            .contains("--standalone"),
        "{told:?}"
    );
    assert!(told[0].1["project"].is_null());

    // The binary is mended: the next pass installs again, the fault ends and the Agent starts.
    fake.agent(jidoka_domain::agent::AgentKind::OpenCode, None);
    outpost.pass().await.unwrap();
    assert_eq!(driver.started(), 1);
    assert_eq!(
        *ADVERTISED.lock().unwrap(),
        ["claude-code", "codex", "pi", "agy", "opencode"]
    );
    let kinds: Vec<String> = recorded(&store, &["host_fault", "host_clear", "tools_installed"])
        .into_iter()
        .map(|(kind, _)| kind)
        .collect();
    assert_eq!(kinds, ["host_fault", "tools_installed", "host_clear"]);
}

#[tokio::test]
async fn tools_of_a_project_that_cannot_be_installed_stop_the_start_with_a_fault_of_the_host_that_names_the_project_until_they_are()
 {
    let fake = mise::Fake::new("project-fault");
    fake.fail(
        "project",
        "mise ERROR Failed to install node@22.1.0: download failed\nmise ERROR (mise.toml)\n",
    );
    let (outpost, store, driver) = toolchained(granting(|| Ok(on_big_with_a_repository())), &fake);
    outpost.pass().await.unwrap_err();
    outpost.pass().await.unwrap_err();
    assert_eq!(
        driver.started(),
        0,
        "no Agent starts with the tools of its Project missing"
    );

    fake.mend("project");
    outpost.pass().await.unwrap();
    assert_eq!(driver.started(), 1);
    outpost.pass().await.unwrap();

    let told = recorded(&store, &["host_fault", "host_clear", "worker_start_failed"]);
    let kinds: Vec<&str> = told.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "host_clear",
            "worker_start_failed",
            "host_fault",
            "host_clear"
        ]
    );
    let reason = told[1].1["reason"].as_str().unwrap();
    assert!(
        reason.starts_with("mise could not install node@22.1.0 from mise.toml: "),
        "{reason}"
    );
    assert_eq!(told[2].1["host"], "big");
    assert_eq!(told[2].1["project"], "i1");
    assert_eq!(told[2].1["reason"].as_str().unwrap(), reason);
}
