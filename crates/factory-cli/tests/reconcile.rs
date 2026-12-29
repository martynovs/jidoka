//! Tests for Host vitals admission gating (`Hosts::with_pressured`) and the periodic
//! read-only stranded-Course reconciler (`reconcile::sweep`).

#![expect(clippy::unwrap_used, reason = "test assertions fail directly")]

use std::collections::BTreeMap;
use std::sync::Arc;

use jidoka_domain::pipeline::{Next, Outcome, Pipeline, State, Step, StepName};
use jidoka_factory_cli::faults::STRANDED_COURSE;
use jidoka_factory_cli::hosts;
use jidoka_factory_cli::layers::NoFiles;
use jidoka_factory_cli::reconcile;
use jidoka_factory_cli::service::Service;
use jidoka_factory_store::{
    Advance, CourseRow, FailureId, Failures, Fleet, HostVitals, Inbox, Key, MessageId, Messages,
    PressureThresholds, Store, WorkerId, is_pressured,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_protocol::client::jidoka_link::{Api, advertise};
use jidoka_protocol::types as wire;

const DONE: i64 = i64::MAX;

fn simple_pipeline() -> Pipeline {
    Pipeline::new(vec![Step {
        name: StepName("build".to_owned()),
        role: "developer".to_owned(),
        optional: false,
        factory_merge: false,
        routes: BTreeMap::from([(Outcome("done".to_owned()), Next::End)]),
    }])
    .unwrap()
}

fn vitals_adv(avail_ram_mb: u64) -> advertise::Request {
    advertise::Request {
        body: wire::Advertised {
            pin_revision: Some(1),
            explicit_program: None,
            kinds: vec![wire::AgentKind("codex".to_owned())],
            hosts: Some(vec![wire::HostSlots {
                name: "h1".to_owned(),
                slots: 2,
                vitals: Some(wire::HostVitals {
                    avail_ram_mb: Some(avail_ram_mb),
                    free_disk_mb: Some(20_000),
                    cpu_load_pct: Some(25),
                }),
            }]),
            capabilities: None,
            quotas: None,
            version: None,
            build_sha: None,
        },
    }
}

#[tokio::test]
async fn pressured_host_holds_new_placements_without_closing_running_workers() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let service = Service::new(Arc::clone(&store), "o1".to_owned());

    store
        .set_agent_pins(
            &[jidoka_factory_store::AgentPin {
                agent: "codex".to_owned(),
                tool: "codex".to_owned(),
                version: "0.180.0".to_owned(),
            }],
            1,
        )
        .unwrap();
    // Advertise Host h1 with healthy vitals via Service::advertise.
    service.advertise(vitals_adv(8192)).await.unwrap();

    // Place a running Worker w1 on h1.
    let key1 = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    store.place(&key1, WorkerId("w1".to_owned()), 1).unwrap();
    store.bind(&WorkerId("w1".to_owned()), "o1", "h1").unwrap();

    // Healthy Host accepts a second placement.
    let restored = hosts::restore(&*store, &NoFiles, "o1").unwrap().unwrap();
    assert_eq!(restored.place(hosts::FAST, 10).as_deref(), Some("h1"));
    assert_eq!(
        hosts::pressured_names(&*store, &["o1".to_owned()]).unwrap(),
        Vec::<String>::new()
    );

    // Advertise RAM pressure on h1 -> holds back new placement WITHOUT closing running w1!
    service.advertise(vitals_adv(256)).await.unwrap();

    let pressured = hosts::restore(&*store, &NoFiles, "o1").unwrap().unwrap();
    assert_eq!(pressured.place(hosts::FAST, 20), None);
    assert_eq!(
        hosts::pressured_names(&*store, &["o1".to_owned()]).unwrap(),
        vec!["h1".to_owned()]
    );
    // Running Worker w1 is NOT closed or superseded.
    assert!(
        store
            .current_workers()
            .unwrap()
            .iter()
            .any(|w| w.worker.0 == "w1")
    );

    // Relieving pressure allows placement again.
    store
        .set_hosts_with_vitals(
            "o1",
            &[(
                "h1".to_owned(),
                2,
                Some(HostVitals {
                    avail_ram_mb: Some(4096),
                    free_disk_mb: Some(10_000),
                    cpu_load_pct: Some(30),
                }),
            )],
        )
        .unwrap();
    let relieved = hosts::restore(&*store, &NoFiles, "o1").unwrap().unwrap();
    assert_eq!(relieved.place(hosts::FAST, 30).as_deref(), Some("h1"));

    // Threshold helper checks disk and CPU pressure too.
    let t = PressureThresholds::default();
    assert!(is_pressured(
        &HostVitals {
            avail_ram_mb: Some(4096),
            free_disk_mb: Some(512),
            cpu_load_pct: Some(10),
        },
        &t
    ));
    assert!(is_pressured(
        &HostVitals {
            avail_ram_mb: Some(4096),
            free_disk_mb: Some(10_000),
            cpu_load_pct: Some(95),
        },
        &t
    ));
}

