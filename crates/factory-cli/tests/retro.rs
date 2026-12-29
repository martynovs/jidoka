//! Integration tests for Factory Usage accounting, Miss Deriver, and actionable `done` refusals.

use std::collections::BTreeMap;
use std::sync::Arc;

use jidoka_domain::failure::{Subject, Thing};
use jidoka_domain::message::{Inbox, Replier, Sender};
use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, Step, StepName};
use jidoka_domain::retrospective::DEFAULT_MISS_WINDOW_MS;
use jidoka_domain::usage::{UNKNOWN_USAGE_REASON, UsageStatus};
use jidoka_factory_cli::drive::Driver;
use jidoka_factory_cli::retro::{
    aggregate_usage_from_store, derive_misses_from_store, render_misses, render_usage,
};
use jidoka_factory_store::{
    Advance, CourseRow, Event, Failures, Findings as _, Fleet, Key, MessageId, Messages,
    NewFinding, Store, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;

fn event(seq: u64, at: i64, kind: &str, body: &serde_json::Value) -> Event {
    Event {
        seq,
        at,
        kind: kind.to_owned(),
        body: body.to_string(),
    }
}

#[test]
fn driver_accounts_worker_usage_and_marks_unexported_workers_as_unknown() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let k1 = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    let k2 = Key {
        issue: "p#1".to_owned(),
        role: "reviewer".to_owned(),
    };
    store.place(&k1, WorkerId("w1".to_owned()), 10).unwrap();
    store.place(&k2, WorkerId("w2".to_owned()), 11).unwrap();
    store
        .accept_events(
            "o1",
            &[event(
                1,
                100,
                "worker_usage",
                &serde_json::json!({
                    "worker": "w1",
                    "model": "claude-sonnet",
                    "input_tokens": 500,
                    "output_tokens": 120,
                    "cache_read_tokens": 50,
                    "cache_creation_tokens": 10
                }),
            )],
        )
        .unwrap();

    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    let (_, err) = driver.pass();
    assert!(err.is_none());

    let report = aggregate_usage_from_store(&*store, Some("p"), None).unwrap();
    assert_eq!(report.workers.len(), 2);
    assert!(matches!(
        report.workers[0].status,
        UsageStatus::Known { ref totals, .. } if totals.total_tokens() == 680
    ));
    assert_eq!(
        report.workers[1].status,
        UsageStatus::Unknown {
            reason: UNKNOWN_USAGE_REASON.to_owned()
        }
    );

    let text = render_usage(&report, false);
    assert!(text.contains("tokens=680"));
    assert!(text.contains("usage=unknown"));
    assert!(text.contains("role:developer"));
    assert!(text.contains("model:claude-sonnet"));
    let json_text = render_usage(&report, true);
    assert!(json_text.contains("\"status\": \"unknown\""));
    assert!(json_text.contains("\"by_role\""));
    assert!(json_text.contains("\"by_model\""));
}

