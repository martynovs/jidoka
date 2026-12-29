//! The Outpost against a Factory that answers as the test says: what it does with answers the contract allows but the Outpost cannot use,
//! and with a store or a driver that fails.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, ready};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use jidoka_outpost_cli::events::to_wire;
use jidoka_outpost_cli::mcp::WorkerGit;
use jidoka_outpost_cli::mirror::Mirrors;
use jidoka_outpost_cli::sync::{Error, Outpost, Settings};
use jidoka_outpost_cli::worktree::Worktrees;
use jidoka_outpost_driver::{Driver, Observation, Open, Probe, Terminal, TerminalId};
use jidoka_outpost_store::{Claim, CommandId, Event, Known, Outcome, OutpostStore, WorkerId};
use jidoka_outpost_store_sqlite::Sqlite;
use jidoka_protocol::client::Error as LinkError;
use jidoka_protocol::client::jidoka_link::{
    Api, advertise, answer_request, ask_for_manager, claim, decide_step, escalate_request,
    manager_decide, manager_inbox, manager_reply, offer_forge_key, read_brief, read_commands,
    read_held, read_mirror_route, read_replies, read_requests, read_superseded, report_events,
    send_notice, take_manager_token, write_guarded_handoff_decision, write_input_resolution,
};
use jidoka_protocol::types as wire;
use jidoka_testkit::FakeDriver;

#[path = "contract/provisioning.rs"]
mod provisioning;

/// A Factory that answers each operation with a function of the test's choosing.
struct Link {
    read_commands:
        fn(&read_commands::Request) -> Result<read_commands::Answer, read_commands::Error>,
    claim: fn(&claim::Request) -> Result<claim::Answer, claim::Error>,
    read_held: fn() -> Result<read_held::Answer, read_held::Error>,
    report_events:
        fn(&report_events::Request) -> Result<report_events::Answer, report_events::Error>,
    read_superseded: fn() -> Result<read_superseded::Answer, read_superseded::Error>,
    advertise: fn(&advertise::Request) -> Result<advertise::Answer, advertise::Error>,
    read_brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
    read_replies: fn() -> Result<read_replies::Answer, read_replies::Error>,
    forge: Option<wire::ForgeKeyStatus>,
    provisioning: Option<Arc<provisioning::Factory>>,
}

impl Link {
    fn with_forge(mut self, root: &Path) -> Self {
        self.forge = Some(wire::ForgeKeyStatus {
            route: wire::MirrorRoute {
                ssh_url: root.join("forge.git").display().to_string(),
                known_hosts: concat!(
                    "forge.example ssh-ed25519 ",
                    "AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB\n",
                )
                .to_owned(),
            },
            ready: true,
        });
        self
    }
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
        read_commands: |_| {
            Ok(wire::CommandPage {
                commands: vec![],
                next: cursor(0),
            })
        },
        claim: |_| {
            Err(LinkError::Refused(claim::Refusal::Status409(wire::Anon1 {
                reason: wire::RefusalReason::NotFound,
            })))
        },
        read_held: || {
            Ok(wire::Held {
                held: cursor(0),
                done_accepted: None,
            })
        },
        report_events: |request| {
            Ok(wire::Held {
                held: request
                    .body
                    .events
                    .last()
                    .map_or(cursor(0), |event| event.seq.clone()),
                done_accepted: None,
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
                pin_revision: request.body.pin_revision,
                explicit_program: request.body.explicit_program,
            })
        },
        read_brief: || Err(LinkError::Refused(read_brief::Refusal::Status404)),
        read_replies: || {
            Ok(wire::ReplyPage {
                replies: vec![],
                next: cursor(0),
            })
        },
        forge: None,
        provisioning: None,
    }
}

impl Api for Link {
    fn read_agent_pins(
        &self,
        _: jidoka_protocol::client::jidoka_link::read_agent_pins::Request,
    ) -> impl Future<
        Output = Result<
            wire::AgentPins,
            jidoka_protocol::client::jidoka_link::read_agent_pins::Error,
        >,
    > + Send {
        ready(Ok(self
            .provisioning
            .as_ref()
            .unwrap()
            .pins
            .lock()
            .unwrap()
            .clone()))
    }

    fn prepare_worker(
        &self,
        request: jidoka_protocol::client::jidoka_link::prepare_worker::Request,
    ) -> impl Future<
        Output = Result<
            wire::PreparationDecision,
            jidoka_protocol::client::jidoka_link::prepare_worker::Error,
        >,
    > + Send {
        ready(self.provisioning.as_ref().unwrap().decide(&request.body))
    }

    fn read_commands(
        &self,
        request: read_commands::Request,
    ) -> impl Future<Output = Result<read_commands::Answer, read_commands::Error>> + Send {
        ready((self.read_commands)(&request))
    }

    fn claim(
        &self,
        request: claim::Request,
    ) -> impl Future<Output = Result<claim::Answer, claim::Error>> + Send {
        ready((self.claim)(&request))
    }