#[test]
fn without_a_directory_a_replacement_stays_on_the_original_outpost() {
    let store = Sqlite::memory().unwrap();
    let worker = WorkerId("original".to_owned());
    let key = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    store.place(&key, worker.clone(), 1).unwrap();
    for outpost in ["other", "owner"] {
        store
            .set_hosts(outpost, &[("a".to_owned(), 1), ("b".to_owned(), 1)])
            .unwrap();
        store
            .set_kinds(outpost, &["claude-code".to_owned()])
            .unwrap();
    }
    store.bind(&worker, "owner", "a").unwrap();
    store.set_fault("owner", "a", Some(1)).unwrap();
    let replaced = hosts::replace(
        &store,
        &NoFiles,
        &["other".to_owned(), "owner".to_owned()],
        &std::collections::BTreeSet::new(),
        2_000_000,
    )
    .unwrap();
    assert_eq!(replaced, 1);
    let replacement = store.current_workers().unwrap().remove(0).worker;
    assert_ne!(replacement, worker);
    let bound = store
        .bound()
        .unwrap()
        .into_iter()
        .find(|b| b.worker == replacement)
        .unwrap();
    assert_eq!(bound.outpost, "owner");
    assert_eq!(bound.host.as_deref(), Some("b"));
}

#[test]
fn only_the_workers_own_outpost_can_suppress_recovery_with_queued_done() {
    let store = Sqlite::memory().unwrap();
    let worker = WorkerId("w1".to_owned());
    let course = CourseRow {
        legacy: false,
        pipeline: "feature".to_owned(),
        definition: simple_pipeline(),
        state: State::At(StepName("build".to_owned())),
        visits: Vec::new(),
    };
    store
        .advance(
            "owner",
            0,
            Some(&Advance {
                issue: "p#1".to_owned(),
                course,
                next: Some(("developer".to_owned(), worker.clone())),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    store.set_hosts("owner", &[("host".to_owned(), 1)]).unwrap();
    store.bind(&worker, "owner", "host").unwrap();
    store.hear(&worker, 15, Some(DONE)).unwrap();

    let running = ["owner".to_owned(), "other".to_owned()];
    for (outpost, stranded) in [("other", 1), ("owner", 0)] {
        store
            .accept_events(
                outpost,
                &[jidoka_factory_store::Event {
                    seq: 1,
                    at: 20,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({"worker": worker.0, "outcome": "done"}).to_string(),
                }],
            )
            .unwrap();
        assert_eq!(
            reconcile::sweep(&store, &NoFiles, &running, &BTreeMap::new(), 30).unwrap(),
            stranded
        );
    }
}

#[test]
fn stranded_course_reconciler_emits_and_clears_alerts() {
    let store = Sqlite::memory().unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let def = simple_pipeline();

    // Advance an active Course for p#1 at step "build" without placing a live Worker.
    let course_row = CourseRow {
        legacy: false,
        pipeline: "feature".to_owned(),
        definition: def,
        state: State::At(StepName("build".to_owned())),
        visits: Vec::new(),
    };
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#1".to_owned(),
                course: course_row,
                next: None,
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();

    // 1) Active Course with no live Worker and no typed Wait -> stranded Alert!
    let no_wait = BTreeMap::new();
    let n = reconcile::sweep(&store, &NoFiles, &["o1".to_owned()], &no_wait, 20).unwrap();
    assert_eq!(n, 1);
    let open = store
        .failures(Some(STRANDED_COURSE), true, FailureId(0), 10)
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].1.subject.name, "p#1");
    let alerts = store
        .inbox(Some("p"), &Inbox::Human, false, MessageId(0), 10)
        .unwrap();
    assert_eq!(alerts.len(), 1);

    // 2) Active Course marked as Waiting on a Host of o1 while h1 has room -> STILL stranded!
    let waiting = BTreeMap::from([(
        "p#1".to_owned(),
        reconcile::WaitingIssue::Host {
            outpost: "o1".to_owned(),
            fast_after: hosts::FAST,
        },
    )]);
    let n2 = reconcile::sweep(&store, &NoFiles, &["o1".to_owned()], &waiting, 30).unwrap();
    assert_eq!(n2, 1);

    // 3) If h1 is pressured (no eligible Host on o1 has room), Waiting is valid -> clears STRANDED_COURSE!
    store
        .set_hosts_with_vitals(
            "o1",
            &[(
                "h1".to_owned(),
                2,
                Some(HostVitals {
                    avail_ram_mb: Some(100),
                    free_disk_mb: Some(10_000),
                    cpu_load_pct: Some(10),
                }),
            )],
        )
        .unwrap();
    let n3 = reconcile::sweep(&store, &NoFiles, &["o1".to_owned()], &waiting, 40).unwrap();
    assert_eq!(n3, 0);
    let open_after = store
        .failures(Some(STRANDED_COURSE), true, FailureId(0), 10)
        .unwrap();
    assert_eq!(open_after.len(), 0);
}

#[test]
fn reconciler_handles_deciding_and_escalated_decisions() {
    let store = Sqlite::memory().unwrap();
    let def = simple_pipeline();
    let no_wait = BTreeMap::new();
    // State::Deciding with no open Decision request -> stranded!
    let deciding_row = CourseRow {
        legacy: false,
        pipeline: "feature".to_owned(),
        definition: def,
        state: State::Deciding(StepName("build".to_owned())),
        visits: Vec::new(),
    };
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#2".to_owned(),
                course: deciding_row,
                next: None,
                close: false,
                decision: None,
            }),
            50,
        )
        .unwrap();
    let n4 = reconcile::sweep(&store, &NoFiles, &["o1".to_owned()], &no_wait, 60).unwrap();
    assert_eq!(n4, 1);

    // Once an open Decision request for (p#2, build) exists (even if escalated), p#2 is no longer stranded!
    let req_id = store
        .send_request(
            "p",
            jidoka_domain::message::Sender::Step {
                issue: "p#2".to_owned(),
                step: "build".to_owned(),
            },
            "Run build?",
            65,
        )
        .unwrap();
    store.escalate(req_id, "Passing to human", 66).unwrap();
    let n5 = reconcile::sweep(&store, &NoFiles, &["o1".to_owned()], &no_wait, 70).unwrap();
    assert_eq!(n5, 0);
}