fn seed_miss_fixture(store: &Sqlite, hour: i64) -> Result<(), jidoka_factory_store::Error> {
    let key = Key {
        issue: "p#1".to_owned(),
        role: "developer".to_owned(),
    };
    store.place(&key, WorkerId("w1".to_owned()), 100)?;
    let req_id = store.send_request(
        "p",
        Sender::Agent {
            issue: "p#1".to_owned(),
            role: "developer".to_owned(),
        },
        "should I refactor?",
        hour,
    )?;
    store.reply(
        req_id,
        Replier::Coordinator,
        None,
        "go ahead without asking",
        2 * hour,
    )?;
    store.report_failure(
        "silent",
        &Subject {
            thing: Thing::Worker,
            name: "w1".to_owned(),
            outpost: None,
            seen_by: Some("p".to_owned()),
        },
        &["p".to_owned()],
        "w1 went quiet",
        5 * hour,
    )?;
    store.report_failure(
        "link_quiet",
        &Subject {
            thing: Thing::Outpost,
            name: "o1".to_owned(),
            outpost: None,
            seen_by: None,
        },
        &[],
        "outpost quiet",
        5 * hour + 1,
    )?;
    store.record_change(
        "merge_reverted",
        &serde_json::json!({"issue": "p#1"}).to_string(),
        6 * hour,
    )?;
    store.send_input(
        "p",
        Inbox::Agent {
            issue: "p#1".to_owned(),
            role: "developer".to_owned(),
        },
        "please stop and revert",
        8 * hour,
    )?;
    let esc_req = store.send_request(
        "p",
        Sender::Agent {
            issue: "p#1".to_owned(),
            role: "developer".to_owned(),
        },
        "need human?",
        hour,
    )?;
    let esc_id = store.escalate(esc_req, "passing to human", hour + 10)?;
    store.reply(
        esc_id,
        Replier::Person,
        Some(jidoka_auth::UserId(1)),
        "human approved",
        hour + 15,
    )?;
    store.send_notice("p", "fyi", hour + 20)?;
    store.send_input("p", Inbox::Human, "general note", hour + 25)?;
    Ok(())
}

#[test]
fn miss_deriver_works_against_real_factory_messages_and_failures() {
    let store = Sqlite::memory().unwrap();
    seed_miss_fixture(&store, 3_600_000_i64).unwrap();

    let misses = derive_misses_from_store(&store, DEFAULT_MISS_WINDOW_MS).unwrap();
    assert_eq!(misses.len(), 3);
    let text = render_misses(&misses, false);
    assert!(text.contains("p#1 msg#1 -> failure(silent)"));
    assert!(text.contains("p#1 msg#1 -> revert(merge_reverted)"));
    assert!(text.contains("p#1 msg#1 -> human_input"));
    assert!(text.contains("go ahead without asking"));
    let json_text = render_misses(&misses, true);
    assert!(json_text.contains("\"trigger\": \"failure:silent\""));
    assert!(json_text.contains("\"trigger\": \"revert:merge_reverted\""));
    assert!(json_text.contains("\"trigger\": \"human_input\""));
}

#[test]
fn invalid_outcome_and_unknown_pipeline_send_actionable_done_refused_replies() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let pipe = Pipeline::new(vec![Step {
        name: StepName("implement".to_owned()),
        role: "developer".to_owned(),
        optional: false,
        factory_merge: false,
        routes: BTreeMap::from([(Outcome("ready".to_owned()), Next::End)]),
    }])
    .unwrap();
    let course = Course::begin(&pipe);
    let row = CourseRow::of("dev", &pipe, &course);
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#7".to_owned(),
                course: row,
                next: Some(("developer".to_owned(), WorkerId("w7".to_owned()))),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    store
        .place(
            &Key {
                issue: "p#8".to_owned(),
                role: "triage".to_owned(),
            },
            WorkerId("t8".to_owned()),
            11,
        )
        .unwrap();
    store.set_kinds("o1", &["claude".to_owned()]).unwrap();
    store.set_hosts("o1", &[("host".to_owned(), 2)]).unwrap();
    for worker in ["w7", "t8"] {
        store
            .bind(&WorkerId(worker.to_owned()), "o1", "host")
            .unwrap();
    }
    store
        .accept_events(
            "o1",
            &[
                event(
                    1,
                    20,
                    "agent_done",
                    &serde_json::json!({"worker": "w7", "outcome": "bogus"}),
                ),
                event(
                    2,
                    21,
                    "agent_done",
                    &serde_json::json!({"worker": "t8", "outcome": "nonexistent"}),
                ),
            ],
        )
        .unwrap();

    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    let (skipped, err) = driver.pass();
    assert!(err.is_none());
    assert_eq!(skipped.len(), 2);

    let dev_replies = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#7".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(dev_replies.len(), 1);
    assert!(dev_replies[0].1.body.starts_with("done refused:"));
    assert!(dev_replies[0].1.body.contains("Valid outcomes: ready"));

    let triage_replies = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#8".to_owned(),
                role: "triage".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(triage_replies.len(), 1);
    assert!(triage_replies[0].1.body.starts_with("done refused:"));
    assert!(triage_replies[0].1.body.contains("Valid Pipelines: dev"));
}

