//! Integration tests for `wrq` Evidence verification, `Thing::Wrq` Failures, `Reply` refusals,
//! `HttpWrqClient`, and `wrq_started`/`wrq_finished` silence exemption.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use jidoka_domain::evidence::WrqJobRecord;
use jidoka_domain::failure::Thing;
use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, State, Step, StepName};
use jidoka_factory_cli::drive::Driver;
use jidoka_factory_cli::layers::{Files, NoFiles};
use jidoka_factory_cli::wrq::{
    BranchTrees, HttpWrqClient, NoBranchTrees, NoWrq, WrqClient, WrqError,
};
use jidoka_factory_store::{
    Advance, CourseRow, Event, Failures, Fleet, Inbox, MessageId, Messages, Store, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;

struct EvidenceFiles(&'static str);
impl Files for EvidenceFiles {
    fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
        Ok((path == ".jidoka/pipelines.toml").then(|| self.0.to_owned()))
    }
}

struct StubTrees(Mutex<Result<Option<String>, String>>);
impl BranchTrees for StubTrees {
    fn head_tree(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

struct StubWrq(Mutex<BTreeMap<String, Result<WrqJobRecord, WrqError>>>);
impl WrqClient for StubWrq {
    fn name(&self) -> &'static str {
        "wrq-test"
    }
    fn get_job(&self, job_id: &str) -> Result<WrqJobRecord, WrqError> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(job_id)
            .cloned()
            .unwrap_or_else(|| Err(WrqError::NotFound(format!("missing {job_id}"))))
    }
}

const EVIDENCE_TOML: &str = r#"
[[dev.steps]]
name = "develop"
role = "developer"
[dev.steps.evidence]
source = "wrq"
jobs = ["gate"]
"#;

#[test]
fn worker_evidence_lookup_does_not_require_valid_evidence_on_other_steps() {
    use jidoka_factory_cli::pipelines::step_evidence;

    for malformed in [
        "dev = false",
        "[dev]",
        "[dev]\nsteps = {}",
        "[dev]\nsteps = []",
        "[dev]\nsteps = ['develop']",
        "[[dev.steps]]\nname = 1\nevidence = { jobs = ['gate'] }",
        "[[dev.steps]]\nname = 'develop'\n[[dev.steps]]\nname = 'develop'\nevidence = { jobs = ['gate'] }",
        "[[dev.steps]]\nname = 'develop'\nevidence = false",
    ] {
        assert!(
            step_evidence(&EvidenceFiles(malformed), "p#1", "dev", "develop").is_err(),
            "{malformed}"
        );
    }

    assert!(matches!(
        step_evidence(&NoFiles, "p#1", "dev", "develop"),
        Ok(None)
    ));
    for absent in [
        "other = false",
        "other = false\n[[dev.steps]]\nname = 'develop'",
        "[[dev.steps]]\nname = 'review'\nevidence = false\n[[dev.steps]]\nname = 'develop'",
    ] {
        assert!(
            matches!(
                step_evidence(&EvidenceFiles(absent), "p#1", "dev", "develop"),
                Ok(None)
            ),
            "{absent}"
        );
    }
    assert!(matches!(
        step_evidence(
            &EvidenceFiles(concat!(
                "[[dev.steps]]\nname = 'review'\nevidence = false\n",
                "[[dev.steps]]\nname = 'develop'\nevidence = { jobs = ['gate'] }"
            )),
            "p#1", "dev", "develop"
        ),
        Ok(Some(requirement)) if requirement.jobs == ["gate"]
    ));
}

fn seed_course(
    store: &Sqlite,
    issue: &str,
    worker: &WorkerId,
) -> Result<(), jidoka_factory_store::Error> {
    store.set_kinds("o1", &["claude-code".to_owned()])?;
    store.set_hosts("o1", &[("h1".to_owned(), 2)])?;
    let pipeline = Pipeline::new(vec![Step {
        name: StepName("develop".to_owned()),
        role: "developer".to_owned(),
        optional: false,
        factory_merge: false,
        routes: BTreeMap::from([(Outcome("done".to_owned()), Next::End)]),
    }])
    .map_err(|e| jidoka_factory_store::Error::Storage(format!("{e:?}")))?;
    store.advance(
        "o1",
        0,
        Some(&Advance {
            issue: issue.to_owned(),
            course: CourseRow::of("dev", &pipeline, &Course::begin(&pipeline)),
            next: Some(("developer".to_owned(), worker.clone())),
            close: false,
            decision: None,
        }),
        10,
    )?;
    store.bind(worker, "o1", "h1")
}

#[test]
fn driver_refuses_missing_or_mismatched_evidence_and_accepts_passing_evidence() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("dev-ev-1".to_owned());
    seed_course(&store, "p#15", &worker).unwrap();

    let wrq = Arc::new(StubWrq(Mutex::new(BTreeMap::from([(
        "job-ok".to_owned(),
        Ok(WrqJobRecord {
            id: "job-ok".to_owned(),
            name: "gate".to_owned(),
            phase: "Ended".to_owned(),
            outcome: "Passed".to_owned(),
            project: Some("p".to_owned()),
            issue: Some("p#15".to_owned()),
            worker: Some("dev-ev-1".to_owned()),
            worktree: None,
            content_hash: Some("tree-sha-1".to_owned()),
        }),
    )]))));
    let trees = Arc::new(StubTrees(Mutex::new(Ok(Some("tree-sha-1".to_owned())))));
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()])
        .with_files(Arc::new(EvidenceFiles(EVIDENCE_TOML)))
        .with_wrq(wrq)
        .with_branches(trees);

    // 1) Bare done without evidence -> refused via Reply in Agent's Inbox; Course stays at develop.
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({"worker": worker.0, "outcome": "done"}).to_string(),
            }],
        )
        .unwrap();
    let (skipped1, err1) = driver.pass();
    assert_eq!(skipped1.len(), 1);
    assert!(err1.is_none(), "{err1:?}");
    assert_eq!(
        store.course("p#15").unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    let replies = store
        .inbox(
            Some("p"),
            &Inbox::Agent {
                issue: "p#15".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert!(
        replies
            .iter()
            .any(|(_, m)| m.body.contains("missing required wrq job `gate`"))
    );

    // 2) Done with passing job matching branch head tree -> advances Course to Completed!
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 2,
                at: 30,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": worker.0,
                    "outcome": "done",
                    "evidence_json": "[\"job-ok\"]"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (skipped2, err2) = driver.pass();
    assert_eq!(skipped2.len(), 0);
    assert!(err2.is_none(), "{err2:?}");
    assert_eq!(
        store.course("p#15").unwrap().unwrap().state,
        State::Completed
    );
}

#[test]
fn wrq_unavailable_opens_failure_and_waits_until_cleared() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("dev-ev-2".to_owned());
    seed_course(&store, "p#16", &worker).unwrap();

    let wrq = Arc::new(StubWrq(Mutex::new(BTreeMap::from([(
        "job-1".to_owned(),
        Err(WrqError::Unreachable("connection refused".to_owned())),
    )]))));
    let trees = Arc::new(StubTrees(Mutex::new(Ok(Some("tree-sha-2".to_owned())))));
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()])
        .with_files(Arc::new(EvidenceFiles(EVIDENCE_TOML)))
        .with_wrq(Arc::clone(&wrq) as Arc<dyn WrqClient>)
        .with_branches(trees);

    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": worker.0,
                    "outcome": "done",
                    "evidence_json": "[\"job-1\"]"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (skipped, err) = driver.pass();
    assert_eq!(skipped.len(), 1);
    assert!(err.is_none(), "{err:?}");
    // Opens Thing::Wrq Failure and holds cursor at 0 (Waiting, NOT refused).
    let open = store
        .failures(
            Some(jidoka_factory_cli::faults::WRQ_UNAVAILABLE),
            true,
            jidoka_factory_store::FailureId(0),
            10,
        )
        .unwrap();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].1.subject.thing, Thing::Wrq);
    assert_eq!(store.driven("o1").unwrap(), 0);

    // wrq recovers -> clears Failure and advances Course on next pass!
    wrq.0.lock().unwrap().insert(
        "job-1".to_owned(),
        Ok(WrqJobRecord {
            id: "job-1".to_owned(),
            name: "gate".to_owned(),
            phase: "Ended".to_owned(),
            outcome: "Passed".to_owned(),
            project: Some("p".to_owned()),
            issue: Some("p#16".to_owned()),
            worker: Some("dev-ev-2".to_owned()),
            worktree: None,
            content_hash: Some("tree-sha-2".to_owned()),
        }),
    );
    let (skipped2, err2) = driver.pass();
    assert_eq!(skipped2.len(), 0);
    assert!(err2.is_none(), "{err2:?}");
    assert_eq!(
        store
            .failures(
                Some(jidoka_factory_cli::faults::WRQ_UNAVAILABLE),
                true,
                jidoka_factory_store::FailureId(0),
                10,
            )
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store.course("p#16").unwrap().unwrap().state,
        State::Completed
    );
}