#[test]
fn driver_pass_head_of_line_pressured_wait_does_not_strand_queued_course() {
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::Event;

    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store
        .set_hosts_with_vitals(
            "o1",
            &[(
                "h1".to_owned(),
                2,
                Some(HostVitals {
                    avail_ram_mb: Some(128),
                    free_disk_mb: Some(10_000),
                    cpu_load_pct: Some(20),
                }),
            )],
        )
        .unwrap();

    let two_step = Pipeline::new(vec![
        Step {
            name: StepName("plan".to_owned()),
            role: "planner".to_owned(),
            optional: false,
            factory_merge: false,
            routes: BTreeMap::from([(
                Outcome("done".to_owned()),
                Next::Step(StepName("build".to_owned())),
            )]),
        },
        Step {
            name: StepName("build".to_owned()),
            role: "developer".to_owned(),
            optional: false,
            factory_merge: false,
            routes: BTreeMap::from([(Outcome("done".to_owned()), Next::End)]),
        },
    ])
    .unwrap();

    // Two active Courses at step "plan" with Workers w1 and w2, both already marked DONE on ingest.
    for (issue, worker) in [("p#1", "w1"), ("p#2", "w2")] {
        store
            .advance(
                "o0",
                0,
                Some(&Advance {
                    issue: issue.to_owned(),
                    course: CourseRow {
                        legacy: false,
                        pipeline: "feature".to_owned(),
                        definition: two_step.clone(),
                        state: State::At(StepName("plan".to_owned())),
                        visits: Vec::new(),
                    },
                    next: Some(("planner".to_owned(), WorkerId(worker.to_owned()))),
                    close: false,
                    decision: None,
                }),
                10,
            )
            .unwrap();
        store
            .bind(&WorkerId(worker.to_owned()), "o1", "h1")
            .unwrap();
        store
            .hear(&WorkerId(worker.to_owned()), 15, Some(DONE))
            .unwrap();
    }

    // Both Workers emit agent_done; seq 1 (p#1) hits pressured-Host Wait and blocks seq 2 (p#2).
    store
        .accept_events(
            "o1",
            &[
                Event {
                    seq: 1,
                    at: 20,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({"worker": "w1", "outcome": "done"}).to_string(),
                },
                Event {
                    seq: 2,
                    at: 21,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({"worker": "w2", "outcome": "done"}).to_string(),
                },
            ],
        )
        .unwrap();

    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    let (skipped, err) = driver.pass();
    assert!(err.is_none(), "{err:?}");
    assert!(
        skipped
            .iter()
            .any(|s| s.why.contains("host_pressured:") && s.why.contains("h1")),
        "expected host_pressured skip: {skipped:?}"
    );
    // Neither p#1 (typed Host Wait) nor p#2 (queued undriven agent_done) is falsely flagged stranded!
    let open = store
        .failures(Some(STRANDED_COURSE), true, FailureId(0), 10)
        .unwrap();
    assert_eq!(open.len(), 0);
}