#[test]
fn findings_refusals_send_actionable_done_refused_replies() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let pipe = Pipeline::new(vec![Step {
        name: StepName("implement".to_owned()),
        role: "developer".to_owned(),
        optional: false,
        factory_merge: false,
        routes: BTreeMap::from([(Outcome("ready".to_owned()), Next::End)]),
    }])
    .unwrap();
    let row = CourseRow::of("dev", &pipe, &Course::begin(&pipe));
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#7".to_owned(),
                course: row,
                next: Some(("developer".to_owned(), WorkerId("w7".to_owned()))),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    store.set_kinds("o1", &["claude".to_owned()]).unwrap();
    store.set_hosts("o1", &[("host".to_owned(), 1)]).unwrap();
    store
        .bind(&WorkerId("w7".to_owned()), "o1", "host")
        .unwrap();
    let fid = store
        .record_finding(
            &NewFinding {
                issue: "p#7".to_owned(),
                step: "implement".to_owned(),
                role: "reviewer".to_owned(),
                categories: vec!["bug".to_owned()],
                severity: jidoka_domain::finding::Severity::Major,
                blocking: true,
                location: "src/lib.rs:1".to_owned(),
                problem: "panics".to_owned(),
                fix: "handle err".to_owned(),
            },
            15,
        )
        .unwrap();
    store
        .accept_events(
            "o1",
            &[
                event(
                    1,
                    22,
                    "agent_done",
                    &serde_json::json!({"worker": "w7", "outcome": "ready"}),
                ),
                event(
                    2,
                    23,
                    "agent_done",
                    &serde_json::json!({
                        "worker": "w7",
                        "outcome": "ready",
                        "answers_json": serde_json::json!({
                            fid.to_string(): "fixed",
                            (fid + 999).to_string(): "fixed"
                        }).to_string()
                    }),
                ),
            ],
        )
        .unwrap();
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    let (skipped, err) = driver.pass();
    assert!(err.is_none());
    assert_eq!(skipped.len(), 2);

    let replies = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#7".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(replies.len(), 2);
    assert!(replies[0].1.body.starts_with("done refused:"));
    assert!(
        replies[0]
            .1
            .body
            .contains("unanswered open blocking Findings")
    );
    assert!(replies[1].1.body.starts_with("done refused:"));
    assert!(replies[1].1.body.contains("invalid Findings payload"));
}

#[tokio::test]
async fn factory_retro_cli_subcommands_run_read_only_over_sqlite() {
    use clap::Parser as _;
    use jidoka_factory_cli::app::{Cli, run_to};

    let db = std::env::temp_dir().join(format!("jidoka-factory-retro-{}.db", std::process::id()));
    let store = Sqlite::open(&db).unwrap();
    store
        .place(
            &Key {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1".to_owned()),
            10,
        )
        .unwrap();
    drop(store);

    let mut misses_out = Vec::new();
    let cli_misses = Cli::parse_from([
        "jidoka-factory",
        "--db",
        db.to_str().unwrap(),
        "retro",
        "misses",
    ]);
    run_to(cli_misses, &mut misses_out, std::future::pending())
        .await
        .unwrap();
    assert!(
        String::from_utf8(misses_out)
            .unwrap()
            .contains("No candidate")
    );

    let mut usage_out = Vec::new();
    let cli_usage = Cli::parse_from([
        "jidoka-factory",
        "--db",
        db.to_str().unwrap(),
        "retro",
        "usage",
        "--json",
    ]);
    run_to(cli_usage, &mut usage_out, std::future::pending())
        .await
        .unwrap();
    assert!(
        String::from_utf8(usage_out)
            .unwrap()
            .contains("\"unknown\"")
    );

    drop(std::fs::remove_file(&db));
}