    fn report_events(
        &self,
        request: report_events::Request,
    ) -> impl Future<Output = Result<report_events::Answer, report_events::Error>> + Send {
        let answer = (self.report_events)(&request);
        if let Some(factory) = &self.provisioning
            && answer.is_ok()
        {
            factory.received.lock().unwrap().extend(request.body.events);
        }
        ready(answer)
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
        if let Some(factory) = &self.provisioning
            && let Some(finish) = factory.on_supersede.lock().unwrap().take()
        {
            finish();
            return ready(Ok(wire::SupersededPage {
                superseded: vec![wire::Superseded {
                    seq: cursor(1),
                    worker: wire::WorkerId("w1".to_owned()),
                }],
                next: cursor(1),
            }));
        }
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

    fn write_guarded_handoff_decision(
        &self,
        _: write_guarded_handoff_decision::Request,
    ) -> impl Future<
        Output = Result<
            write_guarded_handoff_decision::Answer,
            write_guarded_handoff_decision::Error,
        >,
    > + Send {
        ready(Err(LinkError::Request("not under test".to_owned())))
    }

    fn write_input_resolution(
        &self,
        _: write_input_resolution::Request,
    ) -> impl Future<Output = Result<write_input_resolution::Answer, write_input_resolution::Error>> + Send
    {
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

    fn read_mirror_route(
        &self,
        _: read_mirror_route::Request,
    ) -> impl Future<Output = Result<read_mirror_route::Answer, read_mirror_route::Error>> + Send
    {
        ready(
            self.forge
                .as_ref()
                .map(|forge| forge.route.clone())
                .ok_or(LinkError::Refused(read_mirror_route::Refusal::Status404)),
        )
    }

    fn offer_forge_key(
        &self,
        _: offer_forge_key::Request,
    ) -> impl Future<Output = Result<offer_forge_key::Answer, offer_forge_key::Error>> + Send {
        ready(
            self.forge
                .clone()
                .ok_or(LinkError::Refused(offer_forge_key::Refusal::Status404)),
        )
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
    link.read_commands = |_| {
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
    link.read_commands = |_| {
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
    link.read_commands = |_| {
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
    link.read_held = || {
        Ok(wire::Held {
            held: cursor(-3),
            done_accepted: None,
        })
    };
    assert!(contract(&outpost(link).pass().await));
}

#[tokio::test]
async fn an_empty_page_advances_and_reoffered_start_claims_are_retried() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static READS: AtomicUsize = AtomicUsize::new(0);
    let mut link = silent();
    link.read_commands = |request| {
        let coordinator = |id, worker, issue: &str| {
            let mut command = start(id, worker);
            if let wire::CommandBody::StartWorker(start) = &mut command.body {
                start.issue = wire::IssueId(issue.to_owned());
                start.role = wire::RoleName("coordinator".to_owned());
            }
            command
        };
        let (after, commands) = match READS.fetch_add(1, Ordering::Relaxed) {
            0 => ("3", vec![]),
            1 => (
                "5",
                vec![coordinator("1", "c1", "p#0"), coordinator("3", "c3", "q#0")],
            ),
            2 => ("5", vec![start("2", "w2")]),
            3 => ("5", vec![]),
            _ => panic!("an empty or nonadvancing page ends the reading"),
        };
        assert_eq!(request.after.as_deref(), Some(after));
        Ok(wire::CommandPage {
            commands,
            next: cursor(5),
        })
    };
    link.claim = |request| {
        if READS.load(Ordering::Relaxed) == 3 {
            Ok(wire::ClaimGranted {
                command: start("2", "w2"),
            })
        } else {
            (silent().claim)(request)
        }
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
    let work_dir = fresh_root().with_extension("reoffered-start");
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .record_commands(
            &[
                Known {
                    id: CommandId(2),
                    issue: "i1".to_owned(),
                    role: "developer".to_owned(),
                    worker: WorkerId("w2".to_owned()),
                },
                Known {
                    id: CommandId(3),
                    issue: "q#0".to_owned(),
                    role: "coordinator".to_owned(),
                    worker: WorkerId("c3".to_owned()),
                },
            ],
            3,
        )
        .unwrap();
    let outpost = Outpost::new(
        link,
        Arc::clone(&store),
        Arc::new(FakeDriver::default()),
        Settings {
            work_dir: work_dir.clone(),
            ..settings()
        },
    );

    let before = outpost.pass().await.unwrap();
    assert_eq!((before.read, before.refused, before.stopped), (0, 2, 0));
    assert_eq!(READS.load(Ordering::Relaxed), 1);
    let replay = outpost.pass().await.unwrap();
    assert_eq!((replay.read, replay.refused, replay.stopped), (2, 2, 0));
    assert_eq!(store.commands_cursor().unwrap(), 5);
    assert_eq!(store.unapplied().unwrap()[0].id, CommandId(1));
    let repeated = outpost.pass().await.unwrap();
    assert_eq!(
        (repeated.read, repeated.started, repeated.refused),
        (1, 1, 0)
    );
    let unoffered = outpost.pass().await.unwrap();
    assert_eq!((unoffered.started, unoffered.refused), (0, 0));
    drop(std::fs::remove_dir_all(work_dir));
}

#[tokio::test]
async fn events_are_sent_again_only_while_the_factory_moves_its_cursor() {
    let driver = Arc::new(FakeDriver::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .record_event("worker_exited", r#"{"worker":"w1","status":1}"#, 1_000)
        .unwrap();
    let mut link = silent();
    link.report_events = |_| {
        Ok(wire::Held {
            held: cursor(0),
            done_accepted: None,
        })
    };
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
    link.read_commands = |_| Err(LinkError::Request("down".to_owned()));
    assert!(matches!(outpost(link).pass().await, Err(Error::Link(_))));

    let mut link = silent();
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = |_| Err(LinkError::Request("down".to_owned()));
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
    fn record_commands(&self, _: &[Known], _: u64) -> Result<(), jidoka_outpost_store::Error> {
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
        Err(jidoka_outpost_store::Error::Storage(
            "could not record Worker exit".to_owned(),
        ))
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
    fn done_events_after(&self, _: u64, _: u32) -> Result<Vec<Event>, jidoka_outpost_store::Error> {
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
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = |_| {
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
    fn record_commands(&self, _: &[Known], _: u64) -> Result<(), jidoka_outpost_store::Error> {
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
    fn done_events_after(&self, _: u64, _: u32) -> Result<Vec<Event>, jidoka_outpost_store::Error> {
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
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = |_| {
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
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = |_| {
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
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("1", "w1")],
            next: cursor(1),
        })
    };
    link.claim = |_| {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    link.read_brief = read_brief;
    link
}

fn granting_next(mut link: Link) -> Link {
    link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("2", "w2")],
            next: cursor(2),
        })
    };
    link.claim = |_| {
        Ok(wire::ClaimGranted {
            command: start("2", "w2"),
        })
    };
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
        verify_head: None,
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

fn record_previous_open(state: &Path, tree: &Path) {
    use jidoka_outpost_cli::sync::terminal_name;
    let pending = state.join("pending-opens");
    std::fs::create_dir_all(&pending).unwrap();
    let owner = terminal_name(&WorkerId("previous".to_owned()));
    std::fs::write(
        pending.join(format!("{owner}.json")),
        serde_json::json!({"worker": "previous", "cwd": tree, "worktree": true}).to_string(),
    )
    .unwrap();
}

fn claimed_store() -> Arc<Sqlite> {
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("w1".to_owned());
    store
        .record_commands(
            &[Known {
                id: CommandId(1),
                worker: worker.clone(),
                issue: "i1".to_owned(),
                role: "developer".to_owned(),
            }],
            1,
        )
        .unwrap();
    store
        .receive(
            &Claim {
                id: CommandId(1),
                worker,
                granted: true,
            },
            1,
        )
        .unwrap();

    store
}

#[tokio::test]
async fn a_restart_checks_the_worktree_of_the_host_assigned_after_the_claim() {
    use jidoka_outpost_cli::hosts::Host;
    use jidoka_outpost_cli::sync::terminal_name;

    static ASSIGNED: AtomicBool = AtomicBool::new(false);
    let root = fresh_root().with_extension("assigned-host");
    let host = Host {
        name: "big".to_owned(),
        slots: 1,
        dir: root.join("big"),
    };
    let mut link = silent();
    link.provisioning = Some(Arc::new(provisioning::Factory::new()));
    link.claim = |_| {
        ASSIGNED.store(true, Ordering::Relaxed);
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    link.read_brief = || {
        Ok(wire::Brief {
            host: ASSIGNED.load(Ordering::Relaxed).then(|| "big".to_owned()),
            ..forge_brief(&fresh_root(), None)
        })
    };

    // A previous open blocks this Worktree only on the newly assigned Host.
    let tree = host
        .dir
        .join("worktrees")
        .join(terminal_name(&WorkerId("i1-developer".to_owned())));
    record_previous_open(&root, &tree);

    let driver = Arc::new(FakeDriver::default());
    let store = claimed_store();
    let outpost = Outpost::new(
        link,
        Arc::clone(&store),
        Arc::clone(&driver),
        Settings {
            work_dir: root.clone(),
            ..settings()
        },
    )
    .with_hosts(vec![host], Arc::new(Well))
    .with_worktrees(Worktrees::new("git"))
    .with_agent_state(Some("agent".to_owned()), root.join("agents"));
    let error = outpost.pass().await.unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why.contains("no terminal with a trusted identity"))
    );
    let events = store.events_after(0, 10).unwrap();
    assert!(events.iter().any(|event| event.kind == "worker_start_failed"
        && event.body.contains("opening Worker previous could not be confirmed (its Worktree may still be in use)")));
    assert_eq!(driver.started(), 0);
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn a_custom_program_cannot_bypass_a_review_or_a_missing_worktree_binding() {
    let root = fresh_root().with_extension("custom-worktree");
    let driver = Arc::new(FakeDriver::default());
    let restart = |link| {
        Outpost::new(
            link,
            claimed_store(),
            Arc::clone(&driver),
            Settings {
                work_dir: root.join("private"),
                ..settings()
            },
        )
        .with_worktrees(Worktrees::new("git"))
    };
    let review = Link {
        read_brief: || Ok(review_brief(&fresh_root())),
        ..silent()
    };
    let error = restart(review).pass().await.unwrap_err();
    assert!(matches!(error, Error::Driver(why) if why.contains("cannot enforce a read_only Role")));
    let unbound = Link {
        read_brief: || Ok(brief_of("claude-code")),
        ..silent()
    };
    let error = restart(unbound)
        .with_agent_state(Some("invalid/user".to_owned()), root.join("agents"))
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why.contains("did not provide the Project's Worktree binding"))
    );
    assert_eq!(driver.started(), 0);
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn a_restart_waits_for_a_host_but_reports_a_refused_reassignment_or_link_failure() {
    let root = fresh_root().with_extension("reclaim-host");
    let store = claimed_store();
    let driver = Arc::new(FakeDriver::default());
    // The old terminal is gone. A managed Agent cannot start in a fallback directory.
    let restart = |link| {
        Outpost::new(
            link,
            Arc::clone(&store),
            Arc::clone(&driver),
            Settings {
                work_dir: root.join("private"),
                ..settings()
            },
        )
        .with_worktrees(Worktrees::new("git"))
        .with_agent_state(Some("agent".to_owned()), root.join("agents"))
    };
    let unassigned = || Link {
        read_brief: || Ok(forge_brief(&fresh_root(), None)),
        ..silent()
    };
    let mut waiting = unassigned();
    waiting.claim = |_| {
        Err(LinkError::Refused(claim::Refusal::Status409(wire::Anon1 {
            reason: wire::RefusalReason::NoHost,
        })))
    };
    restart(waiting).pass().await.unwrap();

    // A grant without a Host in the refreshed Brief is still a wait, not a failed start.
    let mut granted = unassigned();
    granted.claim = |_| {
        Ok(wire::ClaimGranted {
            command: start("1", "w1"),
        })
    };
    restart(granted).pass().await.unwrap();
    assert_eq!(
        store.events_after(1, 10).unwrap(),
        Vec::<jidoka_outpost_store::Event>::new()
    );

    let mut down = unassigned();
    down.claim = |_| Err(LinkError::Request("offline".to_owned()));
    assert!(matches!(restart(down).pass().await, Err(Error::Link(why)) if why.contains("offline")));
    let error = restart(unassigned()).pass().await.unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why == "the Factory refused to reassign this Worker's Host")
    );
    assert_eq!(driver.started(), 0);
    drop(std::fs::remove_dir_all(root));
}

fn worktree_outpost<D: Driver + 'static>(
    root: &Path,
    driver: &Arc<D>,
    link: Link,
) -> Outpost<Link, Sqlite, D> {
    worktree_process(root, driver, Arc::new(Sqlite::memory().unwrap()), link)
}

fn worktree_process<D: Driver + 'static>(
    root: &Path,
    driver: &Arc<D>,
    store: Arc<Sqlite>,
    link: Link,
) -> Outpost<Link, Sqlite, D> {
    use jidoka_outpost_cli::sync::Mcp;

    let work_dir = root.join("work");
    let mirrors = Arc::new(Mirrors::new("git", work_dir.join("mirrors")));
    Outpost::new(
        link,
        store,
        Arc::clone(driver),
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
    .with_worktrees(Worktrees::new("git"))
    .with_git(Arc::new(WorkerGit::new(mirrors)))
}

#[tokio::test]
async fn an_agent_works_in_the_worktree_of_its_issue_and_role_which_is_made_once_and_kept() {
    let root = fresh_root().with_extension("kept-worktree");
    forge_with_branch(&root);
    let link = || {
        granting(|| {
            Ok(forge_brief(
                &fresh_root().with_extension("kept-worktree"),
                None,
            ))
        })
        .with_forge(&root)
    };
    let first = Arc::new(FakeDriver::default());
    worktree_outpost(&root, &first, link())
        .pass()
        .await
        .unwrap();
    let terminal = first.list().unwrap().remove(0);
    assert!(
        !first
            .argv(&terminal.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
    let file = terminal.cwd.join("uncommitted.txt");
    std::fs::write(&file, "local work").unwrap();

    // A replacement in another Outpost process can continue the same Session even without the Forge.
    std::fs::rename(root.join("forge.git"), root.join("offline.git")).unwrap();
    let second = Arc::new(FakeDriver::default());
    worktree_outpost(&root, &second, granting_next(link()))
        .pass()
        .await
        .unwrap();
    let resumed = second.list().unwrap().remove(0);
    assert_eq!(resumed.cwd, terminal.cwd);
    assert!(
        second
            .argv(&resumed.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "local work");
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn an_unconfirmed_open_holds_even_a_suffixed_worktree_before_contacting_the_forge() {
    use jidoka_outpost_cli::sync::terminal_name;

    let root = fresh_root().with_extension("pending-suffixed-worktree");
    let tree = root
        .join("work/worktrees")
        .join(terminal_name(&WorkerId("i1-developer".to_owned())))
        .with_extension("mirror.old");
    record_previous_open(&root.join("work"), &tree);

    let driver = Arc::new(FakeDriver::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    let link = granting(|| Ok(forge_brief(&fresh_root(), None)));
    let error = worktree_process(&root, &driver, Arc::clone(&store), link)
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why.contains("no terminal with a trusted identity"))
    );
    let events = store.events_after(0, 10).unwrap();
    assert!(events.iter().any(|event| event.kind == "worker_start_failed"
         && event.body.contains("opening Worker previous could not be confirmed (its Worktree may still be in use)")));
    assert_eq!(driver.started(), 0);
    drop(std::fs::remove_dir_all(root));
}

fn legacy_worktree(root: &Path) -> (String, PathBuf, PathBuf) {
    use jidoka_outpost_cli::sync::terminal_name;

    let url = forge_with_branch(root);
    let legacy = root
        .join("work/repos")
        .join(terminal_name(&WorkerId(url.clone())));
    let tree = root
        .join("work/worktrees")
        .join(terminal_name(&WorkerId("i1-developer".to_owned())));
    git(root, &["clone", "--quiet", &url, legacy.to_str().unwrap()]);
    git(
        &legacy,
        &[
            "worktree",
            "add",
            "-b",
            "jidoka/1-developer",
            tree.to_str().unwrap(),
            "HEAD",
        ],
    );
    std::fs::write(tree.join("leftover"), "local work").unwrap();
    (url, legacy, tree)
}

#[tokio::test]
async fn a_legacy_worktree_is_converted_only_when_identified_and_idle() {
    const NAME: &str = "legacy-worktree";
    let root = fresh_root().with_extension(NAME);
    let (url, legacy, tree) = legacy_worktree(&root);
    let link =
        || granting(|| Ok(forge_brief(&fresh_root().with_extension(NAME), None))).with_forge(&root);

    git(
        &legacy,
        &["remote", "set-url", "origin", "another-repository"],
    );
    let idle = Arc::new(FakeDriver::default());
    let error = worktree_outpost(&root, &idle, link())
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why == "git: the existing Clone cannot be identified for safe conversion")
    );
    assert_eq!(
        git(&legacy, &["remote", "get-url", "origin"]),
        "another-repository"
    );

    git(&legacy, &["remote", "set-url", "origin", &url]);
    let active = Arc::new(FakeDriver::default());
    let terminal = active
        .open(&Open {
            name: "existing".to_owned(),
            argv: vec!["agent".to_owned()],
            cwd: tree.clone(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    let error = worktree_outpost(&root, &active, link())
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why.contains("the legacy Clone may have an active Worktree"))
    );
    assert_eq!(git(&legacy, &["remote", "get-url", "origin"]), url);
    active.close(&terminal).unwrap();

    worktree_outpost(&root, &idle, link()).pass().await.unwrap();
    assert_eq!(idle.list().unwrap().remove(0).cwd, tree);
    assert_eq!(git(&legacy, &["remote"]), "");
    assert_eq!(
        std::fs::read_to_string(tree.join("leftover")).unwrap(),
        "local work"
    );

    // A recorded Project alone cannot authorize conversion after the Clone acquires a different origin.
    git(&legacy, &["remote", "add", "origin", "another-repository"]);
    let restarted = Arc::new(FakeDriver::default());
    let error = worktree_outpost(&root, &restarted, granting_next(link()))
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(error, Error::Driver(why) if why.contains("cannot be identified for safe conversion"))
    );
    assert_eq!(
        git(&legacy, &["remote", "get-url", "origin"]),
        "another-repository"
    );
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn projects_sharing_a_repository_do_not_share_the_legacy_worktree() {
    use jidoka_outpost_cli::sync::terminal_name;

    const NAME: &str = "shared-legacy-worktree";
    fn second_start() -> wire::Command {
        let mut command = start("2", "w2");
        if let wire::CommandBody::StartWorker(start) = &mut command.body {
            start.issue = wire::IssueId("other#1".to_owned());
        }
        command
    }

    let root = fresh_root().with_extension(NAME);
    let (url, legacy, _) = legacy_worktree(&root);
    git(&legacy, &["remote", "set-url", "origin", &url]);
    let link =
        || granting(|| Ok(forge_brief(&fresh_root().with_extension(NAME), None))).with_forge(&root);
    let driver = Arc::new(FakeDriver::default());
    worktree_outpost(&root, &driver, link())
        .pass()
        .await
        .unwrap();

    // The old layout put both Projects' Worktrees in a single Clone named by URL.
    let occupied = root
        .join("work/worktrees")
        .join(terminal_name(&WorkerId("other#1-developer".to_owned())));
    git(
        &legacy,
        &[
            "worktree",
            "add",
            "--detach",
            occupied.to_str().unwrap(),
            "HEAD",
        ],
    );
    std::fs::write(occupied.join("leftover"), "private work").unwrap();
    for _ in 0..2 {
        let mut second = link();
        second.read_commands = |_| {
            Ok(wire::CommandPage {
                commands: vec![second_start()],
                next: cursor(2),
            })
        };
        second.claim = |_| {
            Ok(wire::ClaimGranted {
                command: second_start(),
            })
        };
        let other = Arc::new(FakeDriver::default());
        worktree_outpost(&root, &other, second)
            .pass()
            .await
            .unwrap();
        let terminal = other.list().unwrap().remove(0);
        assert_eq!(terminal.cwd, occupied.with_extension("mirror"));
        assert!(!terminal.cwd.join("leftover").exists());
        assert_eq!(
            std::fs::read_to_string(occupied.join("leftover")).unwrap(),
            "private work"
        );
    }
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn a_pending_forge_key_prevents_starting_even_when_the_brief_url_is_reachable() {
    let root = fresh_root().with_extension("pending-forge-key");
    forge_with_branch(&root);
    let mut link = granting(|| {
        Ok(forge_brief(
            &fresh_root().with_extension("pending-forge-key"),
            None,
        ))
    })
    .with_forge(&root);
    link.forge.as_mut().unwrap().ready = false;
    let driver = Arc::new(FakeDriver::default());
    let error = worktree_outpost(&root, &driver, link)
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Driver(why) if why.contains("waiting") && why.contains("Forge key")),
        "{error}"
    );
    assert_eq!(driver.list().unwrap(), [] as [Terminal; 0]);
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn a_definitively_failed_launch_keeps_its_worktree_for_retry_after_restart() {
    use jidoka_outpost_cli::sync::terminal_name;
    use std::os::unix::fs::MetadataExt as _;
    let root = fresh_root().with_extension("retry-writable-launch");
    forge_with_branch(&root);
    let link = || {
        granting(|| {
            Ok(forge_brief(
                &fresh_root().with_extension("retry-writable-launch"),
                None,
            ))
        })
        .with_forge(&root)
    };
    let failed = Arc::new(FailFirstReviewOpen::new(FirstReviewOpenFailure::NotStarted));
    assert!(matches!(
        worktree_outpost(&root, &failed, link()).pass().await,
        Err(Error::Driver(_))
    ));
    let tree = root
        .join("work/worktrees")
        .join(terminal_name(&WorkerId("i1-developer".to_owned())));
    let prepared = tree.metadata().unwrap().ino();

    let driver = Arc::new(FakeDriver::default());
    let store = Arc::new(Sqlite::memory().unwrap());
    assert_eq!(
        worktree_process(&root, &driver, Arc::clone(&store), link())
            .pass()
            .await
            .unwrap()
            .started,
        1
    );
    let terminal = driver.list().unwrap().remove(0);
    assert_eq!(terminal.cwd, tree);
    assert_eq!(tree.metadata().unwrap().ino(), prepared);

    let failed_reopen = Arc::new(FailFirstReviewOpen::new(FirstReviewOpenFailure::Refused));
    assert!(matches!(
        worktree_process(&root, &failed_reopen, Arc::clone(&store), link())
            .pass()
            .await,
        Err(Error::Driver(_))
    ));
    let reopened = Arc::new(FakeDriver::default());
    worktree_process(&root, &reopened, store, link())
        .pass()
        .await
        .unwrap();
    let terminal = reopened.list().unwrap().remove(0);
    assert_eq!(terminal.cwd, tree);
    assert_eq!(tree.metadata().unwrap().ino(), prepared);
    assert!(
        reopened
            .argv(&terminal.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
    drop(std::fs::remove_dir_all(root));
}

/// Distinct Forge fixtures use suffixes so their Brief functions need no captured state.
fn fresh_root() -> PathBuf {
    std::env::temp_dir().join(format!("jidoka-fresh-{}", std::process::id()))
}

fn forge_brief(root: &Path, fresh: Option<bool>) -> wire::Brief {
    wire::Brief {
        repository: Some(wire::Repository {
            url: root.join("forge.git").display().to_string(),
            branch: "jidoka/1".to_owned(),
            fresh,
        }),
        ..brief_of("claude-code")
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

#[tokio::test]
async fn forge_host_key_events_follow_the_worker_through_start_and_retirement() {
    use std::os::unix::fs::PermissionsExt;

    const NAME: &str = "ssh-worker-lifecycle";
    let root = fresh_root().with_extension(NAME);
    forge_with_branch(&root);
    // Keep the Mirror's SSH route, but serve its fetch from the local Forge when trusted.
    let git = root.join("fixture-git");
    std::fs::write(
        &git,
        r#"#!/bin/sh
if [ "$GIT_ALLOW_PROTOCOL" = ssh ]; then
    root=${0%/*}
    if [ -f "$root/changed-key" ]; then
        echo 'Host key verification failed.' >&2
        exit 128
    fi
    export GIT_ALLOW_PROTOCOL=file
    exec git -c "url.$root/forge.git.insteadOf=ssh://forge.example/project" "$@"
fi
exec git "$@"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
    let driver = Arc::new(FakeDriver::default());
    let process = |link: Link, store: &Arc<Sqlite>| {
        let mut link = link.with_forge(&root);
        link.forge.as_mut().unwrap().route.ssh_url = "ssh://forge.example/project".to_owned();
        let mirrors = Mirrors::new(&git, root.join("work/mirrors"));
        worktree_process(&root, &driver, Arc::clone(store), link)
            .with_git(Arc::new(WorkerGit::new(Arc::new(mirrors))))
    };
    let start = || granting(|| Ok(forge_brief(&fresh_root().with_extension(NAME), None)));
    let changed = root.join("changed-key");
    std::fs::write(&changed, "").unwrap();
    let refused = Arc::new(Sqlite::memory().unwrap());
    let error = process(start(), &refused).pass().await.unwrap_err();
    assert!(matches!(error, Error::Driver(why) if why.contains("forge host key mismatch")));
    assert_eq!(driver.started(), 0);
    let mismatch = |event: &Event| {
        event.kind == "forge_host_key_mismatch"
            && event.body.contains("Host key verification failed.")
            && event.body.contains("\"worker\":\"w1\"")
    };
    assert!(refused.events_after(0, 20).unwrap().iter().any(mismatch));

    std::fs::remove_file(&changed).unwrap();
    let store = Arc::new(Sqlite::memory().unwrap());
    let outpost = process(start(), &store);
    assert_eq!(outpost.pass().await.unwrap().started, 1);
    let tree = driver.list().unwrap().remove(0).cwd;
    let verified = || {
        store
            .events_after(0, 30)
            .unwrap()
            .into_iter()
            .filter(|event| {
                event.kind == "forge_host_key_verified" && event.body == r#"{"worker":"w1"}"#
            })
            .count()
    };
    assert_eq!(verified(), 1);
    std::fs::write(&changed, "").unwrap();
    store
        .reconcile(&[(1, WorkerId("w1".to_owned()))], 1)
        .unwrap();
    assert_eq!(outpost.pass().await.unwrap().stopped, 1);
    assert!(tree.exists());
    assert!(store.events_after(0, 30).unwrap().iter().any(mismatch));
    assert_eq!(verified(), 1);
    drop(outpost);

    std::fs::remove_file(changed).unwrap();
    process(silent(), &store).pass().await.unwrap();
    assert_eq!(verified(), 2);
    assert!(!tree.exists());
    drop(std::fs::remove_dir_all(&root));
}

const SWEEP_ROLES: [&str; 5] = ["developer", "planner", "merger", "triage", "reviewer"];

fn sweep_start(id: usize) -> wire::Command {
    let role = SWEEP_ROLES.get(id - 1).unwrap();
    wire::Command {
        id: wire::CommandId(id.to_string()),
        seq: cursor(i64::try_from(id).unwrap()),
        body: wire::CommandBody::StartWorker(wire::StartWorker {
            kind: "start_worker".to_owned(),
            worker: wire::WorkerId((*role).to_owned()),
            issue: wire::IssueId("p#1".to_owned()),
            role: wire::RoleName((*role).to_owned()),
        }),
    }
}

#[tokio::test]
async fn outpost_pass_sweeps_stale_clean_worktree_and_retires_superseded_binding() {
    const NAME: &str = "sweep-worktrees";
    let root = fresh_root().with_extension(NAME);
    forge_with_branch(&root);
    let seed = root.join("seed");
    std::fs::write(seed.join("tracked.txt"), "published").unwrap();
    git(&seed, &["add", "tracked.txt"]);
    git(&seed, &["commit", "--quiet", "-m", "tracked file"]);
    git(
        &seed,
        &["push", "--quiet", "origin", "HEAD:main", "HEAD:jidoka/1"],
    );
    let published = git(&seed, &["rev-parse", "HEAD"]);

    let mut link = silent().with_forge(&root);
    link.read_brief = || Ok(forge_brief(&fresh_root().with_extension(NAME), None));
    link.read_commands = |request| {
        let after = request.after.as_deref().unwrap().parse::<usize>().unwrap();
        Ok(wire::CommandPage {
            commands: ((after + 1)..=SWEEP_ROLES.len()).map(sweep_start).collect(),
            next: cursor(i64::try_from(SWEEP_ROLES.len()).unwrap()),
        })
    };
    link.claim = |request| {
        Ok(wire::ClaimGranted {
            command: sweep_start(request.id.parse().unwrap()),
        })
    };
    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let first = worktree_process(&root, &driver, Arc::clone(&store), link);
    assert_eq!(first.pass().await.unwrap().started, SWEEP_ROLES.len());
    let terminals: BTreeMap<_, _> = driver
        .list()
        .unwrap()
        .into_iter()
        .map(|terminal| (terminal.labels["worker"].clone(), terminal))
        .collect();
    let stale = &terminals["developer"].cwd;
    let bound = &terminals["planner"].cwd;
    let dirty = &terminals["merger"].cwd;
    let untracked = &terminals["triage"].cwd;
    let divergent = &terminals["reviewer"].cwd;
    assert!(
        stale.exists() && bound.exists(),
        "live Worktrees must not be swept"
    );

    std::fs::write(dirty.join("tracked.txt"), "local edit").unwrap();
    std::fs::write(untracked.join("untracked.txt"), "local file").unwrap();
    std::fs::write(divergent.join("tracked.txt"), "local commit").unwrap();
    git(divergent, &["commit", "--quiet", "-am", "unpublished"]);
    let unpublished = git(divergent, &["rev-parse", "HEAD"]);

    let common = PathBuf::from(git(
        stale,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    ));
    let clone = common.parent().unwrap();
    let unmapped = stale.with_file_name("unmapped");
    git(
        clone,
        &[
            "worktree",
            "add",
            "--detach",
            unmapped.to_str().unwrap(),
            &published,
        ],
    );
    git(stale, &["switch", "-c", "keep-unassigned-branch"]);

    store
        .reconcile(&[(1, WorkerId("planner".to_owned()))], 1)
        .unwrap();
    assert_eq!(first.pass().await.unwrap().stopped, 1);
    assert!(
        !bound.exists(),
        "the superseded clean Worktree should be retired"
    );
    drop(first);

    // The terminals ended while the Outpost was down; the unbound Worktrees must be reconciled by the sweep.
    for role in ["developer", "merger", "triage", "reviewer"] {
        driver.exit(&terminals[role].id, jidoka_outpost_driver::Exit::Code(0));
    }
    worktree_process(&root, &driver, store, silent().with_forge(&root))
        .pass()
        .await
        .unwrap();
    assert!(!stale.exists(), "the stale clean Worktree should be swept");
    assert_eq!(
        git(clone, &["rev-parse", "refs/heads/keep-unassigned-branch"]),
        published
    );
    assert_eq!(git(&unmapped, &["rev-parse", "HEAD"]), published);
    assert_eq!(
        std::fs::read_to_string(dirty.join("tracked.txt")).unwrap(),
        "local edit"
    );
    assert_eq!(
        std::fs::read_to_string(untracked.join("untracked.txt")).unwrap(),
        "local file"
    );
    assert_eq!(git(divergent, &["rev-parse", "HEAD"]), unpublished);
    drop(std::fs::remove_dir_all(root));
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

/// Advance the Forge's issue branch from another checkout, leaving some work unpublished.
fn pushed_elsewhere(root: &std::path::Path, url: &str) -> String {
    git(
        root,
        &["clone", "--quiet", "--branch", "jidoka/1", url, "elsewhere"],
    );
    let tree = root.join("elsewhere");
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
    use jidoka_outpost_cli::sync::terminal_name;

    let root = fresh_root().with_extension("replacement");
    let url = forge_with_branch(&root);
    let work_dir = root.join("work");
    let process = |read_brief, driver: &Arc<FakeDriver>| {
        let mut link = granting(read_brief).with_forge(&root);
        link.read_commands = |_| {
            Ok(wire::CommandPage {
                commands: vec![start("1", "earlier")],
                next: cursor(1),
            })
        };
        link.claim = |_| {
            Ok(wire::ClaimGranted {
                command: start("1", "earlier"),
            })
        };
        worktree_outpost(&root, driver, link)
    };
    let argv_of = |driver: &Arc<FakeDriver>| {
        let terminal = driver.list().unwrap().remove(0).id;
        driver.argv(&terminal).unwrap()
    };

    // An earlier Worker of the issue and Role ran on this Host, and left what it did not commit, a submodule among it.
    process(
        || {
            Ok(forge_brief(
                &fresh_root().with_extension("replacement"),
                None,
            ))
        },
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
    let fresh = || {
        Ok(forge_brief(
            &fresh_root().with_extension("replacement"),
            Some(true),
        ))
    };
    let fresh_link = || granting(fresh).with_forge(&root);
    let store = Arc::new(Sqlite::memory().unwrap());
    worktree_process(&root, &replacement, Arc::clone(&store), fresh_link())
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

    // The same Worker can reopen its fresh sibling offline, but a different fresh Worker needs a verified tip.
    std::fs::write(mine.join("kept.txt"), "local work").unwrap();
    let lost = replacement.list().unwrap().remove(0);
    replacement.close(&lost.id).unwrap();
    let offline = root.join("offline.git");
    std::fs::rename(root.join("forge.git"), &offline).unwrap();
    let restarted = worktree_process(&root, &replacement, store, granting_next(fresh_link()));
    assert!(matches!(restarted.pass().await, Err(Error::Driver(_))));
    let terminals = replacement.list().unwrap();
    assert_eq!(terminals.len(), 1);
    assert_eq!(terminals[0].labels["worker"], "w1");
    assert_eq!(terminals[0].cwd, mine);
    assert!(argv_of(&replacement).contains(&"--continue".to_owned()));

    std::fs::rename(offline, root.join("forge.git")).unwrap();
    restarted.pass().await.unwrap();
    let terminals = replacement.list().unwrap();
    assert_eq!(terminals.len(), 2);
    let sibling = terminals
        .iter()
        .find(|t| t.labels["worker"] == "w2")
        .unwrap();
    assert_ne!(sibling.cwd, mine);
    assert_eq!(git(&sibling.cwd, &["rev-parse", "HEAD"]), pushed);
    assert!(
        !replacement
            .argv(&sibling.id)
            .unwrap()
            .contains(&"--continue".to_owned())
    );
    assert_eq!(
        std::fs::read_to_string(mine.join("kept.txt")).unwrap(),
        "local work"
    );
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn a_fresh_start_with_no_issue_branch_starts_from_the_default_branch_the_forge_has_now() {
    let root = fresh_root().with_extension("default-branch");
    forge_with_branch(&root);
    let driver = Arc::new(FakeDriver::default());
    let link = granting(|| {
        Ok(forge_brief(
            &fresh_root().with_extension("default-branch"),
            None,
        ))
    })
    .with_forge(&root);
    worktree_outpost(&root, &driver, link).pass().await.unwrap();
    let old = driver.list().unwrap().remove(0).cwd;
    let first = git(&old, &["rev-parse", "HEAD"]);
    std::fs::write(old.join("left-behind"), "").unwrap();
    let fresh = || {
        granting(|| {
            Ok(forge_brief(
                &fresh_root().with_extension("default-branch"),
                Some(true),
            ))
        })
        .with_forge(&root)
    };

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
    let driver = Arc::new(FakeDriver::default());
    worktree_outpost(&root, &driver, granting_next(fresh()))
        .pass()
        .await
        .unwrap();
    let mine = driver.list().unwrap().remove(0).cwd;
    assert_ne!(mine, old);
    assert_eq!(git(&mine, &["rev-parse", "HEAD"]), second);
    assert_eq!(git(&old, &["rev-parse", "HEAD"]), first);
    assert_eq!(
        git(
            &mine,
            &["for-each-ref", "--format=%(refname)", "refs/forge/jidoka/1"]
        ),
        ""
    );
    std::fs::write(mine.join("left-behind"), "").unwrap();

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
    let driver = Arc::new(FakeDriver::default());
    let mut third_link = fresh();
    third_link.read_commands = |_| {
        Ok(wire::CommandPage {
            commands: vec![start("3", "w3")],
            next: cursor(3),
        })
    };
    third_link.claim = |_| {
        Ok(wire::ClaimGranted {
            command: start("3", "w3"),
        })
    };
    worktree_outpost(&root, &driver, third_link)
        .pass()
        .await
        .unwrap();
    let next = driver.list().unwrap().remove(0).cwd;
    assert_eq!(git(&next, &["rev-parse", "HEAD"]), third);
    assert_eq!(git(&next, &["rev-parse", "refs/forge/trunk"]), third);
    assert!(old.join("left-behind").exists() && mine.join("left-behind").exists());

    // An explicitly fresh Worktree cannot use even a valid but stale Mirror snapshot.
    std::fs::rename(root.join("forge.git"), root.join("offline.git")).unwrap();
    let driver = Arc::new(FakeDriver::default());
    assert!(matches!(
        worktree_outpost(&root, &driver, fresh()).pass().await,
        Err(Error::Driver(_))
    ));
    assert_eq!(driver.list().unwrap(), [] as [Terminal; 0]);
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
            pin_revision: request.body.pin_revision,
            explicit_program: request.body.explicit_program,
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

fn review_brief(root: &Path) -> wire::Brief {
    wire::Brief {
        read_only: Some(true),
        ..forge_brief(root, None)
    }
}

fn review_outpost<D: Driver + 'static>(
    root: &Path,
    driver: &Arc<D>,
    returning: bool,
    brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
) -> Outpost<Link, Sqlite, D> {
    let link = granting(brief).with_forge(root);
    let link = if returning { granting_next(link) } else { link };
    worktree_outpost(root, driver, link)
}

fn move_default_and_remove_issue_branch(root: &std::path::Path) -> String {
    let seed = root.join("seed");
    git(&seed, &["commit", "--quiet", "--allow-empty", "-m", "next"]);
    git(
        &seed,
        &[
            "push",
            "--quiet",
            "origin",
            "HEAD:refs/heads/next-default",
            "HEAD^:refs/heads/other/jidoka/1",
            ":refs/heads/jidoka/1",
        ],
    );
    git(
        &root.join("forge.git"),
        &["symbolic-ref", "HEAD", "refs/heads/next-default"],
    );
    git(&seed, &["rev-parse", "HEAD"])
}

#[tokio::test]
async fn a_review_uses_a_registered_worktree_instead_of_a_standalone_checkout_at_the_same_commit() {
    use jidoka_outpost_cli::sync::terminal_name;

    let root = fresh_root().with_extension("standalone-review-checkout");
    let url = forge_with_branch(&root);
    let work_dir = root.join("work");
    let worktrees = work_dir.join("worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    let name = terminal_name(&WorkerId("i1-developer".to_owned()));
    git(
        &worktrees,
        &["clone", "--quiet", "--branch", "jidoka/1", &url, &name],
    );

    let driver = Arc::new(FakeDriver::default());
    let outpost = review_outpost(&root, &driver, false, || {
        Ok(review_brief(
            &fresh_root().with_extension("standalone-review-checkout"),
        ))
    });
    assert_eq!(outpost.pass().await.unwrap().started, 1);
    let review = driver.list().unwrap().remove(0).cwd;
    let standalone = worktrees.join(name);
    assert_ne!(review, standalone);
    assert_eq!(
        git(&review, &["rev-parse", "HEAD"]),
        git(&standalone, &["rev-parse", "HEAD"])
    );
    assert!(
        review.join(".git").is_file(),
        "the review must use a linked Worktree"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn a_read_only_agent_starts_at_the_force_pushed_commit_without_touching_the_old_worktree() {
    let root = fresh_root().with_extension("read-only-review");
    forge_with_branch(&root);
    let seed = root.join("seed");
    std::fs::write(seed.join("reviewed.txt"), "published").unwrap();
    git(&seed, &["add", "reviewed.txt"]);
    git(&seed, &["commit", "--quiet", "-m", "original"]);
    git(&seed, &["push", "--quiet", "origin", "HEAD:jidoka/1"]);
    let old_head = git(&seed, &["rev-parse", "HEAD"]);
    let content = git(&seed, &["rev-parse", "HEAD^{tree}"]);

    let developer = Arc::new(FakeDriver::default());
    let link = granting(|| {
        Ok(forge_brief(
            &fresh_root().with_extension("read-only-review"),
            None,
        ))
    })
    .with_forge(&root);
    worktree_outpost(&root, &developer, link)
        .pass()
        .await
        .unwrap();
    let old = developer.list().unwrap().remove(0).cwd;
    std::fs::write(old.join("reviewed.txt"), "local edit").unwrap();

    git(&seed, &["commit", "--quiet", "--amend", "-m", "rewritten"]);
    git(
        &seed,
        &["push", "--quiet", "--force", "origin", "HEAD:jidoka/1"],
    );
    let published = git(&seed, &["rev-parse", "HEAD"]);
    assert_ne!(published, old_head);
    assert_eq!(git(&seed, &["rev-parse", "HEAD^{tree}"]), content);

    let brief = || {
        Ok(review_brief(
            &fresh_root().with_extension("read-only-review"),
        ))
    };
    let driver = Arc::new(FakeDriver::default());
    review_outpost(&root, &driver, false, brief)
        .pass()
        .await
        .unwrap();

    let terminal = driver.list().unwrap().remove(0);
    assert_ne!(terminal.cwd, old);
    assert_eq!(git(&terminal.cwd, &["rev-parse", "HEAD"]), published);
    assert_eq!(
        git(&terminal.cwd, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "HEAD"
    );
    assert_eq!(
        std::fs::read_to_string(terminal.cwd.join("reviewed.txt")).unwrap(),
        "published"
    );
    let argv = driver.argv(&terminal.id).unwrap();
    assert!(!argv.iter().any(|arg| arg == "--continue"));
    let at = argv
        .iter()
        .position(|arg| arg == "--append-system-prompt")
        .unwrap();
    let path = argv[at + 1]
        .strip_prefix("Your Brief is in ")
        .unwrap()
        .strip_suffix(": read it first, and follow it.")
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    assert!(text.contains(&published), "{text}");
    assert!(!text.contains(&old_head), "{text}");
    assert!(text.contains("`head_sha`"), "{text}");

    assert_eq!(git(&old, &["rev-parse", "HEAD"]), old_head);
    assert_eq!(
        std::fs::read_to_string(old.join("reviewed.txt")).unwrap(),
        "local edit"
    );
    assert!(Worktrees::resumable(&old));

    assert_returned_review_resumes_offline(&root, &terminal.cwd, brief).await;
    drop(std::fs::remove_dir_all(&root));
}

async fn assert_returned_review_resumes_offline(
    root: &std::path::Path,
    first_worktree: &std::path::Path,
    brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
) {
    let next_head = move_default_and_remove_issue_branch(root);
    let next = Arc::new(FakeDriver::default());
    review_outpost(root, &next, true, brief)
        .pass()
        .await
        .unwrap();
    let next_terminal = next.list().unwrap().remove(0);
    assert_eq!(next_terminal.cwd, first_worktree);
    assert_eq!(git(&next_terminal.cwd, &["rev-parse", "HEAD"]), next_head);
    assert!(
        next.argv(&next_terminal.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );

    // A restart keeps that Worktree and Session even without the Forge.
    std::fs::rename(root.join("forge.git"), root.join("offline.git")).unwrap();
    let again = Arc::new(FakeDriver::default());
    review_outpost(root, &again, true, brief)
        .pass()
        .await
        .unwrap();
    let restarted = again.list().unwrap().remove(0);
    assert_eq!(restarted.cwd, next_terminal.cwd);
    assert!(
        again
            .argv(&restarted.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
}

fn review_selection(tree: &std::path::Path) -> PathBuf {
    tree.parent()
        .unwrap()
        .read_dir()
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "read-only-current"))
        .unwrap()
}

#[tokio::test]
async fn a_pinned_review_never_takes_an_active_or_dirty_checkout_on_retry() {
    let root = fresh_root().with_extension("busy-review");
    forge_with_branch(&root);
    let brief = || Ok(review_brief(&fresh_root().with_extension("busy-review")));
    let first = Arc::new(FakeDriver::default());
    review_outpost(&root, &first, false, brief)
        .pass()
        .await
        .unwrap();
    let tree = first.list().unwrap().remove(0).cwd;
    let retry = Arc::new(FakeDriver::default());
    let other = retry
        .open(&Open {
            name: "other".to_owned(),
            cwd: tree.clone(),
            labels: std::collections::BTreeMap::new(),
            env: std::collections::BTreeMap::new(),
            argv: vec!["agent".to_owned()],
        })
        .unwrap();
    let error = review_outpost(&root, &retry, false, brief)
        .pass()
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Driver(why) if why.contains("already bound")));
    retry.close(&other).unwrap();

    let fresh = || {
        Ok(wire::Brief {
            read_only: Some(true),
            ..forge_brief(&fresh_root().with_extension("busy-review"), Some(true))
        })
    };
    let note = review_selection(&tree);
    let selection = std::fs::read_to_string(&note).unwrap();
    let (_, suffix) = selection.split_once('\n').unwrap();
    std::fs::write(&note, "another-worker\n../outside").unwrap();
    let error = review_outpost(&root, &retry, false, fresh)
        .pass()
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Driver(why) if why.contains("invalid Worktree suffix")));
    std::fs::write(&note, format!("another-worker\n{suffix}")).unwrap();
    std::fs::write(tree.join("leftover"), "keep").unwrap();
    let error = review_outpost(&root, &retry, false, fresh)
        .pass()
        .await
        .unwrap_err();
    assert!(matches!(error, Error::Driver(why) if why.contains("published commit")));
    assert_eq!(
        std::fs::read_to_string(tree.join("leftover")).unwrap(),
        "keep"
    );
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn retrying_a_review_refuses_a_clean_head_change_in_a_reused_worktree() {
    let root = fresh_root().with_extension("moved-head");
    forge_with_branch(&root);
    let brief = || Ok(review_brief(&fresh_root().with_extension("moved-head")));
    let first = Arc::new(FakeDriver::default());
    review_outpost(&root, &first, false, brief)
        .pass()
        .await
        .unwrap();
    let tree = first.list().unwrap().remove(0).cwd;
    let review = Arc::new(FakeDriver::default());
    review_outpost(&root, &review, true, brief)
        .pass()
        .await
        .unwrap();
    assert_eq!(review.list().unwrap().remove(0).cwd, tree);

    let expected = git(&tree, &["rev-parse", "HEAD"]);
    let note = review_selection(&tree);
    let selection = std::fs::read_to_string(&note).unwrap();
    let (owner, suffix) = selection.split_once('\n').unwrap();
    let (worker, _) = owner.split_once(' ').unwrap();
    std::fs::write(&note, format!("{worker}\n{suffix}")).unwrap();
    let legacy = Arc::new(FakeDriver::default());
    review_outpost(&root, &legacy, true, brief)
        .pass()
        .await
        .unwrap();
    assert_eq!(legacy.list().unwrap().remove(0).cwd, tree);
    git(&tree, &["commit", "--quiet", "--allow-empty", "-m", "hook"]);
    let moved = git(&tree, &["rev-parse", "HEAD"]);
    let retry = Arc::new(FakeDriver::default());
    let error = review_outpost(&root, &retry, true, brief)
        .pass()
        .await
        .unwrap_err();
    assert!(
        matches!(&error, Error::Driver(why) if why.contains(&expected)),
        "{error}"
    );
    assert_eq!(retry.list().unwrap().len(), 0);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), moved);
    drop(std::fs::remove_dir_all(&root));
}

enum FirstReviewOpenFailure {
    Refused,
    LostReply,
    ListedAfterLostReply,
    NotStarted,
}

struct FailFirstReviewOpen {
    inner: FakeDriver,
    failure: Mutex<Option<FirstReviewOpenFailure>>,
    missing_listing: AtomicBool,
}

impl FailFirstReviewOpen {
    fn new(failure: FirstReviewOpenFailure) -> Self {
        Self {
            inner: FakeDriver::default(),
            failure: Mutex::new(Some(failure)),
            missing_listing: AtomicBool::new(false),
        }
    }
}

impl Driver for FailFirstReviewOpen {
    fn probe(&self) -> Result<Probe, jidoka_outpost_driver::Error> {
        self.inner.probe()
    }

    fn open(&self, open: &Open) -> Result<TerminalId, jidoka_outpost_driver::Error> {
        let failure = self
            .failure
            .lock()
            .map_err(|why| jidoka_outpost_driver::Error::Driver(why.to_string()))?
            .take();
        match failure {
            Some(FirstReviewOpenFailure::Refused) => Err(broken()),
            Some(FirstReviewOpenFailure::LostReply) => {
                self.inner.open(open)?;
                self.missing_listing.store(true, Ordering::Relaxed);
                Err(broken())
            }
            Some(FirstReviewOpenFailure::ListedAfterLostReply) => {
                self.inner.open(open)?;
                Err(broken())
            }
            Some(FirstReviewOpenFailure::NotStarted) => {
                self.missing_listing.store(true, Ordering::Relaxed);
                Err(jidoka_outpost_driver::Error::OpenNotStarted(
                    "the driver could not spawn".to_owned(),
                ))
            }
            None => self.inner.open(open),
        }
    }

    fn list(&self) -> Result<Vec<Terminal>, jidoka_outpost_driver::Error> {
        if self.missing_listing.swap(false, Ordering::Relaxed) {
            return Err(broken());
        }
        self.inner.list()
    }

    fn send(
        &self,
        terminal: &TerminalId,
        input: &jidoka_outpost_driver::Input,
    ) -> Result<(), jidoka_outpost_driver::Error> {
        self.inner.send(terminal, input)
    }

    fn read(
        &self,
        terminal: &TerminalId,
        lines: usize,
    ) -> Result<String, jidoka_outpost_driver::Error> {
        self.inner.read(terminal, lines)
    }

    fn observe(&self, after: u64) -> Result<Vec<Observation>, jidoka_outpost_driver::Error> {
        self.inner.observe(after)
    }

    fn close(&self, terminal: &TerminalId) -> Result<(), jidoka_outpost_driver::Error> {
        self.inner.close(terminal)
    }
}

#[tokio::test]
async fn a_review_whose_first_open_failed_starts_at_the_newly_published_commit() {
    const NAME: &str = "retry-read-only-review";
    assert_review_retry(
        FirstReviewOpenFailure::Refused,
        NAME,
        &broken().to_string(),
        || Ok(review_brief(&fresh_root().with_extension(NAME))),
    )
    .await;
}

#[tokio::test]
async fn a_review_retries_after_the_driver_could_not_start_or_list_terminals() {
    const NAME: &str = "retry-review-after-spawn-failure";
    assert_review_retry(
        FirstReviewOpenFailure::NotStarted,
        NAME,
        "terminal open did not start: the driver could not spawn",
        || Ok(review_brief(&fresh_root().with_extension(NAME))),
    )
    .await;
}

async fn assert_review_retry(
    failure: FirstReviewOpenFailure,
    name: &str,
    expected: &str,
    brief: fn() -> Result<read_brief::Answer, read_brief::Error>,
) {
    let root = fresh_root().with_extension(name);
    forge_with_branch(&root);
    let seed = root.join("seed");
    std::fs::write(seed.join("reviewed.txt"), "first").unwrap();
    git(&seed, &["add", "reviewed.txt"]);
    git(&seed, &["commit", "--quiet", "-m", "original review"]);
    git(&seed, &["push", "--quiet", "origin", "HEAD:jidoka/1"]);

    let driver = Arc::new(FailFirstReviewOpen::new(failure));
    let outpost = review_outpost(&root, &driver, false, brief);
    let failed = outpost.pass().await.unwrap_err();
    assert!(
        matches!(&failed, Error::Driver(why) if why == expected),
        "{failed}"
    );
    driver.missing_listing.store(false, Ordering::Relaxed);
    assert_eq!(driver.list().unwrap(), Vec::<Terminal>::new());

    git(
        &seed,
        &["commit", "--quiet", "--allow-empty", "-m", "moved head"],
    );
    git(&seed, &["push", "--quiet", "origin", "HEAD:jidoka/1"]);
    let published = git(&seed, &["rev-parse", "HEAD"]);

    outpost.pass().await.unwrap();
    let terminal = driver.list().unwrap().remove(0);
    assert_eq!(
        terminal.labels.get("worker").map(String::as_str),
        Some("w1")
    );
    assert_eq!(git(&terminal.cwd, &["rev-parse", "HEAD"]), published);
    assert!(
        !driver
            .inner
            .argv(&terminal.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn a_review_adopts_a_listed_terminal_immediately_after_a_lost_open_reply() {
    const NAME: &str = "listed-review";
    let root = fresh_root().with_extension(NAME);
    forge_with_branch(&root);
    let driver = Arc::new(FailFirstReviewOpen::new(
        FirstReviewOpenFailure::ListedAfterLostReply,
    ));
    let outpost = review_outpost(&root, &driver, false, || {
        Ok(review_brief(&fresh_root().with_extension(NAME)))
    });
    assert_eq!(outpost.pass().await.unwrap().started, 1);
    let terminal = driver.list().unwrap().remove(0);
    assert_eq!(terminal.labels["worker"], "w1");
    assert_eq!(outpost.pass().await.unwrap().started, 0);
    assert_eq!(driver.list().unwrap(), vec![terminal]);
    drop(std::fs::remove_dir_all(root));
}

#[tokio::test]
async fn an_adopted_review_with_a_lost_open_reply_resumes_offline() {
    let root = fresh_root().with_extension("adopt-read-only-review");
    forge_with_branch(&root);
    let driver = Arc::new(FailFirstReviewOpen::new(FirstReviewOpenFailure::LostReply));
    let outpost = review_outpost(&root, &driver, false, || {
        Ok(review_brief(
            &fresh_root().with_extension("adopt-read-only-review"),
        ))
    });
    assert!(matches!(outpost.pass().await, Err(Error::Driver(_))));
    let first = driver.list().unwrap().remove(0);

    // Adopt the terminal whose open reply was lost, then lose the terminal and the Forge.
    outpost.pass().await.unwrap();
    driver.close(&first.id).unwrap();
    let head = git(&first.cwd, &["rev-parse", "HEAD"]);
    std::fs::rename(root.join("forge.git"), root.join("offline.git")).unwrap();

    outpost.pass().await.unwrap();
    let resumed = driver.list().unwrap().remove(0);
    assert_eq!(resumed.cwd, first.cwd);
    assert_eq!(git(&resumed.cwd, &["rev-parse", "HEAD"]), head);
    assert!(
        driver
            .inner
            .argv(&resumed.id)
            .unwrap()
            .iter()
            .any(|arg| arg == "--continue")
    );
    drop(std::fs::remove_dir_all(&root));
}

#[derive(Clone, Default)]
struct OrcaFixture {
    terminals: Arc<Mutex<Vec<serde_json::Value>>>,
    creates: Arc<AtomicUsize>,
    fail_next_list: Arc<AtomicBool>,
    truncate_create_reply: bool,
}

impl jidoka_outpost_driver::orca::Cli for OrcaFixture {
    fn call(
        &self,
        arguments: &[&str],
    ) -> Result<jidoka_outpost_driver::orca::Output, jidoka_outpost_driver::orca::CliError> {
        use jidoka_outpost_driver::orca::CliError;
        use serde_json::json;

        let mut terminals = self
            .terminals
            .lock()
            .map_err(|why| CliError::Response(why.to_string()))?;
        let result = match arguments {
            ["terminal", "list", ..] => {
                if self.fail_next_list.swap(false, Ordering::Relaxed) {
                    return Err(CliError::Response("Orca terminal list failed".to_owned()));
                }
                json!({"terminals": *terminals})
            }
            [
                "terminal",
                "create",
                "--worktree",
                selector,
                "--title",
                title,
                ..,
            ] => {
                let cwd = selector.strip_prefix("path:").unwrap();
                let number = self.creates.fetch_add(1, Ordering::Relaxed) + 1;
                let handle = format!("terminal-{number}");
                terminals.push(json!({
                    "worktreePath": cwd, "title": title, "handle": handle, "verdict": "live",
                }));
                if self.truncate_create_reply {
                    return Ok(jidoka_outpost_driver::orca::Output {
                        success: true,
                        stdout: r#"{"ok":true,"result":{"terminal":"#.to_owned(),
                        stderr: String::new(),
                    });
                }
                json!({"terminal": {"handle": handle}})
            }
            [
                "terminal",
                "read",
                "--terminal",
                handle,
                "--limit",
                "1",
                "--json",
            ] => {
                let Some(terminal) = terminals
                    .iter()
                    .find(|terminal| terminal["handle"].as_str() == Some(*handle))
                else {
                    return Ok(jidoka_outpost_driver::orca::Output {
                        success: false,
                        stdout: String::new(),
                        stderr: "terminal_not_found".to_owned(),
                    });
                };
                json!({"status": terminal["verdict"]})
            }
            ["terminal", "close", "--terminal", handle, "--tab", "--json"] => {
                terminals.retain(|terminal| terminal["handle"].as_str() != Some(*handle));
                json!({})
            }
            _ => {
                return Err(CliError::Response(format!(
                    "unexpected Orca call: {arguments:?}"
                )));
            }
        };
        Ok(jidoka_outpost_driver::orca::Output {
            success: true,
            stdout: json!({"ok": true, "result": result}).to_string(),
            stderr: String::new(),
        })
    }
}

#[tokio::test]
async fn an_unconfirmed_orca_review_keeps_its_resources_without_reopening_across_restart() {
    use jidoka_outpost_cli::mcp::Tokens;
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};
    use jidoka_outpost_driver::orca::Orca;

    let root = fresh_root().with_extension("unconfirmed-orca-review");
    forge_with_branch(&root);
    let work_dir = root.join("work");
    let store = Arc::new(Sqlite::memory().unwrap());
    let orca = OrcaFixture {
        truncate_create_reply: true,
        ..OrcaFixture::default()
    };
    let mirrors = Arc::new(Mirrors::new("git", work_dir.join("mirrors")));
    let runtime = |tokens: &Arc<Tokens>| {
        Outpost::new(
            granting(|| {
                Ok(review_brief(
                    &fresh_root().with_extension("unconfirmed-orca-review"),
                ))
            })
            .with_forge(&root),
            Arc::clone(&store),
            Arc::new(Orca::with(
                Box::new(orca.clone()),
                "outpost-1",
                Some(work_dir.join("orca-terminals.json")),
            )),
            Settings {
                agent: vec![],
                work_dir: work_dir.clone(),
                mcp: Some(Mcp {
                    tokens: Arc::clone(tokens),
                    url: "http://127.0.0.1:1/mcp".to_owned(),
                    tools: vec!["done".to_owned()],
                }),
                ..settings()
            },
        )
        .with_worktrees(Worktrees::new("git"))
        .with_git(Arc::new(WorkerGit::new(Arc::clone(&mirrors))))
    };

    let worker = WorkerId("w1".to_owned());
    let name = terminal_name(&worker);
    let brief = work_dir.join(format!("{name}.brief.md"));
    let bearer = work_dir.join(format!("{name}.bearer"));
    let tokens = Arc::new(Tokens::default());
    let error = runtime(&tokens).pass().await.unwrap_err().to_string();
    assert!(
        error.contains("unreadable Orca terminal create response"),
        "{error}"
    );
    let tree = PathBuf::from(
        orca.terminals
            .lock()
            .unwrap()
            .first()
            .and_then(|terminal| terminal.get("worktreePath"))
            .and_then(serde_json::Value::as_str)
            .unwrap(),
    );
    let head = git(&tree, &["rev-parse", "HEAD"]);
    // The Worktree is clean and its tree is already on the default branch. The sweep must still leave it alone.
    assert_eq!(
        git(&tree, &["rev-parse", "HEAD^{tree}"]),
        git(&tree, &["rev-parse", "refs/forge/main^{tree}"])
    );
    assert_eq!(git(&tree, &["status", "--porcelain"]), "");
    let original_brief = std::fs::read_to_string(&brief).unwrap();
    let original_bearer = std::fs::read_to_string(&bearer).unwrap();
    assert!(original_brief.contains(&head));
    assert!(tokens.has(&worker));

    let next_tokens = Arc::new(Tokens::default());
    let restarted = runtime(&next_tokens);
    for _ in 0..2 {
        let error = restarted.pass().await.unwrap_err().to_string();
        assert!(error.contains("confirm") && error.contains("w1"), "{error}");
    }
    assert_eq!(orca.terminals.lock().unwrap().len(), 1);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read_to_string(&brief).unwrap(), original_brief);
    assert_eq!(std::fs::read_to_string(&bearer).unwrap(), original_bearer);
    assert!(!next_tokens.has(&worker));
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn an_orca_review_keeps_its_launch_pending_until_the_handle_is_persisted() {
    use jidoka_outpost_cli::mcp::Tokens;
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};
    use jidoka_outpost_driver::orca::Orca;

    let root = fresh_root().with_extension("orca-persistence");
    forge_with_branch(&root);
    for restart_before_repair in [false, true] {
        let work_dir = root.join(if restart_before_repair {
            "restart"
        } else {
            "repair"
        });
        let store = Arc::new(Sqlite::memory().unwrap());
        let orca = OrcaFixture::default();
        let state = work_dir.join("orca-terminals.json");
        std::fs::create_dir_all(&state).unwrap();
        let mirrors = Arc::new(Mirrors::new("git", work_dir.join("mirrors")));
        let runtime = |tokens: &Arc<Tokens>, git: &Arc<WorkerGit>| {
            Outpost::new(
                granting(|| {
                    Ok(review_brief(
                        &fresh_root().with_extension("orca-persistence"),
                    ))
                })
                .with_forge(&root),
                Arc::clone(&store),
                Arc::new(Orca::with(
                    Box::new(orca.clone()),
                    "outpost-1",
                    Some(state.clone()),
                )),
                Settings {
                    agent: vec![],
                    work_dir: work_dir.clone(),
                    mcp: Some(Mcp {
                        tokens: Arc::clone(tokens),
                        url: "http://127.0.0.1:1/mcp".to_owned(),
                        tools: vec!["done".to_owned()],
                    }),
                    ..settings()
                },
            )
            .with_worktrees(Worktrees::new("git"))
            .with_git(Arc::clone(git))
        };

        let worker = WorkerId("w1".to_owned());
        let name = terminal_name(&worker);
        let pending = work_dir.join("pending-opens").join(format!("{name}.json"));
        let bearer = work_dir.join(format!("{name}.bearer"));
        let tokens = Arc::new(Tokens::default());
        let git = Arc::new(WorkerGit::new(Arc::clone(&mirrors)));
        let running = runtime(&tokens, &git);
        for _ in 0..2 {
            let error = running.pass().await.unwrap_err().to_string();
            assert!(
                error.contains("persist Orca terminal identities"),
                "{error}"
            );
            assert!(pending.is_file());
            assert!(tokens.has(&worker));
            assert_eq!(orca.terminals.lock().unwrap().len(), 1);
        }
        let original_bearer = std::fs::read_to_string(&bearer).unwrap();
        std::fs::remove_dir(&state).unwrap();
        if !restart_before_repair {
            running.pass().await.unwrap();
            assert!(state.is_file());
            assert!(!pending.exists());
            assert_eq!(std::fs::read_to_string(&bearer).unwrap(), original_bearer);
        }
        drop(running);

        let next_tokens = Arc::new(Tokens::default());
        let next_git = Arc::new(WorkerGit::new(mirrors));
        let restarted = runtime(&next_tokens, &next_git);
        if restart_before_repair {
            let error = restarted.pass().await.unwrap_err().to_string();
            assert!(
                error.contains("no terminal with a trusted identity"),
                "{error}"
            );
            assert!(pending.is_file());
            assert!(!next_tokens.has(&worker));
            assert_eq!(std::fs::read_to_string(&bearer).unwrap(), original_bearer);
        } else {
            restarted.pass().await.unwrap();
        }
        assert_eq!(orca.terminals.lock().unwrap().len(), 1);
    }
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn an_exited_orca_launch_is_confirmed_after_a_transient_list_failure() {
    use jidoka_outpost_cli::sync::terminal_name;
    use jidoka_outpost_driver::orca::Orca;

    let work_dir = fresh_root().with_extension("orca-exit-after-list-failure");
    let state = work_dir.join("orca-terminals.json");
    std::fs::create_dir_all(&state).unwrap();
    let worker = WorkerId("w1".to_owned());
    let pending = work_dir
        .join("pending-opens")
        .join(format!("{}.json", terminal_name(&worker)));
    let orca = OrcaFixture::default();
    let driver = Arc::new(Orca::with(
        Box::new(orca.clone()),
        "outpost-1",
        Some(state.clone()),
    ));
    let store = Arc::new(Sqlite::memory().unwrap());
    let outpost = Outpost::new(
        granting(|| Ok(brief_of("claude-code"))),
        Arc::clone(&store),
        Arc::clone(&driver),
        Settings {
            work_dir: work_dir.clone(),
            ..settings()
        },
    );

    let error = outpost.pass().await.unwrap_err().to_string();
    assert!(
        error.contains("persist Orca terminal identities"),
        "{error}"
    );
    assert!(pending.is_file());

    std::fs::remove_dir(&state).unwrap();
    assert_eq!(driver.list().unwrap().len(), 1);
    assert!(state.is_file());
    orca.terminals.lock().unwrap()[0]["verdict"] = serde_json::json!("exited");
    orca.fail_next_list.store(true, Ordering::Relaxed);

    let error = outpost.pass().await.unwrap_err().to_string();
    assert!(error.contains("Orca terminal list failed"), "{error}");
    let report = outpost.pass().await.unwrap();
    assert!(!pending.exists());
    assert!(store.exited().unwrap().contains(&worker));
    let events = store.events_after(0, 10).unwrap();
    let exit = events
        .iter()
        .find(|event| event.kind == "worker_exited")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&exit.body).unwrap(),
        serde_json::json!({"worker": "w1", "status": 0})
    );
    assert_eq!(report.held, exit.seq);
    assert_eq!(orca.terminals.lock().unwrap().len(), 1);
    drop(std::fs::remove_dir_all(work_dir));
}

#[tokio::test]
async fn a_disappeared_orca_terminal_confirms_its_pending_launch_after_restart() {
    use jidoka_outpost_cli::sync::terminal_name;
    use jidoka_outpost_driver::orca::Orca;

    let work_dir = fresh_root().with_extension("orca-disappeared-before-restart");
    let state = work_dir.join("orca-terminals.json");
    std::fs::create_dir_all(&state).unwrap();
    let worker = WorkerId("w1".to_owned());
    let pending = work_dir
        .join("pending-opens")
        .join(format!("{}.json", terminal_name(&worker)));
    let orca = OrcaFixture::default();
    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = || {
        Arc::new(Orca::with(
            Box::new(orca.clone()),
            "outpost-1",
            Some(state.clone()),
        ))
    };
    let runtime = |driver| {
        Outpost::new(
            granting(|| Ok(brief_of("claude-code"))),
            Arc::clone(&store),
            driver,
            Settings {
                work_dir: work_dir.clone(),
                ..settings()
            },
        )
    };

    let first = driver();
    let error = runtime(Arc::clone(&first)).pass().await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("persist Orca terminal identities")
    );
    // The driver recovered the write, but the Outpost did not clear the pending launch.
    std::fs::remove_dir(&state).unwrap();
    assert_eq!(first.list().unwrap().len(), 1);
    assert!(state.is_file());
    assert!(pending.is_file());
    drop(first);
    orca.terminals.lock().unwrap().clear();

    let restarted = runtime(driver());
    let report = restarted.pass().await.unwrap();
    assert!(!pending.exists());
    assert!(store.exited().unwrap().contains(&worker));
    assert_eq!(restarted.pass().await.unwrap().held, report.held);
    let events = store.events_after(0, 10).unwrap();
    let mut exits = events.iter().filter(|event| event.kind == "worker_exited");
    let exit = exits.next().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&exit.body).unwrap(),
        serde_json::json!({"worker": "w1", "status": 0})
    );
    assert_eq!(report.held, exit.seq);
    assert!(exits.next().is_none());
    assert!(orca.terminals.lock().unwrap().is_empty());
    drop(std::fs::remove_dir_all(work_dir));
}

#[tokio::test]
async fn an_explicitly_closed_orca_terminal_survives_a_failed_exit_record_and_restart() {
    use jidoka_outpost_driver::orca::Orca;

    let work_dir = fresh_root().with_extension("orca-exit-store-failure");
    let store = Arc::new(Sqlite::memory().unwrap());
    let orca = OrcaFixture::default();
    let driver = || {
        Arc::new(Orca::with(
            Box::new(orca.clone()),
            "outpost-1",
            Some(work_dir.join("orca-terminals.json")),
        ))
    };
    let config = || Settings {
        work_dir: work_dir.clone(),
        ..settings()
    };
    let link = || granting(|| Ok(brief_of("claude-code")));

    let first = driver();
    let opened = Outpost::new(link(), Arc::clone(&store), Arc::clone(&first), config());
    assert_eq!(opened.pass().await.unwrap().started, 1);
    drop(opened);
    let terminal = first.list().unwrap().remove(0);
    first.close(&terminal.id).unwrap();

    let failing = Outpost::new(link(), Arc::new(FaultStore), first, config());
    let error = failing.pass().await.unwrap_err();
    assert!(
        matches!(&error, Error::Store(message) if message.contains("could not record Worker exit")),
        "{error}"
    );
    drop(failing);

    let recovered = driver();
    let restarted = Outpost::new(link(), Arc::clone(&store), Arc::clone(&recovered), config());
    let report = restarted.pass().await.unwrap();
    assert_eq!(restarted.pass().await.unwrap().held, report.held);
    assert!(store.exited().unwrap().contains(&WorkerId("w1".to_owned())));
    let events = store.events_after(0, 10).unwrap();
    let mut exits = events.iter().filter(|event| event.kind == "worker_exited");
    let exit = exits.next().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&exit.body).unwrap(),
        serde_json::json!({"worker": "w1", "status": 0})
    );
    assert!(exits.next().is_none());
    assert_eq!(report.held, exit.seq);
    assert_eq!(orca.creates.load(Ordering::Relaxed), 1);
    assert_eq!(recovered.list().unwrap(), Vec::<Terminal>::new());
    assert_eq!(driver().list().unwrap(), Vec::<Terminal>::new());
    drop(std::fs::remove_dir_all(work_dir));
}

async fn reject_replaced_checkout(
    restarted: &Outpost<Link, Sqlite, FakeDriver>,
    tokens: &jidoka_outpost_cli::mcp::Tokens,
    worker: &WorkerId,
    checkout: &std::path::Path,
) {
    let sibling = checkout.with_extension("sibling");
    git(
        checkout,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            sibling.to_str().unwrap(),
        ],
    );
    let gitfile = checkout.join(".git");
    let linked = std::fs::read(&gitfile).unwrap();
    // The Clone registers both paths, but this checkout now points to the sibling's metadata.
    std::fs::copy(sibling.join(".git"), &gitfile).unwrap();
    let error = restarted.pass().await.unwrap_err().to_string();
    assert!(error.contains("not in a Worktree"), "{error}");
    assert!(!tokens.has(worker));

    std::fs::remove_file(&gitfile).unwrap();
    std::os::unix::fs::symlink(sibling.join(".git"), &gitfile).unwrap();
    let error = restarted.pass().await.unwrap_err().to_string();
    assert!(error.contains("not in a Worktree"), "{error}");
    assert!(!tokens.has(worker));

    std::fs::remove_file(&gitfile).unwrap();
    std::fs::write(&gitfile, &linked).unwrap();

    let moved = checkout.with_extension("moved");
    std::fs::rename(checkout, &moved).unwrap();
    std::os::unix::fs::symlink(sibling, checkout).unwrap();
    let error = restarted.pass().await.unwrap_err().to_string();
    assert!(error.contains("not in a Worktree"), "{error}");
    assert!(!tokens.has(worker));
    std::fs::remove_file(checkout).unwrap();
    std::fs::rename(moved, checkout).unwrap();

    let backlink =
        PathBuf::from(git(checkout, &["rev-parse", "--absolute-git-dir"])).join("gitdir");
    let registered = std::fs::read(&backlink).unwrap();
    std::fs::remove_file(&backlink).unwrap();
    let error = restarted.pass().await.unwrap_err().to_string();
    assert!(error.contains("not in a Worktree"), "{error}");
    assert!(!tokens.has(worker));
    std::fs::write(backlink, registered).unwrap();
}

async fn call_git_tool(
    url: &str,
    bearer: &str,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let (url, bearer, name) = (url.to_owned(), bearer.to_owned(), name.to_owned());
    tokio::task::spawn_blocking(move || {
        ureq::post(&url).header("Authorization", &format!("Bearer {bearer}"))
            .send_json(serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":arguments}}))
            .unwrap().body_mut().read_json().unwrap()
    }).await.unwrap()
}

async fn reject_changed_gitfile(url: &str, bearer: &str, checkout: &std::path::Path) {
    let sibling = checkout.with_extension("late-sibling");
    git(
        checkout,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            sibling.to_str().unwrap(),
        ],
    );
    let gitfile = checkout.join(".git");
    let linked = std::fs::read(&gitfile).unwrap();
    std::fs::copy(sibling.join(".git"), &gitfile).unwrap();
    for tool in ["done", "push", "sync"] {
        let reply = call_git_tool(url, bearer, tool, serde_json::json!({"outcome":"done"})).await;
        assert_eq!(
            reply
                .pointer("/result/isError")
                .and_then(serde_json::Value::as_bool),
            Some(true),
            "{reply}"
        );
        assert!(
            reply
                .pointer("/result/content/0/text")
                .and_then(serde_json::Value::as_str)
                .unwrap()
                .contains("assigned Git registration"),
            "{reply}"
        );
    }
    std::fs::write(&gitfile, &linked).unwrap();
}

#[tokio::test]
async fn a_running_developer_can_push_a_new_commit_with_done_after_outpost_restart() {
    use jidoka_outpost_cli::mcp::{OverLink, Tokens, router_with_git};
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};

    let root = fresh_root().with_extension("restart-auto-push");
    let forge = forge_with_branch(&root);
    let default = git(&root.join("seed"), &["rev-parse", "HEAD"]);
    let published = pushed_elsewhere(&root, &forge);
    let work_dir = root.join("work\nhost");
    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let mirrors = Arc::new(Mirrors::new("git", root.join("mirrors")));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let process = |tokens, git| {
        Outpost::new(
            granting(|| {
                Ok(wire::Brief {
                    repository: Some(wire::Repository {
                        // The Brief's private Forge URL is not the route used by this Outpost.
                        url: "https://forge.invalid/private/widgets.git".to_owned(),
                        branch: "jidoka/1".to_owned(),
                        fresh: None,
                    }),
                    tools: vec!["done".to_owned(), "push".to_owned(), "sync".to_owned()],
                    ..brief_of("claude-code")
                })
            })
            .with_forge(&root),
            Arc::clone(&store),
            Arc::clone(&driver),
            Settings {
                agent: vec![],
                work_dir: work_dir.clone(),
                mcp: Some(Mcp {
                    tokens,
                    url: url.clone(),
                    tools: vec!["done".to_owned(), "push".to_owned(), "sync".to_owned()],
                }),
                ..settings()
            },
        )
        .with_git(git)
        .with_worktrees(Worktrees::new("git"))
    };

    let first = process(
        Arc::new(Tokens::default()),
        Arc::new(WorkerGit::new(Arc::clone(&mirrors))),
    );
    assert_eq!(first.pass().await.unwrap().started, 1);
    let terminal = driver.list().unwrap().remove(0);
    assert_eq!(git(&terminal.cwd, &["rev-parse", "HEAD"]), published);
    assert_eq!(git(&terminal.cwd, &["remote"]), "");
    git(
        &terminal.cwd,
        &["commit", "--quiet", "--allow-empty", "-m", "Unpushed work"],
    );
    let head = git(&terminal.cwd, &["rev-parse", "HEAD"]);
    let worker = WorkerId("w1".to_owned());
    let bearer =
        std::fs::read_to_string(work_dir.join(format!("{}.bearer", terminal_name(&worker))))
            .unwrap();
    drop(first);

    let tokens = Arc::new(Tokens::default());
    let git_registry = Arc::new(WorkerGit::new(mirrors));
    let restarted = process(Arc::clone(&tokens), Arc::clone(&git_registry));
    reject_replaced_checkout(&restarted, &tokens, &worker, &terminal.cwd).await;
    assert_eq!(restarted.pass().await.unwrap().started, 0);
    let router = router_with_git(
        tokens,
        Arc::clone(&store),
        Arc::new(OverLink(silent())),
        git_registry,
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    reject_changed_gitfile(&url, &bearer, &terminal.cwd).await;
    let answer = call_git_tool(&url, &bearer, "done", serde_json::json!({"outcome":"done"})).await;
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(
        git(
            &root.join("forge.git"),
            &["rev-parse", "refs/heads/jidoka/1"]
        ),
        head
    );
    assert_eq!(
        git(&root.join("forge.git"), &["rev-parse", "refs/heads/main"]),
        default
    );
    let event = store
        .events_after(0, 20)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "agent_done")
        .unwrap();
    let done: serde_json::Value = serde_json::from_str(&event.body).unwrap();
    assert_eq!(done["pushed_head_sha"], head);
    assert_eq!(driver.started(), 1);
    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

fn changing_review_brief(verify_head: bool) -> wire::Brief {
    let root = fresh_root().with_extension("restart-review-mode");
    wire::Brief {
        read_only: None,
        verify_head: Some(verify_head),
        tools: vec!["done".to_owned(), "push".to_owned(), "sync".to_owned()],
        ..review_brief(&root)
    }
}

async fn assert_review_does_not_publish(url: &str, bearer: &str, reviewed: &str, store: &Sqlite) {
    use serde_json::{Value, json};

    let push = call_git_tool(url, bearer, "push", json!({})).await;
    assert!(
        push.pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap()
            .contains("no tool push"),
        "{push}"
    );
    let done = call_git_tool(
        url,
        bearer,
        "done",
        json!({"outcome":"approved","head_sha":reviewed}),
    )
    .await;
    assert_eq!(
        done.pointer("/result/isError").and_then(Value::as_bool),
        Some(false),
        "{done}"
    );
    let event = store
        .events_after(0, 20)
        .unwrap()
        .into_iter()
        .find(|event| event.kind == "agent_done")
        .unwrap();
    let report: Value = serde_json::from_str(&event.body).unwrap();
    assert_eq!(
        report.get("head_sha").and_then(Value::as_str),
        Some(reviewed)
    );
    assert_eq!(report.get("pushed_head_sha"), None);
}

#[tokio::test]
async fn a_running_review_keeps_its_publish_restriction_after_the_outpost_settings_change() {
    use jidoka_outpost_cli::mcp::{OverLink, Tokens, router_with_git};
    use jidoka_outpost_cli::sync::{Mcp, terminal_name};
    let root = fresh_root().with_extension("restart-review-mode");
    forge_with_branch(&root);
    let work_dir = root.join("work");
    let store = Arc::new(Sqlite::memory().unwrap());
    let driver = Arc::new(FakeDriver::default());
    let mirrors = Arc::new(Mirrors::new("git", root.join("mirrors")));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let process = |link: Link, tokens, git, agent| {
        Outpost::new(
            link.with_forge(&root),
            Arc::clone(&store),
            Arc::clone(&driver),
            Settings {
                agent,
                work_dir: work_dir.clone(),
                mcp: Some(Mcp {
                    tokens,
                    url: url.clone(),
                    tools: vec!["done".to_owned(), "push".to_owned(), "sync".to_owned()],
                }),
                ..settings()
            },
        )
        .with_git(git)
        .with_worktrees(Worktrees::new("git"))
    };
    let first = process(
        granting(|| Ok(changing_review_brief(true))),
        Arc::new(Tokens::default()),
        Arc::new(WorkerGit::new(Arc::clone(&mirrors))),
        vec![],
    );
    assert_eq!(first.pass().await.unwrap().started, 1);
    let terminal = driver.list().unwrap().remove(0);
    let reviewed = git(&terminal.cwd, &["rev-parse", "HEAD"]);
    let bearer = std::fs::read_to_string(work_dir.join(format!(
        "{}.bearer",
        terminal_name(&WorkerId("w1".to_owned()))
    )))
    .unwrap();
    drop(first);

    let latest = move_default_and_remove_issue_branch(&root);
    let seed = root.join("seed");
    git(&seed, &["push", "--quiet", "origin", "HEAD:jidoka/1"]);
    assert_ne!(reviewed, latest);
    let tokens = Arc::new(Tokens::default());
    let git_registry = Arc::new(WorkerGit::new(mirrors));
    let restarted = process(
        granting(|| Ok(changing_review_brief(false))),
        Arc::clone(&tokens),
        Arc::clone(&git_registry),
        vec!["custom-agent".to_owned()],
    );
    assert_eq!(restarted.pass().await.unwrap().started, 0);
    let router = router_with_git(
        tokens,
        Arc::clone(&store),
        Arc::new(OverLink(silent())),
        git_registry,
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    assert_review_does_not_publish(&url, &bearer, &reviewed, &store).await;
    assert_eq!(
        git(
            &root.join("forge.git"),
            &["rev-parse", "refs/heads/jidoka/1"]
        ),
        latest
    );

    task.abort();
    drop(std::fs::remove_dir_all(&root));
}

#[tokio::test]
async fn outpost_injects_git_config_count_hooks_when_default_branch_enables_strip_ai_trailers() {
    use jidoka_outpost_cli::sync::Mcp;

    let root = fresh_root().with_extension("trailer-hooks");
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
            ..forge_brief(&fresh_root().with_extension("trailer-hooks"), None)
        })
    })
    .with_forge(&root);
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
    .with_worktrees(Worktrees::new("git"))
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

    store
        .reconcile(&[(1, WorkerId("w-spin".to_owned()))], 1)
        .unwrap();
    outpost.pass().await.unwrap();
    let repaired = std::fs::read_to_string(dir.join(".jidoka-session.jsonl")).unwrap();
    assert!(!repaired.contains(r#""type":"thinking""#));
    assert!(repaired.contains(r#""text":"err""#));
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
                pin_revision: request.body.pin_revision,
                explicit_program: request.body.explicit_program,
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
