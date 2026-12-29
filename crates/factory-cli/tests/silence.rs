//! A Worker that no Event shows working: the Factory notes what Events say of it and looks at every current Worker, opening a Failure of
//! silence for those that are silent. A Failure ends when the Worker is heard again or replaced.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use jidoka_domain::failure::{Resolution, Standing, Thing};
use jidoka_factory_cli::drive::Driver;
use jidoka_factory_cli::faults::{self, LINK_QUIET, SILENT};
use jidoka_factory_cli::layers::{Files, NoFiles};
use jidoka_factory_cli::service::Service;
use jidoka_factory_cli::silence::{LIMIT, LINK, Said, WAIT, heard, said_by, sweep};
use jidoka_factory_store::{
    Event, Failure, FailureId, Failures, Inbox, Key, MessageId, Messages, Store, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_protocol::client::jidoka_link::{Api, read_commands, report_events};
use jidoka_protocol::types as wire;

fn store() -> Arc<Sqlite> {
    let store = Arc::new(Sqlite::memory().unwrap());
    store
        .place(
            &Key {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1".to_owned()),
            1,
        )
        .unwrap();
    // The Project's Coordinator, with a request waiting for it: an idle one is not silent.
    store
        .place(
            &jidoka_factory_cli::coordinator::key_of("p"),
            WorkerId("c1".to_owned()),
            1,
        )
        .unwrap();
    store
        .send_request("p", jidoka_factory_store::Sender::Machine, "A question", 1)
        .unwrap();
    store
}

/// The Factory looks at `now`, the Outpost `o1` having called every so often since it last did: the link has been up.
fn look(store: &Sqlite, now: i64) {
    look_in(store, &NoFiles, now);
}

/// The same, the repositories being those of `files`.
fn look_in(store: &Sqlite, files: &dyn Files, now: i64) {
    let mut at = store
        .outpost_contact("o1")
        .unwrap()
        .map_or(now, |contact| contact.at);
    while at < now {
        at = (at + LINK / 2).min(now);
        store.touch_outpost("o1", at, LINK).unwrap();
    }
    store.touch_outpost("o1", now, LINK).unwrap();
    sweep(store, files, &["o1".to_owned()], now).unwrap();
}

/// The Factory looks at `now`, the Outpost `o1` having called only now, after a time out of reach.
fn look_after_an_outage(store: &Sqlite, now: i64) {
    store.touch_outpost("o1", now, LINK).unwrap();
    sweep(store, &NoFiles, &["o1".to_owned()], now).unwrap();
}

fn say(store: &Sqlite, worker: &str, said: Said, now: i64) {
    heard(
        store,
        &NoFiles,
        &serde_json::json!({"worker": worker}).to_string(),
        said,
        now,
    )
    .unwrap();
}

fn silent(store: &Sqlite, open: bool) -> Vec<Failure> {
    store
        .failures(Some(SILENT), open, FailureId(0), 100)
        .unwrap()
        .into_iter()
        .map(|(_, failure)| failure)
        .collect()
}

fn names(failures: &[Failure]) -> Vec<&str> {
    failures
        .iter()
        .map(|failure| failure.subject.name.as_str())
        .collect()
}

fn claimed_for_preparation(
    store: &Sqlite,
    worker: &WorkerId,
) -> (Key, jidoka_factory_store::CommandId) {
    use jidoka_factory_store::{Advertisement, Fleet as _, GLOBAL, RoleSetting};
    store
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                silent_after: Some(1),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    assert!(
        store
            .advertise(
                "o1",
                &Advertisement {
                    revision: Some(0),
                    explicit_program: true,
                    hosts: Some(vec![("original".to_owned(), 1, None)]),
                    ..Advertisement::default()
                }
            )
            .unwrap()
    );
    let key = Key {
        issue: "i1".to_owned(),
        role: "developer".to_owned(),
    };
    let command = store.place(&key, worker.clone(), 1).unwrap();
    store.bind(worker, "o1", "original").unwrap();
    assert!(
        store
            .claim("o1", command, 2)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    (key, command)
}

#[test]
fn a_long_preparation_and_an_unresolved_timeout_are_not_agent_silence() {
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_cli::silence::{DEFAULT_SILENCE_GRACE_MS, respond_to_silent};
    use jidoka_factory_store::Preparation;

    let dir = std::env::temp_dir().join(format!("jidoka-preparation-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("factory.db");
    let store = Sqlite::open(&path).unwrap();
    let worker = WorkerId("w1".to_owned());
    let (key, command) = claimed_for_preparation(&store, &worker);
    look(&store, 3);
    look(&store, 90_000);
    assert_eq!(silent(&store, true).len(), 0);
    let start = Preparation {
        worker: &worker,
        command,
        attempt: "fa",
        revision: 0,
        agent: "",
        action: Action::Begin,
    };
    let deadline = store
        .prepare_worker("o1", &start, &|| 90_001)
        .unwrap()
        .unwrap()
        .deadline;
    look(&store, deadline - 2);
    assert_eq!(silent(&store, true).len(), 0);
    let authorize = Preparation {
        action: Action::Authorize,
        ..start
    };
    assert!(
        store
            .prepare_worker("o1", &authorize, &|| deadline - 1)
            .unwrap()
            .is_some()
    );
    drop(store);

    let store = Sqlite::open(&path).unwrap();
    let late = deadline + LIMIT + DEFAULT_SILENCE_GRACE_MS;
    look(&store, late);
    look(&store, late + 1);
    assert_eq!(
        store
            .events(0, 100)
            .unwrap()
            .iter()
            .filter(|e| e.kind == "preparation_timed_out")
            .count(),
        1
    );
    assert_eq!(
        store
            .failures(None, false, FailureId(0), 100)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        respond_to_silent(&store, &mut BTreeMap::new(), 2, 0, late + 2).unwrap(),
        0
    );
    assert_eq!(store.worker_standing(&worker).unwrap(), Some((key, true)));
    assert_eq!(
        store
            .prepare_worker("o1", &authorize, &|| late + 3)
            .unwrap(),
        None
    );
    assert!(
        store
            .prepare_worker(
                "o1",
                &Preparation {
                    action: Action::Started,
                    ..start
                },
                &|| late + 4
            )
            .unwrap()
            .is_some()
    );
    look(&store, late + 4 + 60_000);
    assert_eq!(silent(&store, true).len(), 0);
    look(&store, late + 4 + 60_001);
    assert_eq!(names(&silent(&store, true)), ["w1"]);
    drop(store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_claimed_worker_waits_without_a_silence_alert_until_its_named_host_returns() {
    use jidoka_auth::{Account, ProjectId};
    use jidoka_factory_store::{Fleet as _, ForgeSsh, People as _, ProjectRow, Registry as _};

    let store = store();
    store
        .set_project_with_ssh(
            &ProjectRow {
                id: "p".to_owned(),
                forge: "forgejo".to_owned(),
                url: "https://forge.example".to_owned(),
                repo: "owner/p".to_owned(),
                close_on_completion: true,
                token_last_four: String::new(),
            },
            None,
            Some(&ForgeSsh {
                url: "ssh://git@forge.example/owner/p.git".to_owned(),
                host_keys: vec!["confirmed key fixture".to_owned()],
            }),
        )
        .unwrap();
    let admins = [("forgejo".to_owned(), "owner".to_owned())];
    store
        .change_directory(&admins, 2, "register a Project Outpost", &mut |directory| {
            let owner = directory.forge_sign_in(
                &Account {
                    forge: "forgejo".to_owned(),
                    id: "owner".to_owned(),
                    username: "owner".to_owned(),
                },
                2,
            )?;
            directory.adopt(owner, &ProjectId("p".to_owned()))?;
            directory.register_outpost(owner, "o1")
        })
        .unwrap();
    let hosts = [("original".to_owned(), 1)];
    store.set_hosts("o1", &hosts).unwrap();
    let command = store
        .commands_after(0, 10)
        .unwrap()
        .into_iter()
        .find(|command| command.worker.0 == "w1")
        .unwrap();
    assert!(
        store
            .claim("o1", command.id, 3)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );

    look(&store, 1_000);
    store.set_hosts("o1", &[]).unwrap();
    let returned_at = 1_000 + 2 * LIMIT;
    look(&store, returned_at);
    assert!(!names(&silent(&store, true)).contains(&"w1"));
    store.set_hosts("o1", &hosts).unwrap();
    look(&store, returned_at + 1);
    assert!(!names(&silent(&store, true)).contains(&"w1"));
    look(&store, returned_at + LIMIT + 1);
    assert!(names(&silent(&store, true)).contains(&"w1"));
}

#[test]
fn a_worker_unheard_for_longer_than_its_limit_has_a_failure_that_ends_when_it_is_heard() {
    let store = store();
    // The Factory first looks at 1000: the time of a Worker it has heard nothing of starts then.
    look(&store, 1000);
    look(&store, 1000 + LIMIT);
    assert_eq!(silent(&store, true), []);
    look(&store, 1000 + LIMIT + 1);
    let open = silent(&store, true);
    assert_eq!(names(&open), ["c1", "w1"]);
    assert_eq!(open[0].subject.thing, Thing::Coordinator);
    assert_eq!(open[1].subject.thing, Thing::Worker);

    // Looking again at the same silence is the same Failure.
    look(&store, 1000 + LIMIT + 60_000);
    assert_eq!(silent(&store, true).len(), 2);
    assert_eq!(
        store
            .failures(Some(SILENT), false, FailureId(0), 100)
            .unwrap()
            .len(),
        2
    );

    // An Event of the Worker: its Failure is over at the next look, and it is silent again only a limit after it was heard.
    let spoke = 1000 + LIMIT + 120_000;
    say(&store, "w1", Said::Working, spoke);
    look(&store, spoke + 1);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    assert!(
        store
            .failures(Some(SILENT), false, FailureId(0), 100)
            .unwrap()
            .iter()
            .any(|(_, failure)| failure.subject.name == "w1"
                && failure.standing == Standing::Resolved(Resolution::Cleared))
    );
    look(&store, spoke + LIMIT);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    look(&store, spoke + LIMIT + 1);
    assert_eq!(names(&silent(&store, true)), ["c1", "w1"]);
}

#[test]
fn a_worker_that_waits_has_a_failure_of_its_own_or_is_done_has_no_new_failure_and_none_ends_by_it()
{
    let store = store();
    look(&store, 0);
    // w1 asked at 10: it is not silent until the wait is over, whatever the limit says.
    say(&store, "w1", Said::Asked, 10);
    look(&store, 11 + LIMIT);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    look(&store, 10 + WAIT);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    look(&store, 10 + WAIT + 1);
    assert_eq!(names(&silent(&store, true)), ["c1", "w1"]);
    // Its Failure is not ended by waiting again, but by being heard.
    say(&store, "w1", Said::Asked, 10 + WAIT + 2);
    look(&store, 10 + WAIT + 3);
    assert_eq!(names(&silent(&store, true)), ["c1"]);

    // A Worker whose done was accepted is no longer watched for silence.
    let store = self::store();
    look(&store, 0);
    store
        .hear(&WorkerId("w1".to_owned()), 5, Some(i64::MAX))
        .unwrap();
    look(&store, 10 * LIMIT);
    assert_eq!(names(&silent(&store, true)), ["c1"]);

    // A Worker whose Agent could not be started has said so: its silence is not a second Failure.
    let store = self::store();
    faults::start_failed(&*store, r#"{"worker": "w1", "reason": "no such program"}"#).unwrap();
    look(&store, 0);
    look(&store, LIMIT + 1);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
}

#[test]
fn a_quiet_link_opens_no_failure_and_ends_none_and_time_out_of_reach_is_not_held_against_a_worker()
{
    // The link has never been up, or there is no Outpost to be up: no Worker is silent.
    let store = store();
    sweep(&*store, &NoFiles, &["o1".to_owned()], 0).unwrap();
    sweep(&*store, &NoFiles, &["o1".to_owned()], 5 * LIMIT).unwrap();
    sweep(&*store, &NoFiles, &[], 5 * LIMIT).unwrap();
    assert_eq!(silent(&store, true), []);

    // The Failures that are open stay open when the link goes quiet: the Worker was not heard, and only hearing it ends one.
    let store = self::store();
    look(&store, 0);
    look(&store, LIMIT + 1);
    assert_eq!(silent(&store, true).len(), 2);
    sweep(&*store, &NoFiles, &["o1".to_owned()], LIMIT + 1 + LINK + 1).unwrap();
    assert_eq!(silent(&store, true).len(), 2);

    // After a time out of reach, every Worker is timed from when the link came back, since what it said meanwhile is on its way.
    let store = self::store();
    look(&store, 0);
    let back = 3 * LIMIT;
    look_after_an_outage(&store, back);
    look(&store, back + LIMIT);
    assert_eq!(silent(&store, true), []);
    look(&store, back + LIMIT + 1);
    assert_eq!(silent(&store, true).len(), 2);
}

#[test]
fn a_replaced_worker_has_no_failure_and_its_replacement_a_clock_of_its_own() {
    let store = store();
    look(&store, 0);
    look(&store, LIMIT + 1);
    assert_eq!(names(&silent(&store, true)), ["c1", "w1"]);
    store
        .supersede(
            &Key {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1-again".to_owned()),
            2,
        )
        .unwrap();
    // The Driver does this before it looks: the Failure of a Worker that was replaced is over.
    faults::sweep_replaced(&*store).unwrap();
    look(&store, LIMIT + 2);
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    assert!(
        store
            .failures(Some(SILENT), false, FailureId(0), 100)
            .unwrap()
            .iter()
            .any(|(_, failure)| failure.subject.name == "w1"
                && failure.standing == Standing::Resolved(Resolution::Replaced))
    );
    look(&store, LIMIT + 3 + LIMIT);
    assert_eq!(names(&silent(&store, true)), ["c1", "w1-again"]);
}

#[test]
fn the_people_and_the_coordinator_are_told_of_a_silent_worker_and_the_coordinators_failure_only_the_people()
 {
    let store = store();
    look(&store, 0);
    look(&store, LIMIT + 1);
    let told = |inbox: &Inbox| -> Vec<String> {
        store
            .inbox(Some("p"), inbox, false, MessageId(0), 100)
            .unwrap()
            .into_iter()
            .map(|(_, message)| message.body)
            .collect()
    };
    assert!(told(&Inbox::Human).iter().any(|body| body.contains("w1")));
    assert!(told(&Inbox::Human).iter().any(|body| body.contains("c1")));
    assert!(
        told(&Inbox::Coordinator)
            .iter()
            .any(|body| body.contains("w1"))
    );
    assert!(
        !told(&Inbox::Coordinator)
            .iter()
            .any(|body| body.contains("c1"))
    );
}

#[test]
fn which_events_show_a_worker_working_and_which_name_no_current_worker() {
    assert_eq!(said_by("worker_started"), Some(Said::Working));
    assert_eq!(said_by("worker_status"), Some(Said::Working));
    assert_eq!(said_by("agent_asked"), Some(Said::Asked));
    assert_eq!(said_by("agent_done"), Some(Said::Working));
    assert_eq!(said_by("worker_exited"), None);
    let store = store();
    for body in [
        r#"{"worker": "ghost"}"#,
        "not json",
        "[]",
        r#"{"state": "working"}"#,
    ] {
        heard(&*store, &NoFiles, body, Said::Working, 5).unwrap();
    }
    assert!(
        store
            .current_workers()
            .unwrap()
            .iter()
            .all(|one| one.heard.is_none())
    );
}

fn status(seq: i64, worker: &str) -> wire::Event {
    wire::Event {
        seq: wire::Cursor(seq),
        at: "2026-11-22T00:00:00Z".to_owned(),
        body: wire::EventBody::WorkerStatus(wire::WorkerStatus {
            kind: "worker_status".to_owned(),
            worker: wire::WorkerId(worker.to_owned()),
            state: "working".to_owned(),
            message: String::new(),
        }),
    }
}

#[tokio::test]
async fn a_worker_is_heard_when_its_event_arrives_and_the_driver_ends_the_failure_it_had() {
    let store = store();
    let service = Service::new(Arc::clone(&store), "o1".to_owned());
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    // Every Worker was last heard at the beginning of time, and the Outpost has just called: they are silent.
    store.hear(&WorkerId("w1".to_owned()), 1, None).unwrap();
    store.hear(&WorkerId("c1".to_owned()), 1, None).unwrap();
    // The Outpost has been calling for a long while.
    let now = jidoka_factory_cli::clock::now_ms();
    store
        .touch_outpost("o1", now - 2 * LIMIT, i64::MAX)
        .unwrap();
    store.touch_outpost("o1", now - 1, i64::MAX).unwrap();
    service
        .read_commands(read_commands::Request {
            after: Some("0".to_owned()),
            limit: None,
        })
        .await
        .unwrap();
    assert!(store.outpost_contact("o1").unwrap().is_some());
    let (_, failure) = driver.pass();
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(names(&silent(&store, true)), ["c1", "w1"]);

    // The Event is noted when the Outpost reports it, before the Driver looks at it; one that names no Worker changes nothing.
    service
        .report_events(report_events::Request {
            body: wire::EventBatch {
                events: vec![status(1, "w1"), status(2, "ghost")],
            },
        })
        .await
        .unwrap();
    let (_, failure) = driver.pass();
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(names(&silent(&store, true)), ["c1"]);
    let current = store.current_workers().unwrap();
    assert!(
        current
            .iter()
            .find(|one| one.worker.0 == "w1")
            .unwrap()
            .heard
            .is_some_and(|at| at > 1)
    );
    assert_eq!(
        current
            .iter()
            .find(|one| one.worker.0 == "c1")
            .unwrap()
            .heard,
        Some(1)
    );
}

/// A store in a file, which another connection can break as a failing disk would.
fn broken_store() -> (Arc<Sqlite>, rusqlite::Connection) {
    static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let path = std::env::temp_dir().join(format!(
        "jidoka-silence-{}-{}-{}.db",
        std::process::id(),
        jidoka_factory_cli::clock::now_ms(),
        COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let store = Arc::new(Sqlite::open(&path).unwrap());
    store
        .place(
            &Key {
                issue: "p#1".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1".to_owned()),
            1,
        )
        .unwrap();
    (store, rusqlite::Connection::open(&path).unwrap())
}

fn event(seq: u64, kind: &str, body: &str) -> Event {
    Event {
        seq,
        at: 1,
        kind: kind.to_owned(),
        body: body.to_owned(),
    }
}

#[test]
fn a_store_that_fails_stops_the_pass_at_the_event_that_needed_it() {
    use jidoka_factory_store::Fleet as _;
    // A question that cannot be put to the Coordinator stops the pass, and the Event is looked at again.
    let (store, other) = broken_store();
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    other.execute_batch("DROP TABLE messages").unwrap();
    store
        .accept_events(
            "o1",
            &[event(
                1,
                "agent_asked",
                r#"{"worker": "w1", "question": "Which?"}"#,
            )],
        )
        .unwrap();
    assert!(driver.pass().1.is_some());
    assert_eq!(store.driven("o1").unwrap(), 0);

    // Reading the Course of a Worker that is done fails: the pass stops there too.
    let (store, other) = broken_store();
    store.set_hosts("o1", &[("host".to_owned(), 1)]).unwrap();
    store
        .bind(&WorkerId("w1".to_owned()), "o1", "host")
        .unwrap();
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    other.execute_batch("DROP TABLE courses").unwrap();
    store
        .accept_events(
            "o1",
            &[event(
                1,
                "agent_done",
                r#"{"worker": "w1", "outcome": "x"}"#,
            )],
        )
        .unwrap();
    assert!(driver.pass().1.is_some());
    assert_eq!(store.driven("o1").unwrap(), 0);

    // A store that cannot say who is current fails the look, after the Events were driven.
    let (store, other) = broken_store();
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    other.execute_batch("DROP TABLE worker_heard").unwrap();
    store
        .accept_events("o1", &[event(1, "worker_stopped", r#"{"worker": "w1"}"#)])
        .unwrap();
    assert!(driver.pass().1.is_some());
    assert_eq!(store.driven("o1").unwrap(), 1, "the Event was driven");
}

fn link_failures(store: &Sqlite, open: bool) -> Vec<Failure> {
    store
        .failures(Some(LINK_QUIET), open, FailureId(0), 100)
        .unwrap()
        .into_iter()
        .map(|(_, failure)| failure)
        .collect()
}

#[test]
fn an_outpost_that_has_not_called_is_a_failure_of_its_own_until_it_calls_again() {
    // An Outpost that never called, with no Worker for it to start, may not be up yet.
    let empty = Arc::new(Sqlite::memory().unwrap());
    sweep(&*empty, &NoFiles, &["o1".to_owned()], 5 * LIMIT).unwrap();
    assert_eq!(link_failures(&empty, true), []);

    // With Workers waiting for it, it is a Failure of the Outpost, told to its own Inbox and to the Coordinator of the Project, and once.
    let store = store();
    let outposts = ["o1".to_owned()];
    for at in [0, 1000, 2000] {
        sweep(&*store, &NoFiles, &outposts, at).unwrap();
    }
    let open = link_failures(&store, true);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].subject.thing, Thing::Outpost);
    assert_eq!(open[0].subject.name, "o1");
    assert_eq!(
        open[0].events, 1,
        "looking again at the same silence reports nothing"
    );
    let told = |inbox: &Inbox, project: Option<&str>| -> usize {
        store
            .inbox(project, inbox, false, MessageId(0), 100)
            .unwrap()
            .iter()
            .filter(|(_, message)| message.kind == jidoka_factory_store::Kind::Alert)
            .count()
    };
    assert_eq!(told(&Inbox::Outpost("o1".to_owned()), None), 1);
    assert_eq!(told(&Inbox::Coordinator, Some("p")), 1);
    // The Workers it should be running are not silent meanwhile.
    assert_eq!(silent(&store, true), []);

    // It calls: the Failure is over, and a later silence of the link is another.
    store.touch_outpost("o1", 3000, LINK).unwrap();
    sweep(&*store, &NoFiles, &outposts, 3000).unwrap();
    assert_eq!(link_failures(&store, true), []);
    let ended = link_failures(&store, false);
    assert_eq!(ended.len(), 1);
    assert_eq!(ended[0].standing, Standing::Resolved(Resolution::Cleared));
    sweep(&*store, &NoFiles, &outposts, 3000 + LINK).unwrap();
    assert_eq!(link_failures(&store, true), []);
    sweep(&*store, &NoFiles, &outposts, 3000 + LINK + 1).unwrap();
    assert_eq!(link_failures(&store, true).len(), 1);
    assert_eq!(link_failures(&store, false).len(), 2);
}

#[test]
fn a_role_says_how_long_its_workers_may_be_silent_and_how_long_they_wait() {
    use jidoka_factory_store::{GLOBAL, RoleSetting};

    let store = store();
    store
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                silent_after: Some(5),
                wait: Some(10),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    let minute = 60_000;
    look(&store, 0);
    // w1 is a developer, and is silent after five minutes; c1, the Coordinator, after the Factory's thirty.
    look(&store, 5 * minute);
    assert_eq!(silent(&store, true), []);
    look(&store, 5 * minute + 1);
    assert_eq!(names(&silent(&store, true)), ["w1"]);
    look(&store, LIMIT + 1);
    // Opened in turn: w1 five minutes in, c1 at thirty.
    assert_eq!(names(&silent(&store, true)), ["w1", "c1"]);

    // It waits as long as its Role says for the answer to what it asked, and no longer.
    let store = self::store();
    store
        .set_role_setting(
            GLOBAL,
            "developer",
            &RoleSetting {
                silent_after: Some(5),
                wait: Some(10),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    look(&store, 0);
    say(&store, "w1", Said::Asked, minute);
    let current = store.current_workers().unwrap();
    let one = current.iter().find(|one| one.worker.0 == "w1").unwrap();
    assert_eq!(one.waiting_until, Some(11 * minute));
    look(&store, 11 * minute);
    assert_eq!(silent(&store, true), []);
    look(&store, 11 * minute + 1);
    assert_eq!(names(&silent(&store, true)), ["w1"]);
}

/// The repository of the Project `p`, which has the file of its Roles' configuration, or has not, or cannot be read.
struct Repo(std::sync::Mutex<Result<Option<String>, String>>);

impl Repo {
    fn says(text: &str) -> Self {
        Self(std::sync::Mutex::new(Ok(Some(text.to_owned()))))
    }
}

impl Files for Repo {
    fn read(&self, project: &str, path: &str) -> Result<Option<String>, String> {
        if project == "p" && path == jidoka_factory_cli::layers::ROLES_FILE {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        } else {
            Ok(None)
        }
    }
}

#[test]
fn the_limits_a_projects_repository_says_count_and_what_cannot_be_read_does_not_stop_the_look() {
    let minute = 60_000;
    let repo = Repo::says("[developer]\nsilent_after = 5\nwait = 10");

    let store = store();
    look_in(&store, &repo, 0);
    look_in(&store, &repo, 5 * minute);
    assert_eq!(silent(&store, true), []);
    look_in(&store, &repo, 5 * minute + 1);
    assert_eq!(names(&silent(&store, true)), ["w1"]);

    // It waits as long as the repository says for the answer to what it asked.
    let store = self::store();
    look_in(&store, &repo, 0);
    heard(
        &*store,
        &repo,
        &serde_json::json!({"worker": "w1"}).to_string(),
        Said::Asked,
        minute,
    )
    .unwrap();
    let current = store.current_workers().unwrap();
    let one = current.iter().find(|one| one.worker.0 == "w1").unwrap();
    assert_eq!(one.waiting_until, Some(11 * minute));

    // The repository cannot be read: the look goes on with the limits of the database and the code, and is not stopped.
    let store = self::store();
    *repo.0.lock().unwrap() = Err("the Forge did not answer".to_owned());
    look_in(&store, &repo, 0);
    look_in(&store, &repo, LIMIT);
    assert_eq!(silent(&store, true), []);
    look_in(&store, &repo, LIMIT + 1);
    let failures = silent(&store, true);
    let mut opened = names(&failures);
    opened.sort_unstable();
    assert_eq!(opened, ["c1", "w1"]);
    // What is heard while it cannot be read waits as long as the database and the code say.
    heard(
        &*store,
        &repo,
        &serde_json::json!({"worker": "w1"}).to_string(),
        Said::Asked,
        LIMIT + 2,
    )
    .unwrap();
    let current = store.current_workers().unwrap();
    let one = current.iter().find(|one| one.worker.0 == "w1").unwrap();
    assert_eq!(one.waiting_until, Some(LIMIT + 2 + WAIT));
}

#[test]
fn a_quiet_outpost_suppresses_the_silence_of_its_own_workers_and_of_those_bound_to_none_and_no_others()
 {
    use jidoka_factory_store::Fleet;
    let store = store();
    store
        .place(
            &Key {
                issue: "p#2".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w3".to_owned()),
            1,
        )
        .unwrap();
    for outpost in ["o1", "o2"] {
        store.set_hosts(outpost, &[("a".to_owned(), 3)]).unwrap();
    }
    store.bind(&WorkerId("w1".to_owned()), "o1", "a").unwrap();
    store.bind(&WorkerId("c1".to_owned()), "o2", "a").unwrap();
    let outposts = ["o1".to_owned(), "o2".to_owned()];

    // The first look times every Worker from then. Then o1 calls as one that is up does, and o2 never does.
    let mut at = 0;
    sweep(&*store, &NoFiles, &outposts, at).unwrap();
    while at < LIMIT + LINK {
        at += LINK / 2;
        store.touch_outpost("o1", at, LINK).unwrap();
    }
    sweep(&*store, &NoFiles, &outposts, at).unwrap();
    // Only the Worker of the Outpost that is up is silent: that of o2 is its Outpost's to answer for, and so is the one bound to none, since
    // any Outpost could be the one that runs it.
    assert_eq!(names(&silent(&store, true)), ["w1"]);

    // A Worker bound to an Outpost that is not registered has a link that is quiet.
    store.set_hosts("gone", &[("a".to_owned(), 1)]).unwrap();
    store.bind(&WorkerId("w3".to_owned()), "gone", "a").unwrap();
    sweep(&*store, &NoFiles, &outposts, at).unwrap();
    assert_eq!(names(&silent(&store, true)), ["w1"]);
}

#[test]
fn silence_response_restarts_up_to_limit() {
    use jidoka_factory_cli::silence::{
        DEFAULT_SILENCE_GRACE_MS, DEFAULT_SILENCE_RESTARTS, respond_to_silent,
    };

    let store = store();
    let mut seen = BTreeMap::new();
    // Initial look starts silence timers at t = 1; keep c1 heard so only w1 goes silent.
    look(&store, 1);
    store
        .hear(&WorkerId("c1".to_owned()), LIMIT * 10, None)
        .unwrap();
    // Silence opens Failure on w1; within grace period it is not yet restarted.
    look(&store, LIMIT + 2);
    assert_eq!(
        respond_to_silent(
            &*store,
            &mut seen,
            DEFAULT_SILENCE_RESTARTS,
            DEFAULT_SILENCE_GRACE_MS,
            LIMIT + 3,
        )
        .unwrap(),
        0
    );
    // After grace period -> restarts to w1-r1.
    assert_eq!(
        respond_to_silent(
            &*store,
            &mut seen,
            DEFAULT_SILENCE_RESTARTS,
            DEFAULT_SILENCE_GRACE_MS,
            LIMIT + 3 + DEFAULT_SILENCE_GRACE_MS,
        )
        .unwrap(),
        1
    );
    let cur = store.current_workers().unwrap();
    assert!(cur.iter().any(|w| w.worker.0 == "w1-r1"));

    // Second silence -> first look starts w1-r1's timer, second look past LIMIT opens SILENT -> restarts to w1-r2.
    look(&store, LIMIT * 2);
    look(&store, LIMIT * 3 + 2);
    assert_eq!(
        respond_to_silent(
            &*store,
            &mut seen,
            DEFAULT_SILENCE_RESTARTS,
            0,
            LIMIT * 3 + 3
        )
        .unwrap(),
        1
    );
    let cur = store.current_workers().unwrap();
    assert!(cur.iter().any(|w| w.worker.0 == "w1-r2"));

    // Third silence -> at limit (2), leaves SILENT Failure open without restarting again.
    look(&store, LIMIT * 4);
    look(&store, LIMIT * 5 + 2);
    assert_eq!(
        respond_to_silent(
            &*store,
            &mut seen,
            DEFAULT_SILENCE_RESTARTS,
            0,
            LIMIT * 5 + 3
        )
        .unwrap(),
        0
    );
}

#[test]
fn coordinator_restarts_on_exit_and_surfaces_alerts() {
    use jidoka_factory_cli::coordinator;

    let store = store();
    look(&store, 1);
    look(&store, LIMIT + 2);
    // Coordinator Inbox surfaces unhidden Failure Alerts alongside DecisionRequests.
    let inbox = coordinator::requests(&*store, "p", MessageId(0), 20).unwrap();
    assert!(
        inbox
            .iter()
            .any(|(_, m)| m.kind == jidoka_domain::message::Kind::Alert),
        "expected Failure Alert in Coordinator Inbox"
    );

    // Coordinator and active Step Workers restart automatically when their Agent exits via
    // Driver::pass; unknown and malformed worker_exited Events are ignored.
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]);
    store
        .accept_events(
            "o1",
            &[
                Event {
                    seq: 1,
                    at: LIMIT * 6,
                    kind: "worker_exited".to_owned(),
                    body: serde_json::json!({"worker": "c1", "status": 1}).to_string(),
                },
                Event {
                    seq: 2,
                    at: LIMIT * 6 + 1,
                    kind: "worker_exited".to_owned(),
                    body: serde_json::json!({"worker": "w1", "status": 1}).to_string(),
                },
                Event {
                    seq: 3,
                    at: LIMIT * 6 + 2,
                    kind: "worker_exited".to_owned(),
                    body: serde_json::json!({"worker": "ghost", "status": 1}).to_string(),
                },
                Event {
                    seq: 4,
                    at: LIMIT * 6 + 3,
                    kind: "worker_exited".to_owned(),
                    body: "not-json".to_owned(),
                },
            ],
        )
        .unwrap();
    let _ = driver.pass();
    let cur_after = store.current_workers().unwrap();
    assert!(
        cur_after
            .iter()
            .any(|w| w.key == coordinator::key_of("p") && w.worker.0 == "c1-r1"),
        "expected Coordinator to be superseded to c1-r1 after worker_exited"
    );
    assert!(
        cur_after
            .iter()
            .any(|w| w.key.issue == "p#1" && w.worker.0 == "w1-r1"),
        "expected active Step Worker to be superseded to w1-r1 after worker_exited"
    );
    // Refusal (e.g. colliding WorkerId) returns Ok(false) without wedging Driver::drive.
    store
        .place(
            &Key {
                issue: "p#99".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("c1-r2".to_owned()),
            LIMIT * 7,
        )
        .unwrap();
    assert!(
        !coordinator::restart_on_exit(&*store, &WorkerId("c1-r1".to_owned()), LIMIT * 7 + 1)
            .unwrap()
    );
    // Repeated exits on a fresh project cap at MAX_COORDINATOR_RESTARTS without stalling.
    store
        .place(&coordinator::key_of("q"), WorkerId("cq".to_owned()), 1)
        .unwrap();
    for i in 0..=coordinator::MAX_COORDINATOR_RESTARTS {
        let cur_name = if i == 0 {
            "cq".to_owned()
        } else {
            format!("cq-r{i}")
        };
        let expected = i < coordinator::MAX_COORDINATOR_RESTARTS;
        assert_eq!(
            coordinator::restart_on_exit(&*store, &WorkerId(cur_name), LIMIT * 8 + i64::from(i))
                .unwrap(),
            expected
        );
    }
}

#[test]
fn step_worker_restarts_on_unexpected_exit() {
    use jidoka_factory_cli::silence::{DEFAULT_SILENCE_RESTARTS, restart_on_exit};

    let store = store();
    // Open a SILENT Failure on w1 so exit-restart proves it resolves SILENT as Replaced.
    look(&store, 1);
    look(&store, LIMIT + 2);
    assert!(names(&silent(&store, true)).contains(&"w1"));

    // Coordinator, unknown, and superseded Workers return Ok(false).
    assert!(
        !restart_on_exit(
            &*store,
            &WorkerId("c1".to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            LIMIT + 3
        )
        .unwrap()
    );
    assert!(
        !restart_on_exit(
            &*store,
            &WorkerId("ghost".to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            LIMIT + 3
        )
        .unwrap()
    );

    // Active Step Worker w1 restarts to w1-r1 and resolves its open SILENT Failure as Replaced.
    assert!(
        restart_on_exit(
            &*store,
            &WorkerId("w1".to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            LIMIT + 4
        )
        .unwrap()
    );
    assert!(
        !restart_on_exit(
            &*store,
            &WorkerId("w1".to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            LIMIT + 5
        )
        .unwrap()
    );
    assert!(!names(&silent(&store, true)).contains(&"w1"));
    assert!(silent(&store, false).iter().any(|f| {
        f.subject.name == "w1" && f.standing == Standing::Resolved(Resolution::Replaced)
    }));

    // Colliding replacement WorkerId returns Ok(false) without erroring.
    store
        .place(
            &Key {
                issue: "p#99".to_owned(),
                role: "developer".to_owned(),
            },
            WorkerId("w1-r2".to_owned()),
            LIMIT + 6,
        )
        .unwrap();
    assert!(
        !restart_on_exit(
            &*store,
            &WorkerId("w1-r1".to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            LIMIT + 7
        )
        .unwrap()
    );
}

#[test]
fn step_worker_exit_respects_done_course_state_and_cap() {
    use jidoka_domain::pipeline::{State, StepName, dev};
    use jidoka_factory_cli::silence::{DEFAULT_SILENCE_RESTARTS, restart_on_exit};
    use jidoka_factory_store::{Advance, CourseRow};

    let store = store();
    let save_course = |issue: &str, state: State, at: i64| {
        store
            .advance(
                "o1",
                0,
                Some(&Advance {
                    issue: issue.to_owned(),
                    course: CourseRow {
                        legacy: false,
                        pipeline: "dev".to_owned(),
                        definition: dev(),
                        state,
                        visits: Vec::new(),
                    },
                    next: None,
                    close: false,
                    decision: None,
                }),
                at,
            )
            .unwrap();
    };
    let place = |issue: &str, role: &str, worker: &str, at: i64| {
        store
            .place(
                &Key {
                    issue: issue.to_owned(),
                    role: role.to_owned(),
                },
                WorkerId(worker.to_owned()),
                at,
            )
            .unwrap();
    };
    let try_restart = |worker: &str, at: i64| {
        restart_on_exit(
            &*store,
            &WorkerId(worker.to_owned()),
            DEFAULT_SILENCE_RESTARTS,
            at,
        )
        .unwrap()
    };

    // A Worker whose done was accepted does not restart.
    place("p#2", "developer", "wd", LIMIT + 8);
    store
        .hear(&WorkerId("wd".to_owned()), LIMIT + 9, Some(i64::MAX))
        .unwrap();
    assert!(!try_restart("wd", LIMIT + 10));

    // Step Worker on a Completed Course does NOT restart.
    place("p#3", "merger", "wm", LIMIT + 11);
    save_course("p#3", State::Completed, LIMIT + 11);
    assert!(!try_restart("wm", LIMIT + 12));

    // Earlier-Step Worker does NOT restart after the Course moved to a later Step.
    place("p#5", "developer", "w-prev", LIMIT + 13);
    save_course("p#5", State::At(StepName("review".to_owned())), LIMIT + 13);
    assert!(!try_restart("w-prev", LIMIT + 14));

    // Step Worker does NOT restart while its Course is Deciding an optional Step.
    place("p#6", "developer", "w-dec", LIMIT + 15);
    save_course(
        "p#6",
        State::Deciding(StepName("review".to_owned())),
        LIMIT + 15,
    );
    assert!(!try_restart("w-dec", LIMIT + 16));

    // Repeated exits on an active Step Worker cap at DEFAULT_SILENCE_RESTARTS.
    place("p#4", "developer", "wc", LIMIT + 17);
    save_course("p#4", State::At(StepName("develop".to_owned())), LIMIT + 17);
    for i in 0..=DEFAULT_SILENCE_RESTARTS {
        let cur_name = if i == 0 {
            "wc".to_owned()
        } else {
            format!("wc-r{i}")
        };
        assert_eq!(
            try_restart(&cur_name, LIMIT + 18 + i64::from(i)),
            i < DEFAULT_SILENCE_RESTARTS
        );
    }
}
