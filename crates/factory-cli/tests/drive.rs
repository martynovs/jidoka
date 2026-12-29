//! Moving Courses from what Agents said was done: a Course follows its Pipeline, placing a Worker for each Worker Step, and what moves
//! nothing is gone past, not stuck on.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use jidoka_domain::pipeline::{MergeOutcome, State};
use jidoka_factory_cli::app::drive_once;
use jidoka_factory_cli::drive::{Driver, mechanical_merge_advance};
use jidoka_factory_cli::wrq::BranchTrees;
use jidoka_factory_store::{
    Advance, Answer, CommandId, CourseRow, Dynamic, Error as StoreError, Event, Issue, Key, Store,
    Stored, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge::Revision;

const HEAD: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEW_HEAD: &str = "cccccccccccccccccccccccccccccccccccccccc";

struct StableBranch;

impl BranchTrees for StableBranch {
    fn head_tree(&self, _: &str, _: &str) -> Result<Option<String>, String> {
        Ok(Some("b".repeat(40)))
    }

    fn revision(&self, project: &str, branch: &str) -> Result<Option<Revision>, String> {
        Ok(self.head_tree(project, branch)?.map(|tree| Revision {
            sha: HEAD.to_owned(),
            tree,
        }))
    }
}

struct ForgeHead(Mutex<&'static str>);

impl BranchTrees for ForgeHead {
    fn head_tree(&self, project: &str, branch: &str) -> Result<Option<String>, String> {
        StableBranch.head_tree(project, branch)
    }

    fn revision(&self, project: &str, branch: &str) -> Result<Option<Revision>, String> {
        let sha = self.0.lock().map_err(|why| why.to_string())?.to_string();
        Ok(self
            .head_tree(project, branch)?
            .map(|tree| Revision { sha, tree }))
    }
}

struct World {
    store: Arc<Sqlite>,
    driver: Driver<Sqlite>,
    seq: u64,
}

fn world() -> World {
    world_owned(false)
}

fn world_owned(o2_is_eve: bool) -> World {
    let store = Arc::new(Sqlite::memory().unwrap());
    owned(&store, o2_is_eve);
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
    fn with_forge_clock(mut self) -> (Self, Arc<Mutex<Instant>>) {
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock = Arc::clone(&now);
        self.driver = self
            .driver
            .with_forge_visibility_clock(move || *clock.lock().unwrap());
        (self, now)
    }

    /// The Outpost reports an Event, and the Factory looks at it.
    fn report(&mut self, kind: &str, body: &str) -> Vec<String> {
        self.report_at(kind, body, 1)
    }

    fn report_at(&mut self, kind: &str, body: &str, at: i64) -> Vec<String> {
        if kind == "agent_done"
            && let Ok(done) = serde_json::from_str::<serde_json::Value>(body)
            && let Some(worker) = done.get("worker").and_then(serde_json::Value::as_str)
        {
            let worker = WorkerId(worker.to_owned());
            if self.store.worker_outpost(&worker).unwrap().is_none()
                && self
                    .store
                    .worker_standing(&worker)
                    .unwrap()
                    .is_some_and(|(_, current)| current)
            {
                let command = self
                    .store
                    .commands_after(0, 100)
                    .unwrap()
                    .into_iter()
                    .find(|command| command.worker == worker)
                    .unwrap();
                assert!(
                    self.store
                        .claim("o1", command.id, at)
                        .unwrap()
                        .unwrap()
                        .claim
                        .granted
                );
            }
        }
        self.seq += 1;
        self.store
            .accept_events(
                "o1",
                &[Event {
                    seq: self.seq,
                    at,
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

    fn done_at_head(&mut self, worker: &str, outcome: &str) -> Vec<String> {
        self.report(
            "agent_done",
            &serde_json::json!({"worker": worker, "outcome": outcome, "head_sha": HEAD})
                .to_string(),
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

fn read_only_review(store: &Sqlite) {
    store
        .set_role_setting(
            &jidoka_factory_store::project_scope("p"),
            "reviewer",
            &jidoka_factory_store::RoleSetting {
                read_only: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
}

#[test]
fn a_review_done_requires_a_named_head_and_waits_for_that_head_to_be_visible() {
    use jidoka_factory_store::Findings;

    struct LaggingBranch(Mutex<Result<bool, &'static str>>);

    impl BranchTrees for LaggingBranch {
        fn head_tree(&self, project: &str, branch: &str) -> Result<Option<String>, String> {
            StableBranch.head_tree(project, branch)
        }

        fn revision(&self, project: &str, branch: &str) -> Result<Option<Revision>, String> {
            match *self.0.lock().map_err(|why| why.to_string())? {
                Ok(true) => StableBranch.revision(project, branch),
                Ok(false) => Ok(None),
                Err(why) => Err(why.to_owned()),
            }
        }
    }

    let (mut world, now) = world().with_forge_clock();
    read_only_review(&world.store);
    let branch = Arc::new(LaggingBranch(Mutex::new(Ok(true))));
    world.driver = world.driver.with_branches(branch.clone());
    world.done("triage-p-1", "dev");
    world.done(&world.latest("planner"), "planned");
    world.done_at_head(&world.latest("developer"), "done");
    let reviewer = world.latest("reviewer");
    let refused = world.done(&reviewer, "approved");
    assert!(refused[0].contains("supply the full published commit SHA"));
    assert_eq!(world.stands(), at("review"));
    assert!(world.store.accepted_head("p#1", 3).unwrap().is_none());

    let done = serde_json::json!({"worker": reviewer, "outcome": "approved", "head_sha": HEAD})
        .to_string();
    *branch.0.lock().unwrap() = Err("Forge unavailable");
    let waiting = world.report("agent_done", &done);
    let expired_seq = world.seq;
    assert!(waiting[0].contains("waiting for the Forge"));
    assert_eq!(world.store.driven("o1").unwrap(), expired_seq - 1);
    assert_eq!(world.store.done_decision("o1", expired_seq).unwrap(), None);

    *now.lock().unwrap() += Duration::from_secs(29);
    // The following Event is already queued when the first wait expires.
    assert_eq!(world.report("agent_done", &done), waiting);
    *now.lock().unwrap() += Duration::from_secs(1);
    let (skipped, error) = world.driver.pass();
    assert!(error.is_none(), "{error:?}");
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(skipped[0].why.contains("done refused"));
    assert!(skipped[0].why.contains("Forge unavailable"));
    assert!(skipped[1].why.contains("waiting for the Forge"));
    assert_eq!(world.store.driven("o1").unwrap(), expired_seq);
    assert_eq!(
        world.store.done_decision("o1", expired_seq).unwrap(),
        Some(false)
    );
    assert_eq!(world.stands(), at("review"));
    assert_eq!(world.latest("reviewer"), reviewer);

    *branch.0.lock().unwrap() = Ok(false);
    let (skipped, error) = world.driver.pass();
    assert!(error.is_none(), "{error:?}");
    assert!(skipped[0].why.contains("waiting for the Forge"));
    assert_eq!(world.store.driven("o1").unwrap(), world.seq - 1);
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    assert_eq!(world.stands(), at("review"));
    *branch.0.lock().unwrap() = Ok(true);
    let (skipped, error) = world.driver.pass();
    assert_eq!(skipped.len(), 0, "{skipped:?}");
    assert!(error.is_none(), "{error:?}");
    assert_eq!(world.stands(), at("merge"));
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(true)
    );
    assert_eq!(
        world.store.done_decision("o1", expired_seq).unwrap(),
        Some(false)
    );
    let accepted = world.store.accepted_head("p#1", 3).unwrap().unwrap();
    assert_eq!(accepted.sha, HEAD);
    assert_eq!(accepted.tree, "b".repeat(40));
}

#[test]
fn only_the_reviewers_own_outpost_can_report_its_done() {
    use jidoka_factory_store::{Findings, Fleet};

    let mut world = world();
    read_only_review(&world.store);
    world.driver = Driver::new(
        Arc::clone(&world.store),
        vec!["o1".to_owned(), "o2".to_owned()],
    )
    .with_branches(Arc::new(StableBranch));
    world
        .store
        .set_hosts("o1", &[("host".to_owned(), 1)])
        .unwrap();
    advertise_review_host(&world, 1);
    world.done("triage-p-1", "dev");
    world.done(&world.latest("planner"), "planned");
    world.done_at_head(&world.latest("developer"), "done");
    let reviewer = world.latest("reviewer");
    assert_eq!(
        world
            .store
            .worker_outpost(&WorkerId(reviewer.clone()))
            .unwrap()
            .as_deref(),
        Some("o1")
    );

    for (seq, sha) in [(1, NEW_HEAD), (2, HEAD)] {
        world
            .store
            .accept_events(
                "o2",
                &[Event {
                    seq,
                    at: 1,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({
                        "worker": reviewer, "outcome": "approved", "head_sha": sha
                    })
                    .to_string(),
                }],
            )
            .unwrap();
        let (skipped, failure) = world.driver.pass();
        assert!(failure.is_none(), "{failure:?}");
        assert!(skipped[0].why.contains("not reported by its Outpost"));
        assert_eq!(world.store.done_decision("o2", seq).unwrap(), Some(false));
        assert_eq!(world.latest("reviewer"), reviewer);
        assert_eq!(world.stands(), at("review"));
        assert!(world.store.accepted_head("p#1", 3).unwrap().is_none());
    }

    assert_eq!(
        world.done_at_head(&reviewer, "approved"),
        Vec::<String>::new()
    );
    assert_eq!(world.stands(), at("merge"));
    assert_eq!(
        world.store.accepted_head("p#1", 3).unwrap().unwrap().sha,
        HEAD
    );
}

fn preparing_triage(store: Arc<Sqlite>) -> impl FnOnce() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::provisioning::Action;
    use jidoka_factory_store::{Advertisement, AgentPin, ClaimTarget, Fleet, Preparation};

    let kind = AgentKind::ClaudeCode;
    let pin = AgentPin {
        agent: kind.name().to_owned(),
        tool: kind.mise_tool().to_owned(),
        version: "1.2.3".to_owned(),
    };
    store.set_agent_pins(&[pin], 1).unwrap();
    let ad = Advertisement {
        revision: Some(1),
        kinds: vec![kind.name().to_owned()],
        hosts: Some(vec![("main".to_owned(), 4, None)]),
        ..Advertisement::default()
    };
    assert!(store.advertise("o1", &ad).unwrap());
    let worker = WorkerId("triage-p-1".to_owned());
    let command = store.commands_after(0, 1).unwrap().first().unwrap().id;
    store.bind(&worker, "o1", "main").unwrap();
    let target = ClaimTarget {
        kind,
        model: None,
        effort: None,
        subscription: None,
    };
    let claim = store
        .claim_for("o1", command, Some(&target), None, true, 2)
        .unwrap()
        .unwrap();
    assert!(claim.claim.granted);
    let now = jidoka_factory_cli::clock::now_ms();
    let prepare = move |action| {
        let request = Preparation {
            worker: &worker,
            command,
            attempt: "af",
            revision: 1,
            agent: kind.name(),
            action,
        };
        let admitted = store.prepare_worker("o1", &request, &|| now).unwrap();
        assert!(admitted.is_some());
    };
    prepare(Action::Begin);
    prepare(Action::Authorize);
    move || prepare(Action::Started)
}

#[test]
fn an_early_exit_restarts_only_after_start_confirmation_without_holding_other_receipts() {
    let mut world = world();
    let confirm = preparing_triage(Arc::clone(&world.store));
    let body = r#"{"worker":"triage-p-1"}"#;
    world.report("worker_started", body);
    world.report("worker_exited", body);
    world.done("unrelated", "dev");
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(false)
    );
    assert_eq!(world.latest("triage"), "triage-p-1");
    confirm();
    assert!(world.driver.pass().1.is_none());
    assert_eq!(world.latest("triage"), "triage-p-1-r1");
    assert_eq!(world.store.deferred_worker_events("o1").unwrap().len(), 0);
}

#[test]
fn a_superseded_preparation_releases_the_done_and_exit_without_restarting_the_replacement() {
    let mut world = world();
    let _confirm = preparing_triage(Arc::clone(&world.store));
    world.done("triage-p-1", "dev");
    let done = world.seq;
    world.report("worker_exited", r#"{"worker":"triage-p-1"}"#);
    assert_eq!(world.store.done_decision("o1", done).unwrap(), None);
    let (key, _) = world
        .store
        .worker_standing(&WorkerId("triage-p-1".to_owned()))
        .unwrap()
        .unwrap();
    world
        .store
        .supersede(&key, WorkerId("replacement".to_owned()), 4)
        .unwrap();
    assert!(world.driver.pass().1.is_none());
    assert_eq!(world.store.done_decision("o1", done).unwrap(), Some(false));
    assert_eq!(world.latest("triage"), "replacement");
    assert_eq!(world.store.deferred_worker_events("o1").unwrap().len(), 0);
}

#[test]
fn an_exit_restarts_the_developer_when_a_deferred_done_is_refused() {
    let (mut world, now) = world().with_forge_clock();
    let branch = Arc::new(ForgeHead(Mutex::new(HEAD)));
    world.driver = world.driver.with_branches(branch.clone());
    world.done("triage-p-1", "dev");
    world.done(&world.latest("planner"), "planned");
    let developer = world.latest("developer");
    world.store.set_kinds("o1", &[]).unwrap();
    world.done_at_head(&developer, "done");
    let done = world.seq;
    world.report(
        "worker_exited",
        &serde_json::json!({"worker": developer}).to_string(),
    );
    assert_eq!(world.latest("developer"), developer);
    *branch.0.lock().unwrap() = NEW_HEAD;
    world
        .store
        .set_kinds("o1", &["claude-code".to_owned()])
        .unwrap();
    assert!(world.driver.pass().1.is_none());
    *now.lock().unwrap() += Duration::from_secs(30);
    assert!(world.driver.pass().1.is_none());
    assert_eq!(world.store.done_decision("o1", done).unwrap(), Some(false));
    assert_eq!(world.latest("developer"), format!("{developer}-r1"));
}

#[test]
fn a_review_of_a_stale_head_is_replaced_even_when_the_role_can_run_local_checks() {
    use jidoka_factory_store::{Findings, Fleet, OutpostPlacement};

    let (mut world, now) = world().with_forge_clock();
    let branch = Arc::new(ForgeHead(Mutex::new(HEAD)));
    world.driver = world.driver.with_branches(branch.clone());
    world
        .store
        .set_hosts("o1", &[("only".to_owned(), 1)])
        .unwrap();
    world.done("triage-p-1", "dev");
    world.done(&world.latest("planner"), "planned");
    world.done_at_head(&world.latest("developer"), "done");
    let course = world.store.course("p#1").unwrap().unwrap();
    let reviewer = world.latest("reviewer");

    *branch.0.lock().unwrap() = NEW_HEAD;
    let done = serde_json::json!({"worker": reviewer, "outcome": "approved", "head_sha": HEAD})
        .to_string();
    let future = jidoka_factory_cli::clock::now_ms() + 3_600_000;
    let waiting = world.report_at("agent_done", &done, future);
    assert!(waiting[0].contains("waiting for the Forge"));
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    assert_eq!(world.latest("reviewer"), reviewer);

    *now.lock().unwrap() += Duration::from_secs(30);
    let (skipped, error) = world.driver.pass();
    assert!(error.is_none(), "{error:?}");
    assert!(skipped[0].why.contains(NEW_HEAD));
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(false)
    );
    assert_eq!(world.store.course("p#1").unwrap().unwrap(), course);
    assert!(world.store.accepted_head("p#1", 3).unwrap().is_none());

    let replacement = world.latest("reviewer");
    assert_ne!(replacement, reviewer);
    let (key, current) = world
        .store
        .worker_standing(&WorkerId(reviewer.clone()))
        .unwrap()
        .unwrap();
    assert!(!current);
    let binding = world
        .store
        .bound()
        .unwrap()
        .into_iter()
        .find(|bound| bound.worker.0 == replacement)
        .unwrap();
    assert_eq!(binding.outpost, "o1");
    assert_eq!(binding.host.as_deref(), Some("only"));

    let done = |worker| {
        serde_json::json!({"worker": worker, "outcome": "approved", "head_sha": NEW_HEAD})
            .to_string()
    };
    assert_ne!(
        world.report("agent_done", &done(&reviewer)),
        Vec::<String>::new()
    );
    assert_eq!(world.stands(), at("review"));
    *branch.0.lock().unwrap() = HEAD;
    let pending = world.report("agent_done", &done(&replacement));
    assert!(pending[0].contains("waiting for the Forge"));
    assert_eq!(world.latest("reviewer"), replacement);
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    *branch.0.lock().unwrap() = NEW_HEAD;
    let (skipped, failure) = world.driver.pass();
    assert_eq!(skipped.len(), 0, "{skipped:?}");
    assert!(failure.is_none(), "{failure:?}");
    assert_eq!(world.stands(), at("merge"));
    assert_eq!(
        world.store.accepted_head("p#1", 3).unwrap().unwrap().sha,
        NEW_HEAD
    );
    assert!(
        !world
            .store
            .refresh_worker(
                &key,
                &WorkerId(replacement),
                &WorkerId("too-late".to_owned()),
                &course,
                OutpostPlacement {
                    outpost: "o1",
                    host: None,
                    kind: jidoka_domain::agent::AgentKind::ClaudeCode,
                    fast_after: 0,
                },
                1,
            )
            .unwrap()
    );
}

fn stale_review_on_revoked_outpost() -> (World, WorkerId) {
    use jidoka_auth::{Access, ProjectId};
    use jidoka_factory_store::{Fleet, People};

    let mut world = world_owned(true);
    world.driver = Driver::new(
        Arc::clone(&world.store),
        vec!["o1".to_owned(), "o2".to_owned()],
    );
    let (mut world, now) = world.with_forge_clock();
    let project = ProjectId("p".to_owned());
    world
        .store
        .change_directory(&[], 3, "set review routes", &mut |directory| {
            let (bob, eve) = (directory.outposts()["o1"], directory.outposts()["o2"]);
            directory.grant(bob, &project, eve, Access::Admin)?;
            directory.grant(eve, &project, bob, Access::Write)
        })
        .unwrap();
    read_only_review(&world.store);
    let branch = Arc::new(ForgeHead(Mutex::new(HEAD)));
    world.driver = world.driver.with_branches(branch.clone());
    world
        .store
        .set_hosts("o1", &[("old".to_owned(), 1)])
        .unwrap();
    world.done("triage-p-1", "dev");
    world.done(&world.latest("planner"), "planned");
    world.done_at_head(&world.latest("developer"), "done");
    let reviewer = WorkerId(world.latest("reviewer"));
    let command = world
        .store
        .commands_after(0, 100)
        .unwrap()
        .into_iter()
        .find(|command| command.worker == reviewer)
        .unwrap();
    assert!(
        world
            .store
            .claim("o1", command.id, 4)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );

    world
        .store
        .change_directory(&[], 4, "revoke write Access", &mut |directory| {
            let (bob, eve) = (directory.outposts()["o1"], directory.outposts()["o2"]);
            directory.grant(eve, &project, bob, Access::Read)
        })
        .unwrap();
    *branch.0.lock().unwrap() = NEW_HEAD;
    let waiting = world.done_at_head(&reviewer.0, "approved");
    assert!(waiting.first().unwrap().contains("waiting for the Forge"));
    *now.lock().unwrap() += Duration::from_secs(30);
    (world, reviewer)
}

fn advertise_review_host(world: &World, slots: u32) {
    use jidoka_factory_cli::{clock, silence::LINK};
    use jidoka_factory_store::Fleet;

    world
        .store
        .touch_outpost("o2", clock::now_ms(), LINK)
        .unwrap();
    world
        .store
        .set_kinds("o2", &["claude-code".to_owned()])
        .unwrap();
    world
        .store
        .set_hosts("o2", &[("next".to_owned(), slots)])
        .unwrap();
}

#[test]
fn a_stale_review_on_a_revoked_outpost_is_replaced_on_an_eligible_outpost() {
    use jidoka_factory_store::{Findings, Fleet};

    let (world, reviewer) = stale_review_on_revoked_outpost();
    let course = world.store.course("p#1").unwrap().unwrap();
    advertise_review_host(&world, 1);
    let (skipped, error) = world.driver.pass();
    assert!(error.is_none(), "{error:?}");
    assert!(skipped[0].why.contains(NEW_HEAD));
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(false)
    );
    assert_eq!(world.store.course("p#1").unwrap().unwrap(), course);
    assert!(world.store.accepted_head("p#1", 3).unwrap().is_none());

    let replacement = WorkerId(world.latest("reviewer"));
    assert_ne!(replacement, reviewer);
    let start = world
        .store
        .commands_for("o2", 0, 100)
        .unwrap()
        .into_iter()
        .find(|row| row.worker == replacement)
        .unwrap();
    let now = jidoka_factory_cli::clock::now_ms();
    for at in [now, now + 1] {
        assert!(
            world
                .store
                .claim("o2", start.id, at)
                .unwrap()
                .unwrap()
                .claim
                .granted
        );
        assert_eq!(
            world.store.routed_to(start.id).unwrap().as_deref(),
            Some("o2")
        );
    }
    assert_eq!(host_of(&world, &replacement.0).as_deref(), Some("next"));
    assert_eq!(host_of(&world, &reviewer.0).as_deref(), Some("old"));
    assert!(
        !world
            .store
            .commands_for("o1", 0, 100)
            .unwrap()
            .into_iter()
            .any(|row| row.worker == replacement)
    );
}

#[test]
fn a_stale_review_on_a_revoked_outpost_retries_until_an_outpost_has_room() {
    use jidoka_factory_store::Findings;

    let (world, reviewer) = stale_review_on_revoked_outpost();
    let course = world.store.course("p#1").unwrap().unwrap();
    // First no Outpost can take it, then the eligible Outpost has no slots.
    for slots in [None, Some(0)] {
        if let Some(slots) = slots {
            advertise_review_host(&world, slots);
        }
        let (skipped, error) = world.driver.pass();
        assert!(error.is_none(), "{error:?}");
        assert!(skipped[0].why.contains("waiting for an eligible Outpost"));
        assert_eq!(world.store.driven("o1").unwrap(), world.seq - 1);
        assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
        assert_eq!(world.latest("reviewer"), reviewer.0);
        assert_eq!(world.store.course("p#1").unwrap().unwrap(), course);
        assert!(world.store.accepted_head("p#1", 3).unwrap().is_none());
    }

    advertise_review_host(&world, 1);
    let (skipped, error) = world.driver.pass();
    assert!(error.is_none(), "{error:?}");
    assert!(skipped[0].why.contains(NEW_HEAD));
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(false)
    );
    assert_ne!(world.latest("reviewer"), reviewer.0);
    assert_eq!(world.store.course("p#1").unwrap().unwrap(), course);
}

#[test]
fn a_course_places_workers_until_it_reaches_the_factory_owned_merge() {
    let mut world = world();
    world.driver = world.driver.with_branches(Arc::new(StableBranch));
    assert_eq!(world.done("triage-p-1", "dev"), Vec::<String>::new());
    assert_eq!(world.store.course("p#1").unwrap().unwrap().pipeline, "dev");
    assert_eq!(world.stands(), at("plan"));

    let planner = world.latest("planner");
    assert_eq!(world.done(&planner, "planned"), Vec::<String>::new());
    assert_eq!(world.stands(), at("develop"));
    let first_developer = world.latest("developer");
    world.done_at_head(&first_developer, "done");
    assert_eq!(world.stands(), at("review"));
    let reviewer = world.latest("reviewer");
    world.done_at_head(&reviewer, "changes_requested");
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
    world.done_at_head(&second_developer, "done");
    let reviewer = world.latest("reviewer");
    world.done_at_head(&reviewer, "approved");
    assert_eq!(world.stands(), at("merge"));
    assert!(
        world
            .store
            .commands_after(0, 100)
            .unwrap()
            .iter()
            .all(|command| command.key.role != "merger"),
        "the Factory-owned merge Step places no Worker"
    );
    assert_ne!(world.done(&reviewer, "merged"), Vec::<String>::new());
    assert_eq!(world.stands(), at("merge"));

    let commands = world.store.commands_after(0, 100).unwrap().len();
    let row = world.store.course("p#1").unwrap().unwrap();
    let change = mechanical_merge_advance("p#1", &row, MergeOutcome::Merged).unwrap();
    world.store.advance("o1", 0, Some(&change), 1).unwrap();
    assert_eq!(world.stands(), State::Completed);
    assert_eq!(
        world.store.commands_after(0, 100).unwrap().len(),
        commands,
        "a completed Course places no Worker"
    );
    // Every Worker of the issue is closed with it, whatever its Role, which its Outpost learns when it reconciles.
    for role in ["triage", "planner", "developer", "reviewer"] {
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
    assert!(closed.iter().any(|(_, worker)| worker.0 == reviewer));
    assert_eq!(
        world.done(&reviewer, "approved"),
        ["the done of ".to_owned() + &reviewer + ", which is not the current Worker of a Role"],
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
        world.store.advance("o1", 0, Some(row), 1).unwrap();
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

include!("support/merge_failure.rs");

fn panicking_merges() -> StoreError {
    panic!("merges")
}

failing_merges!(Panicking, panicking_merges);

#[test]
fn an_engine_without_accepted_heads_cannot_confirm_a_visit() {
    use jidoka_factory_store::Findings;

    assert_eq!(
        Dynamic::new(Panicking)
            .accepted_head("widgets#1", 1)
            .unwrap(),
        None
    );
}

#[test]
fn an_engine_without_forge_ssh_neither_offers_routes_nor_acknowledges_key_changes() {
    use jidoka_factory_store::{ForgeKey, ForgeSsh, ProjectRow, Registry};

    let store = Dynamic::new(Panicking);
    let project = ProjectRow {
        id: "widgets".to_owned(),
        forge: "gitlab".to_owned(),
        url: "https://git.example".to_owned(),
        repo: "team/widgets".to_owned(),
        close_on_completion: false,
        token_last_four: String::new(),
    };
    let route = ForgeSsh {
        url: "git@git.example:team/widgets.git".to_owned(),
        host_keys: vec!["ssh-ed25519 host".to_owned()],
    };
    let key = ForgeKey {
        project: project.id.clone(),
        outpost: "o1".to_owned(),
        public_key: "ssh-ed25519 outpost".to_owned(),
        forge_id: None,
        revoking: false,
    };
    assert!(matches!(
        store.set_project_with_ssh(&project, None, Some(&route)),
        Err(StoreError::Storage(_))
    ));
    assert_eq!(store.project_ssh(&project.id).unwrap(), None);
    assert_eq!(
        store
            .project_ssh_for_outpost(&project.id, &key.outpost, &[])
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .offer_forge_key(&project.id, &key.outpost, &key.public_key, &[])
            .unwrap(),
        None
    );
    assert!(matches!(
        store.record_forge_key(&key, 42),
        Err(StoreError::Storage(_))
    ));
    assert!(matches!(
        store.retire_forge_key(&key),
        Err(StoreError::Storage(_))
    ));
    assert!(matches!(
        store.forget_forge_key(&key),
        Err(StoreError::Storage(_))
    ));
    assert_eq!(store.forge_keys(&project.id).unwrap(), []);
}

impl Store for Panicking {
    fn agent_pins(&self) -> Result<jidoka_factory_store::AgentPins, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn set_agent_pins(
        &self,
        _: &[jidoka_factory_store::AgentPin],
        _: i64,
    ) -> Result<(), jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn change_settings(
        &self,
        _: &jidoka_factory_store::Settings,
        _: Option<&[jidoka_factory_store::AgentPin]>,
        _: &str,
        _: i64,
    ) -> Result<jidoka_factory_store::AgentPins, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn advertise(
        &self,
        _: &str,
        _: &jidoka_factory_store::Advertisement,
    ) -> Result<bool, jidoka_factory_store::Error> {
        panic!("panicking store")
    }
    fn place(&self, _: &Key, _: WorkerId, _: i64) -> Result<CommandId, StoreError> {
        panic!("place")
    }
    fn supersede(&self, _: &Key, _: WorkerId, _: i64) -> Result<CommandId, StoreError> {
        panic!("supersede")
    }
    fn claimed_target(
        &self,
        _: &WorkerId,
    ) -> Result<Option<jidoka_factory_store::ClaimTarget>, StoreError> {
        panic!("claimed_target")
    }
    fn current_offered(&self, _: &str, _: CommandId) -> Result<bool, StoreError> {
        panic!("current_offered")
    }
    fn defer_worker_event(&self, _: &str, _: u64) -> Result<bool, StoreError> {
        panic!("defer_worker_event")
    }
    fn deferred_worker_events(&self, _: &str) -> Result<Vec<Event>, StoreError> {
        panic!("deferred_worker_events")
    }
    fn claim_for(
        &self,
        _: &str,
        _: CommandId,
        _: Option<&jidoka_factory_store::ClaimTarget>,
        _: Option<&str>,
        _: bool,
        _: i64,
    ) -> Result<Option<Answer>, StoreError> {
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
    fn done_decision(&self, _: &str, _: u64) -> Result<Option<bool>, StoreError> {
        panic!("done_decision")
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
    fn worker_outpost(&self, _: &WorkerId) -> Result<Option<String>, StoreError> {
        panic!("worker_outpost")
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
    fn prepare_worker(
        &self,
        _: &str,
        _: &jidoka_factory_store::Preparation<'_>,
        _: &dyn Fn() -> i64,
    ) -> Result<Option<jidoka_factory_store::PreparationDecision>, StoreError> {
        panic!("prepare_worker")
    }
    fn expire_preparations(&self, _: i64) -> Result<(), StoreError> {
        panic!("expire_preparations")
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

    fn available_hosts(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Vec<String>, jidoka_factory_store::Error> {
        panic!("panicking store")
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
        factory_merge: false,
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
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    assert_eq!(
        world.store.deferred_worker_events("o1").unwrap()[0].seq,
        world.seq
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
fn restoring_a_missing_kind_resumes_the_waiting_done_and_later_events() {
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
    assert_eq!(world.store.driven("o1").unwrap(), world.seq);
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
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
    assert_eq!(world.done("triage-q-1", "dev").len(), 1);
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(true)
    );
    assert!(world.store.course("q#1").unwrap().is_some());
    assert!(world.store.course("p#1").unwrap().is_none());
    assert_eq!(world.store.done_decision("o1", 1).unwrap(), None);
    world.report("worker_exited", r#"{"worker":"triage-p-1"}"#);
    assert!(
        world
            .store
            .worker_standing(&WorkerId("triage-p-1".to_owned()))
            .unwrap()
            .unwrap()
            .1
    );
    world
        .store
        .set_kinds("o1", &["pi".into(), "claude-code".into()])
        .unwrap();
    let (skipped, failure) = world.driver.pass();
    assert!(skipped.is_empty() && failure.is_none());
    assert_eq!(world.store.driven("o1").unwrap(), world.seq);
    for seq in [1, 2] {
        assert_eq!(world.store.done_decision("o1", seq).unwrap(), Some(true));
    }
    assert!(world.store.course("p#1").unwrap().is_some());
    assert_eq!(world.store.deferred_worker_events("o1").unwrap().len(), 0);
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
    // The Outpost now runs Codex too. The planner need not say done twice.
    world
        .store
        .set_kinds("o1", &["claude-code".to_owned(), "codex".to_owned()])
        .unwrap();
    let (skipped, error) = world.driver.pass();
    assert!(skipped.is_empty() && error.is_none());
    assert_eq!(world.stands(), at("develop"));
}

const DOCS: &str = r#"[[steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[steps]]
name = "publish"
role = "merger"
ends = ["merged"]
"#;

/// The same Pipeline as a Project's repository holds it, named `docs`.
const DOCS_FILE: &str = r#"[[docs.steps]]
name = "write"
role = "writer"
routes = { written = "publish" }

[[docs.steps]]
name = "publish"
role = "merger"
ends = ["merged"]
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
    assert_eq!(world.done(&merger, "merged"), Vec::<String>::new());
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
fn triage_refuses_evidence_that_a_mechanical_merge_cannot_refresh() {
    use jidoka_factory_cli::layers::Files;
    use jidoka_factory_store::{Inbox, MessageId, Messages};

    struct EvidenceFiles;
    impl Files for EvidenceFiles {
        fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
            Ok((path == ".jidoka/pipelines.toml").then(|| {
                r#"
                [[dev.steps]]
                name = "plan"
                evidence = { jobs = ["plan-check"] }

                [[manual.steps]]
                name = "plan"
                role = "planner"
                ends = ["done"]
                evidence = { jobs = ["plan-check"] }
                "#
                .to_owned()
            }))
        }
    }

    let mut world = world();
    world.driver = world.driver.with_files(Arc::new(EvidenceFiles));
    let refused = world.done("triage-p-1", "dev");
    assert!(
        refused
            .first()
            .is_some_and(|why| why.contains("Evidence on Step \"plan\" cannot be refreshed")),
        "{refused:?}"
    );
    assert!(world.store.course("p#1").unwrap().is_none());
    let replies = world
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
    assert!(
        replies
            .iter()
            .any(|(_, message)| message.body.contains("cannot be refreshed"))
    );

    assert_eq!(world.done("triage-p-1", "manual"), Vec::<String>::new());
    assert_eq!(world.stands(), at("plan"));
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
    use jidoka_factory_store::Fleet as _;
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
    store.set_hosts("o1", &[("host".to_owned(), 1)]).unwrap();
    store
        .bind(&WorkerId("triage-p-1".to_owned()), "o1", "host")
        .unwrap();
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
    fn provisioning_failure(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::FailureId>, StoreError> {
        panic!("provisioning_failure")
    }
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
        _: Option<jidoka_factory_store::OutpostPlacement<'_>>,
        _: i64,
    ) -> Result<bool, StoreError> {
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
fn a_forge_host_key_failure_is_told_to_the_project_until_the_outpost_verifies_ssh() {
    use jidoka_factory_store::{Inbox, Thing};

    let mut world = world();
    let command = world.store.commands_after(0, 100).unwrap().remove(0);
    assert!(
        world
            .store
            .claim("o1", command.id, 1)
            .unwrap()
            .unwrap()
            .claim
            .granted
    );
    world.report(
        "forge_host_key_mismatch",
        r#"{"worker":"triage-p-1","reason":"SSH host key changed"}"#,
    );
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].kind, "forge_host_key_mismatch");
    assert_eq!(open[0].subject.thing, Thing::Forge);
    assert_eq!(open[0].subject.seen_by.as_deref(), Some("p"));
    assert_eq!(told(&world, "p", &Inbox::Human), 1);

    world.report("forge_host_key_verified", r#"{"worker":"not-placed-here"}"#);
    assert_eq!(open_failures(&world).len(), 1);
    world.report("forge_host_key_verified", r#"{"worker":"triage-p-1"}"#);
    assert_eq!(open_failures(&world), []);
    assert_eq!(told(&world, "p", &Inbox::Human), 0);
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
    fn forge_identities(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeIdentity>, jidoka_factory_store::Error> {
        panic!("forges")
    }
    fn has_sign_in_forge_history(&self) -> Result<bool, jidoka_factory_store::Error> {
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
    fn adopt_placed_issue(
        &self,
        _: &Issue,
        _: &str,
        _: &WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<Option<CommandId>, StoreError> {
        panic!("panicking store")
    }
    fn replace_on_host(
        &self,
        _: &Key,
        _: &WorkerId,
        _: &WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<bool, StoreError> {
        panic!("panicking store")
    }
    fn refresh_worker(
        &self,
        _: &Key,
        _: &WorkerId,
        _: &WorkerId,
        _: &CourseRow,
        _: jidoka_factory_store::OutpostPlacement<'_>,
        _: i64,
    ) -> Result<bool, StoreError> {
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
    fn pending_project_commands(
        &self,
        _: Option<&str>,
        _: u64,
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

fn advertise_pinned(world: &World, revision: i64) {
    use jidoka_factory_store::Advertisement;
    assert!(
        world
            .store
            .advertise(
                "o1",
                &Advertisement {
                    revision: Some(revision),
                    kinds: vec!["claude-code".to_owned(), "codex".to_owned()],
                    hosts: Some(vec![("a".to_owned(), 3, None)]),
                    ..Default::default()
                }
            )
            .unwrap()
    );
}

#[test]
fn a_done_survives_withdrawal_of_the_next_roles_pin_and_a_driver_restart() {
    use jidoka_factory_store::{Advertisement, AgentPin, Fleet};
    let mut world = world();
    let pins = ["claude-code", "codex"].map(|agent| AgentPin {
        agent: agent.to_owned(),
        tool: if agent == "claude-code" {
            "claude"
        } else {
            agent
        }
        .to_owned(),
        version: "1.2.3".to_owned(),
    });
    world.store.set_agent_pins(&pins, 1).unwrap();
    advertise_pinned(&world, 1);
    world
        .store
        .bind(&WorkerId("triage-p-1".to_owned()), "o1", "a")
        .unwrap();
    world.store.set_agent_pins(&pins[1..], 2).unwrap();
    assert!(
        world
            .store
            .advertise(
                "o1",
                &Advertisement {
                    revision: Some(2),
                    kinds: vec!["codex".to_owned()],
                    ..Advertisement::default()
                }
            )
            .unwrap()
    );
    assert_eq!(world.done("triage-p-1", "dev").len(), 1);
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    assert_eq!(world.store.driven("o1").unwrap(), world.seq);
    assert_eq!(
        world.store.deferred_worker_events("o1").unwrap()[0].seq,
        world.seq
    );
    world.store.set_agent_pins(&pins, 3).unwrap();
    advertise_pinned(&world, 3);
    let driver = Driver::new(Arc::clone(&world.store), vec!["o1".to_owned()]);
    let (skipped, error) = driver.pass();
    assert!(
        skipped.is_empty() && error.is_none(),
        "{skipped:?} {error:?}"
    );
    assert_eq!(
        world.store.done_decision("o1", world.seq).unwrap(),
        Some(true)
    );
    assert_eq!(world.stands(), at("plan"));
    assert_eq!(
        host_of(&world, &world.latest("planner")).as_deref(),
        Some("a")
    );
}

fn advertise_exhausted_candidates(world: &World, resets_at_ms: Option<i64>) {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
    use jidoka_factory_store::{Advertisement, AgentPin, RoleCandidate, RoleSetting};
    let kinds = [AgentKind::ClaudeCode, AgentKind::Codex];
    world
        .store
        .set_agent_pins(
            &kinds.map(|kind| AgentPin {
                agent: kind.name().to_owned(),
                tool: kind.mise_tool().to_owned(),
                version: "1.2.3".to_owned(),
            }),
            1,
        )
        .unwrap();
    world
        .store
        .set_role_setting(
            "global",
            "planner",
            &RoleSetting {
                candidates: Some(
                    kinds
                        .map(|kind| RoleCandidate {
                            kind: kind.name().to_owned(),
                            model: "model".to_owned(),
                            subscription: None,
                            effort: None,
                            max_utilization_pct: None,
                        })
                        .into(),
                ),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    for (outpost, kind) in [("o1", AgentKind::ClaudeCode), ("o2", AgentKind::Codex)] {
        world
            .store
            .touch_outpost(
                outpost,
                jidoka_factory_cli::clock::now_ms(),
                jidoka_factory_cli::silence::LINK,
            )
            .unwrap();
        assert!(
            world
                .store
                .advertise(
                    outpost,
                    &Advertisement {
                        revision: Some(1),
                        kinds: vec![kind.name().to_owned()],
                        hosts: Some(vec![("a".to_owned(), 1, None)]),
                        capabilities: Some(vec![Capability {
                            outpost: outpost.to_owned(),
                            host: "a".to_owned(),
                            kind,
                            model: "model".to_owned(),
                            subscription: SubscriptionId::new(outpost),
                        }]),
                        quotas: vec![QuotaReport {
                            subscription: SubscriptionId::new(outpost),
                            utilization_pct: 100,
                            window: "5h".to_owned(),
                            resets_at_ms,
                            cooldown_until_ms: None,
                            reported_at_ms: 1,
                        }],
                        ..Advertisement::default()
                    }
                )
                .unwrap()
        );
    }
}

#[test]
fn a_done_waits_without_a_reset_time_when_the_subscription_has_not_reported_one() {
    use jidoka_factory_store::Fleet;

    let mut world = world();
    advertise_exhausted_candidates(&world, None);
    world
        .store
        .bind(&WorkerId("triage-p-1".to_owned()), "o1", "a")
        .unwrap();
    assert_eq!(
        world.done("triage-p-1", "dev"),
        ["no Subscription has quota for the planner Role"]
    );
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
}

#[test]
fn a_done_waits_for_quota_then_places_the_next_candidate_on_its_routed_host() {
    use jidoka_domain::strategy::SubscriptionId;
    use jidoka_factory_store::{Fleet, Quotas};
    let mut world = world();
    world.driver = Driver::new(
        Arc::clone(&world.store),
        vec!["o1".to_owned(), "o2".to_owned()],
    );
    advertise_exhausted_candidates(&world, Some(i64::MAX));
    world
        .store
        .bind(&WorkerId("triage-p-1".to_owned()), "o1", "a")
        .unwrap();
    let why = world.done("triage-p-1", "dev");
    assert!(
        why.first()
            .unwrap()
            .contains(&format!("earliest reset at {}", i64::MAX))
    );
    assert_eq!(world.store.done_decision("o1", world.seq).unwrap(), None);
    let mut reset = world
        .store
        .quotas()
        .unwrap()
        .remove(&SubscriptionId::new("o2"))
        .unwrap();
    reset.utilization_pct = 0;
    reset.reported_at_ms = 2;
    world.store.upsert_quotas(&[reset]).unwrap();
    let (skipped, error) = world.driver.pass();
    assert!(
        skipped.is_empty() && error.is_none(),
        "{skipped:?} {error:?}"
    );
    assert_eq!(world.stands(), at("plan"));
    let planner = WorkerId(world.latest("planner"));
    assert_eq!(
        world
            .store
            .bound()
            .unwrap()
            .into_iter()
            .find(|bound| bound.worker == planner)
            .unwrap()
            .outpost,
        "o2"
    );
}

#[test]
fn a_replacement_skips_a_healthy_host_that_lacks_the_required_kind() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, SubscriptionId};
    use jidoka_factory_store::{Advertisement, AgentPin, Fleet};
    let world = world();
    let kind = AgentKind::ClaudeCode;
    world
        .store
        .set_agent_pins(
            &[AgentPin {
                agent: kind.name().to_owned(),
                tool: kind.mise_tool().to_owned(),
                version: "1.2.3".to_owned(),
            }],
            1,
        )
        .unwrap();
    assert!(
        world
            .store
            .advertise(
                "o1",
                &Advertisement {
                    revision: Some(1),
                    kinds: vec![kind.name().to_owned()],
                    hosts: Some(
                        ["a", "b", "c"]
                            .map(|host| (host.to_owned(), 1, None))
                            .into()
                    ),
                    capabilities: Some(
                        ["a", "c"]
                            .map(|host| Capability {
                                outpost: "o1".to_owned(),
                                host: host.to_owned(),
                                kind,
                                model: "sonnet".to_owned(),
                                subscription: SubscriptionId::new("sub"),
                            })
                            .into()
                    ),
                    ..Advertisement::default()
                }
            )
            .unwrap()
    );
    let worker = WorkerId("triage-p-1".to_owned());
    world.store.bind(&worker, "o1", "a").unwrap();
    world.store.set_fault("o1", "a", Some(1)).unwrap();
    let (_, failure) = world.driver.pass();
    assert!(failure.is_none());
    assert!(!world.store.worker_standing(&worker).unwrap().unwrap().1);
    assert_eq!(
        host_of(&world, &world.latest("triage")).as_deref(),
        Some("c")
    );
}

fn assert_incompatible(world: &World) -> jidoka_factory_store::FailureId {
    use jidoka_factory_store::{Failures, Inbox, MessageId, Messages};
    assert_eq!(world.store.kinds("o1").unwrap(), ["codex"]);
    let id = world
        .store
        .provisioning_failure("o1", "claude-code")
        .unwrap()
        .unwrap();
    assert_eq!(world.store.failure(id).unwrap().unwrap().kind, "cli_failed");
    let alerts = world
        .store
        .inbox(
            None,
            &Inbox::Outpost("o1".to_owned()),
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    let alert = &alerts.first().unwrap().1;
    assert!(alert.body.contains("claude-code") && alert.body.contains("--permission-mode"));
    id
}

#[test]
fn a_missing_flag_waits_for_the_pinned_repair_even_when_the_done_precedes_it() {
    use jidoka_factory_store::{AgentPin, Failures, Fleet};
    let mut world = world();
    let pin = |agent: &str, tool: &str| AgentPin {
        agent: agent.to_owned(),
        tool: tool.to_owned(),
        version: "1.2.3".to_owned(),
    };
    let mut claude = pin("claude-code", "claude");
    let codex = pin("codex", "codex");
    world
        .store
        .set_agent_pins(&[claude.clone(), codex.clone()], 1)
        .unwrap();
    let first = world.store.agent_pins().unwrap().revision;
    advertise_pinned(&world, first);
    let worker = WorkerId("triage-p-1".to_owned());
    world.store.bind(&worker, "o1", "a").unwrap();
    let result = |pin: &AgentPin, revision: i64, outcome: &str| {
        serde_json::json!({
            "kind": "provisioned", "host": "a", "agent": pin.agent, "revision": revision,
            "tool": pin.tool, "version": pin.version, "outcome": outcome, "duration_ms": 400,
            "flag": (outcome == "cli_failed").then_some("--permission-mode")
        })
        .to_string()
    };
    world.report("provisioned", &result(&claude, first, "cli_failed"));
    let id = assert_incompatible(&world);
    world.report("host_clear", r#"{"host":"a"}"#);
    assert!(
        world
            .store
            .hosts()
            .unwrap()
            .iter()
            .all(|h| h.faulty_since.is_none())
    );
    assert!(world.store.worker_standing(&worker).unwrap().unwrap().1);
    let why = world.done(&worker.0, "dev");
    assert!(why.first().unwrap().contains(&format!("Failure {}", id.0)));
    assert!(world.store.course("p#1").unwrap().is_none());

    let stale = result(&claude, first, "installed");
    claude.version = "1.2.4".to_owned();
    world
        .store
        .set_agent_pins(&[claude.clone(), codex.clone()], 2)
        .unwrap();
    let next = world.store.agent_pins().unwrap().revision;
    world.report("provisioned", &stale);
    world.report("provisioned", &result(&codex, next, "install_failed"));
    assert_eq!(
        world
            .store
            .provisioning_failure("o1", "claude-code")
            .unwrap(),
        Some(id)
    );
    world.report("provisioned", &result(&claude, next, "installed"));
    assert!(world.store.course("p#1").unwrap().is_none());
    advertise_pinned(&world, next);
    let (skipped, error) = world.driver.pass();
    assert!(
        skipped.is_empty() && error.is_none(),
        "{skipped:?} {error:?}"
    );
    assert_eq!(world.stands(), at("plan"));
    assert_eq!(world.store.kinds("o1").unwrap(), ["claude-code"]);
    let open = open_failures(&world);
    assert_eq!(open.len(), 1);
    assert_eq!(open.first().unwrap().kind, "install_failed");
    world.store.set_agent_pins(&[claude], 3).unwrap();
    assert_eq!(open_failures(&world).len(), 0);
}

fn host_of(world: &World, worker: &str) -> Option<String> {
    use jidoka_factory_store::Fleet;
    world
        .store
        .bound()
        .unwrap()
        .into_iter()
        .find(|bound| bound.worker.0 == worker)
        .and_then(|bound| bound.host)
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
    use jidoka_factory_store::Fleet;
    let mut world = world();
    world.driver = world.driver.with_branches(Arc::new(StableBranch));
    two_hosts(&world);
    world.done("triage-p-1", "dev");
    let planner = world.latest("planner");
    assert_eq!(host_of(&world, &planner).as_deref(), Some("a"));

    // The fault of a has passed the fast threshold; the Developer must go on b.
    world.store.set_fault("o1", "a", Some(1)).unwrap();
    world.done(&planner, "planned");
    let developer = world.latest("developer");
    assert_eq!(host_of(&world, &developer).as_deref(), Some("b"));

    // Neither Host can take the Reviewer, even if the outgoing slot could be reused.
    world.store.set_fault("o1", "b", Some(1)).unwrap();
    let waited = world.done_at_head(&developer, "done");
    assert_eq!(
        waited,
        ["no Host of the Outpost takes new work of the reviewer Role"]
    );
    assert_eq!(world.stands(), at("develop"));

    // The Planner's slot was released by acceptance; after the fault of a clears the Reviewer goes there.
    world.store.set_fault("o1", "a", None).unwrap();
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

/// Bob adopts `p` and owns `o0` to `o3`; `q` and `o2` are Eve's when she needs her own route.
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
            directory.adopt(
                if o2_is_eve { eve } else { bob },
                &ProjectId("q".to_owned()),
            )?;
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
        let mut world = world_owned(o2 == "no access");
        world.driver = Driver::new(
            Arc::clone(&world.store),
            vec!["o1".to_owned(), "o2".to_owned(), "o3".to_owned()],
        );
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
            .and_then(|bound| bound.host.map(|host| (bound.outpost, host)));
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
    let mut world = world_owned(true);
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