#[test]
fn wrq_started_exempts_worker_from_silence_and_http_client_parses_responses() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    // Exercise NoWrq / NoBranchTrees / step_evidence error branches.
    let _ = NoWrq.get_job("x").unwrap_err();
    assert_eq!(NoWrq.name(), "wrq");
    let _ = NoBranchTrees.head_tree("p", "main").unwrap_err();
    for bad_toml in [
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\nevidence=\"bad\"\n",
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\n[dev.steps.evidence]\nsource=123\njobs=[\"a\"]\n",
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\n[dev.steps.evidence]\nsource=\"other\"\njobs=[\"a\"]\n",
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\n[dev.steps.evidence]\njobs=[]\n",
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\n[dev.steps.evidence]\njobs=[\"  \"]\n",
        "[[dev.steps]]\nname=\"develop\"\nrole=\"developer\"\n[dev.steps.evidence]\njobs=[1]\n",
    ] {
        let _ = jidoka_factory_cli::pipelines::step_evidence(
            &EvidenceFiles(bad_toml),
            "p#1",
            "dev",
            "develop",
        )
        .unwrap_err();
    }

    // Exercise HttpWrqClient against a tiny local stub HTTP server.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for (status, body) in [
            (
                "200 OK",
                r#"{"id":"j1","name":"gate","phase":"finished","outcome":"passed","content_hash":"abc","source":{"project":"p","issue":"p#1","worktree":"/wt"}}"#,
            ),
            ("404 Not Found", r#"{"error":"nope"}"#),
            ("500 Internal Server Error", "err"),
            ("400 Bad Request", "bad"),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).unwrap();
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });
    let client = HttpWrqClient::new(&format!("http://{addr}"), Some("tok".to_owned()));
    assert_eq!(client.name(), format!("http://{addr}"));
    let _ = client.get_job("../bad").unwrap_err();
    let rec = client.get_job("j1").unwrap();
    assert_eq!(rec.name, "gate");
    assert_eq!(rec.project.as_deref(), Some("p"));
    assert!(matches!(client.get_job("j2"), Err(WrqError::NotFound(_))));
    assert!(matches!(
        client.get_job("j3"),
        Err(WrqError::Unreachable(_))
    ));
    assert!(matches!(client.get_job("j4"), Err(WrqError::Bad(_))));
    handle.join().unwrap();

    // Exercise wrq_started / wrq_finished handling in Driver::note.
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("dev-wrq-1".to_owned());
    seed_course(&store, "p#17", &worker).unwrap();
    store
        .accept_events(
            "o1",
            &[
                Event {
                    seq: 1,
                    at: 20,
                    kind: "wrq_started".to_owned(),
                    body: serde_json::json!({"worker": worker.0, "job_name": "gate"}).to_string(),
                },
                Event {
                    seq: 2,
                    at: 25,
                    kind: "wrq_finished".to_owned(),
                    body: serde_json::json!({"worker": worker.0, "outcome": "passed"}).to_string(),
                },
            ],
        )
        .unwrap();
    let (skipped, err) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]).pass();
    assert_eq!(skipped.len(), 0);
    assert!(err.is_none(), "{err:?}");
}

struct TreeForge;
impl jidoka_forge::Forge for TreeForge {
    fn open_issues(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<Vec<jidoka_forge::Issue>, jidoka_forge::Error> {
        Ok(vec![])
    }
    fn create_issue(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
    ) -> Result<jidoka_forge::Issue, jidoka_forge::Error> {
        Err(jidoka_forge::Error::Bad("unused".into()))
    }
    fn comment(&self, _: &jidoka_forge::Repo, _: u64, _: &str) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn set_labels(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &[String],
    ) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn close(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn read_file(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<String>, jidoka_forge::Error> {
        Ok(None)
    }
    fn open_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        Err(jidoka_forge::Error::Bad("unused".into()))
    }
    fn find_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<jidoka_forge::MergeRequest>, jidoka_forge::Error> {
        Ok(None)
    }
    fn merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        Err(jidoka_forge::Error::Bad("unused".into()))
    }
    fn mark_ready(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn merge(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &str,
        _: jidoka_forge::MergeMethod,
    ) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn list_comments(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<jidoka_forge::Comment>, jidoka_forge::Error> {
        Ok(vec![])
    }
    fn update_comment(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: u64,
        _: &str,
    ) -> Result<(), jidoka_forge::Error> {
        Ok(())
    }
    fn repo_rules(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<jidoka_forge::RepoRules, jidoka_forge::Error> {
        Err(jidoka_forge::Error::Bad("unused".into()))
    }
    fn check_runs(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Vec<jidoka_forge::CheckRun>, jidoka_forge::Error> {
        Ok(vec![])
    }
    fn merge_request_files(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<String>, jidoka_forge::Error> {
        Ok(vec![])
    }
    fn branch_head_tree(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<String>, jidoka_forge::Error> {
        Ok(Some("tree-ok".to_owned()))
    }
}

#[tokio::test]
async fn build_wrq_client_seals_and_unseals_token_and_projects_branch_trees() {
    use jidoka_factory_cli::app::build_wrq_client;
    use jidoka_factory_cli::poll::{Poller, Project};
    use jidoka_factory_store::Dynamic;
    use jidoka_secrets::{Secret, Seed, Vault};

    let store = Arc::new(Dynamic::new(Sqlite::memory().unwrap()));
    let seed = Seed::new(&[Secret::new("0123456789abcdef0123456789abcdef")]).unwrap();
    let vault = Arc::new(Vault::new(Arc::new(seed)));

    let none_client = build_wrq_client(&store, Some(&vault), None, None).await;
    assert_eq!(none_client.name(), "wrq");

    let sealed_client = build_wrq_client(
        &store,
        Some(&vault),
        Some("http://127.0.0.1:9".to_owned()),
        Some(Secret::new("wrq-secret-1")),
    )
    .await;
    assert_eq!(sealed_client.name(), "http://127.0.0.1:9");

    // Re-reading without --wrq-token unseals the persisted wrq/token secret.
    let unsealed_client = build_wrq_client(
        &store,
        Some(&vault),
        Some("http://127.0.0.1:9".to_owned()),
        None,
    )
    .await;
    assert_eq!(unsealed_client.name(), "http://127.0.0.1:9");

    // Projects::head_tree returns Err on unknown Project and delegates on known Project.
    let poller = Poller::new(
        Arc::new(Sqlite::memory().unwrap()),
        vec![Project::new(
            "p",
            "forgejo",
            jidoka_forge::Repo {
                owner: "o".to_owned(),
                name: "r".to_owned(),
            },
            Box::new(TreeForge),
        )],
    );
    let _ = poller.projects().head_tree("unknown", "main").unwrap_err();
    assert_eq!(
        poller.projects().head_tree("p", "main").unwrap().as_deref(),
        Some("tree-ok")
    );

    // wrq_cleared ignores failures belonging to another wrq instance.
    let fstore = Sqlite::memory().unwrap();
    jidoka_factory_cli::faults::wrq_down(&fstore, "other-wrq", "p", "down", 1).unwrap();
    jidoka_factory_cli::faults::wrq_cleared(&fstore, "wrq-test", 2).unwrap();
}

#[test]
fn verify_step_evidence_handles_missing_branch_forge_wait_and_not_found_job() {
    let store = Arc::new(Sqlite::memory().unwrap());
    let worker = WorkerId("dev-ev-3".to_owned());
    seed_course(&store, "p#18", &worker).unwrap();

    let wrq = Arc::new(StubWrq(Mutex::new(BTreeMap::new())));
    let trees = Arc::new(StubTrees(Mutex::new(Ok(None))));
    let driver = Driver::new(Arc::clone(&store), vec!["o1".to_owned()])
        .with_files(Arc::new(EvidenceFiles(EVIDENCE_TOML)))
        .with_wrq(wrq)
        .with_branches(Arc::clone(&trees) as Arc<dyn BranchTrees>);

    // 1) Branch not pushed yet -> refused via Reply.
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({"worker": worker.0, "outcome": "done"}).to_string(),
            }],
        )
        .unwrap();
    let (s1, e1) = driver.pass();
    assert_eq!(s1.len(), 1);
    assert!(e1.is_none(), "{e1:?}");

    // 2) Forge unreachable -> Reaction::Wait (cursor does not move past seq 2).
    *trees.0.lock().unwrap() = Err("forge timeout".to_owned());
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 2,
                at: 21,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": worker.0,
                    "outcome": "done",
                    "evidence_json": "[\"no-such-job\"]"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (s2, e2) = driver.pass();
    assert_eq!(s2.len(), 1);
    assert!(e2.is_none(), "{e2:?}");
    assert_eq!(store.driven("o1").unwrap(), 1);

    // 3) Forge recovers, job is 404 NotFound -> refused via Reply and cursor advances to 2.
    *trees.0.lock().unwrap() = Ok(Some("tree-sha-3".to_owned()));
    let (s3, e3) = driver.pass();
    assert_eq!(s3.len(), 1);
    assert!(e3.is_none(), "{e3:?}");
    assert_eq!(store.driven("o1").unwrap(), 2);

    // 4) Malformed job id ("..") is refused via Reply without opening wrq_unavailable or wedging cursor!
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 3,
                at: 22,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": worker.0,
                    "outcome": "done",
                    "evidence_json": "[\"..\"]"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (s4, e4) = driver.pass();
    assert_eq!(s4.len(), 1);
    assert!(e4.is_none(), "{e4:?}");
    assert_eq!(store.driven("o1").unwrap(), 3);

    // 5) Exceeding MAX_EVIDENCE_IDS (32) is skipped cleanly without calling wrq.
    let too_many: Vec<String> = (0..33).map(|i| format!("j{i}")).collect();
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 4,
                at: 23,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": worker.0,
                    "outcome": "done",
                    "evidence_json": serde_json::to_string(&too_many).unwrap()
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (s5, e5) = driver.pass();
    assert_eq!(s5.len(), 1);
    assert!(e5.is_none(), "{e5:?}");
    assert_eq!(store.driven("o1").unwrap(), 4);
}
