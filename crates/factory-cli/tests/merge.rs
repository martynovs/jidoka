//! Integration tests for ADR 0015 Intent reconciliation, Status comment upsert, Input comment polling, and merge-gate evaluation.

#![expect(
    clippy::unwrap_used,
    clippy::unwrap_in_result,
    reason = "test assertions"
)]

use std::collections::BTreeSet;
use std::sync::Mutex;

use jidoka_domain::intent::{IntentKind, VisibleId};
use jidoka_domain::merge::{
    CheckConclusion, CheckRun, CiMode, MergeConfig, MergeDecision, MergeMethod, RepoRules,
};
use jidoka_factory_cli::intents::{IntentError, Outcome, execute};
use jidoka_factory_cli::merge::{
    InputPoll, STATUS_MARKER, StatusUpdate, evaluate_merge, poll_inputs, upsert_status_comment,
};
use jidoka_factory_store::{ForgeIntent, Inbox, Intents as _, Kind, MessageId, Messages as _};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge::{Comment, Error, Forge, Issue, MergeRequest, MergeRequestState, Repo};

#[derive(Default)]
struct State {
    issues: Vec<Issue>,
    comments: Vec<Comment>,
    mrs: Vec<MergeRequest>,
    checks: Vec<CheckRun>,
    rules: Option<RepoRules>,
    writes: usize,
}

struct FakeForge(Mutex<State>);

impl FakeForge {
    fn new() -> Self {
        Self(Mutex::new(State {
            rules: Some(RepoRules {
                default_branch: "main".to_owned(),
                allowed_merge_methods: vec![MergeMethod::Squash],
                required_checks: vec!["ci".to_owned()],
                require_up_to_date: true,
                require_signed_commits: false,
            }),
            ..State::default()
        }))
    }
}

impl Forge for FakeForge {
    fn open_issues(&self, _: &Repo) -> Result<Vec<Issue>, Error> {
        Ok(self.0.lock().unwrap().issues.clone())
    }
    fn create_issue(&self, _: &Repo, title: &str, body: &str) -> Result<Issue, Error> {
        let mut s = self.0.lock().unwrap();
        s.writes += 1;
        let issue = Issue {
            number: u64::try_from(s.issues.len() + 1).unwrap(),
            title: title.to_owned(),
            body: body.to_owned(),
            labels: vec![],
            open: true,
        };
        s.issues.push(issue.clone());
        Ok(issue)
    }
    fn comment(&self, _: &Repo, _: u64, body: &str) -> Result<(), Error> {
        let mut s = self.0.lock().unwrap();
        s.writes += 1;
        let id = u64::try_from(s.comments.len() + 1).unwrap();
        s.comments.push(Comment {
            id,
            author: "jidoka-bot".to_owned(),
            body: body.to_owned(),
        });
        Ok(())
    }
    fn set_labels(&self, _: &Repo, _: u64, _: &[String]) -> Result<(), Error> {
        Ok(())
    }
    fn close(&self, _: &Repo, _: u64) -> Result<(), Error> {
        Ok(())
    }
    fn read_file(&self, _: &Repo, _: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }
    fn open_merge_request(
        &self,
        _: &Repo,
        head_branch: &str,
        base_branch: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<MergeRequest, Error> {
        let mut s = self.0.lock().unwrap();
        s.writes += 1;
        let mr = MergeRequest {
            number: u64::try_from(s.mrs.len() + 1).unwrap(),
            title: title.to_owned(),
            body: body.to_owned(),
            head_branch: head_branch.to_owned(),
            base_branch: base_branch.to_owned(),
            head_sha: "deadbeef".to_owned(),
            draft,
            state: MergeRequestState::Open,
        };
        s.mrs.push(mr.clone());
        Ok(mr)
    }
    fn find_merge_request(
        &self,
        _: &Repo,
        head_branch: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .mrs
            .iter()
            .find(|m| m.state == MergeRequestState::Open && m.head_branch == head_branch)
            .cloned())
    }
    fn merge_request(&self, _: &Repo, number: u64) -> Result<MergeRequest, Error> {
        self.0
            .lock()
            .unwrap()
            .mrs
            .iter()
            .find(|m| m.number == number)
            .cloned()
            .ok_or_else(|| Error::NotFound("mr".to_owned()))
    }
    fn mark_ready(&self, _: &Repo, number: u64) -> Result<(), Error> {
        if let Some(mr) = self
            .0
            .lock()
            .unwrap()
            .mrs
            .iter_mut()
            .find(|m| m.number == number)
        {
            mr.draft = false;
        }
        Ok(())
    }
    fn merge(&self, _: &Repo, number: u64, sha: &str, _: MergeMethod) -> Result<(), Error> {
        let mut s = self.0.lock().unwrap();
        let Some(mr) = s.mrs.iter_mut().find(|m| m.number == number) else {
            return Err(Error::NotFound("mr".to_owned()));
        };
        if mr.head_sha != sha {
            return Err(Error::Conflict("sha mismatch".to_owned()));
        }
        mr.state = MergeRequestState::Merged;
        s.writes += 1;
        Ok(())
    }
    fn list_comments(&self, _: &Repo, _: u64) -> Result<Vec<Comment>, Error> {
        Ok(self.0.lock().unwrap().comments.clone())
    }
    fn update_comment(&self, _: &Repo, _: u64, comment_id: u64, body: &str) -> Result<(), Error> {
        let mut s = self.0.lock().unwrap();
        if let Some(c) = s.comments.iter_mut().find(|c| c.id == comment_id) {
            body.clone_into(&mut c.body);
        }
        Ok(())
    }
    fn repo_rules(&self, _: &Repo) -> Result<RepoRules, Error> {
        Ok(self.0.lock().unwrap().rules.clone().unwrap())
    }
    fn check_runs(&self, _: &Repo, _: &str) -> Result<Vec<CheckRun>, Error> {
        Ok(self.0.lock().unwrap().checks.clone())
    }
    fn merge_request_files(&self, _: &Repo, _: u64) -> Result<Vec<String>, Error> {
        Ok(Vec::new())
    }
    fn branch_head_tree(&self, _: &Repo, _: &str) -> Result<Option<String>, Error> {
        Ok(None)
    }
}

fn repo() -> Repo {
    Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    }
}

#[test]
fn intents_reconcile_before_send_without_duplicates() {
    let store = Sqlite::memory().unwrap();
    let forge = FakeForge::new();
    let r = repo();

    // 1. CreateIssue: sent once, retried -> reconciled.
    let issue_intent = ForgeIntent {
        id: "i-issue".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::CreateIssue,
        target: "acme/widgets".to_owned(),
        visible_id: VisibleId::from_u32(0x11_2233),
        body: r#"{"title":"Repair main","body":"/close\nFixes #9"}"#.to_owned(),
        decided_at: 10,
        completed_at: None,
    };
    assert_eq!(
        execute(&store, &forge, &r, &issue_intent, 11).unwrap(),
        Outcome::Sent
    );
    assert!(forge.0.lock().unwrap().issues[0].body.contains("`/close`"));
    assert_eq!(
        execute(&store, &forge, &r, &issue_intent, 12).unwrap(),
        Outcome::Reconciled
    );
    assert_eq!(forge.0.lock().unwrap().issues.len(), 1);

    // 2. Comment: sent once, retried -> reconciled.
    let comment_intent = ForgeIntent {
        id: "i-comment".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::Comment,
        target: "1".to_owned(),
        visible_id: VisibleId::from_u32(0xAA_BBCC),
        body: "All checks passed.".to_owned(),
        decided_at: 20,
        completed_at: None,
    };
    assert_eq!(
        execute(&store, &forge, &r, &comment_intent, 21).unwrap(),
        Outcome::Sent
    );
    assert_eq!(
        execute(&store, &forge, &r, &comment_intent, 22).unwrap(),
        Outcome::Reconciled
    );
    assert_eq!(forge.0.lock().unwrap().comments.len(), 1);

    // 3. OpenMergeRequest: sent once, retried -> reconciled.
    let mr_intent = ForgeIntent {
        id: "i-mr".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::OpenMergeRequest,
        target: "ji/feat/1".to_owned(),
        visible_id: VisibleId::from_u32(0xDD_EEFF),
        body: r#"{"base_branch":"main","title":"Feat 1","body":"Desc","draft":true}"#.to_owned(),
        decided_at: 30,
        completed_at: None,
    };
    assert_eq!(
        execute(&store, &forge, &r, &mr_intent, 31).unwrap(),
        Outcome::Sent
    );
    assert_eq!(
        execute(&store, &forge, &r, &mr_intent, 32).unwrap(),
        Outcome::Reconciled
    );
    assert_eq!(forge.0.lock().unwrap().mrs.len(), 1);

    // 4. Merge: sent once, retried -> reconciled.
    let merge_intent = ForgeIntent {
        id: "i-merge".to_owned(),
        project: "widgets".to_owned(),
        kind: IntentKind::Merge,
        target: "1".to_owned(),
        visible_id: VisibleId::from_u32(0x01_0203),
        body: r#"{"expected_head_sha":"deadbeef","method":"squash"}"#.to_owned(),
        decided_at: 40,
        completed_at: None,
    };
    assert_eq!(
        execute(&store, &forge, &r, &merge_intent, 41).unwrap(),
        Outcome::Sent
    );
    assert_eq!(
        execute(&store, &forge, &r, &merge_intent, 42).unwrap(),
        Outcome::Reconciled
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), vec![]);

    // Invalid target is rejected as IntentError::Invalid; Display/From impls format cleanly.
    let bad = ForgeIntent {
        id: "i-bad".to_owned(),
        target: "not-a-number".to_owned(),
        ..comment_intent
    };
    let err = execute(&store, &forge, &r, &bad, 50).unwrap_err();
    assert!(matches!(err, IntentError::Invalid(_)));
    assert!(err.to_string().contains("invalid intent"));
    assert!(
        IntentError::from(jidoka_factory_store::Error::Storage("db".to_owned()))
            .to_string()
            .contains("store:")
    );
    assert!(
        IntentError::from(Error::NotFound("mr".to_owned()))
            .to_string()
            .contains("forge:")
    );
}

#[test]
fn status_comment_upserts_inputs_route_and_merge_evaluates() {
    let store = Sqlite::memory().unwrap();
    let forge = FakeForge::new();
    let r = repo();
    forge
        .open_merge_request(&r, "ji/feat/2", "main", "Feat 2", "Body", false)
        .unwrap();

    // Status comment created on first call, updated in place on second call.
    upsert_status_comment(
        &store,
        &forge,
        &r,
        &StatusUpdate {
            project: "widgets",
            number: 1,
            body: "Step: review",
            intent_id: "status-1",
            visible_id: VisibleId::from_u32(0x12_3456),
            now_ms: 100,
        },
    )
    .unwrap();
    upsert_status_comment(
        &store,
        &forge,
        &r,
        &StatusUpdate {
            project: "widgets",
            number: 1,
            body: &format!("Step: merge\n\n{STATUS_MARKER}"),
            intent_id: "status-2",
            visible_id: VisibleId::from_u32(0x65_4321),
            now_ms: 200,
        },
    )
    .unwrap();
    assert_eq!(forge.0.lock().unwrap().comments.len(), 1);
    assert!(
        forge.0.lock().unwrap().comments[0]
            .body
            .contains("Step: merge")
    );
}

#[test]
fn inputs_route_to_active_role_or_human_and_coordinator_and_merge_evaluates() {
    let store = Sqlite::memory().unwrap();
    let forge = FakeForge::new();
    let r = repo();
    forge
        .open_merge_request(&r, "ji/feat/2", "main", "Feat 2", "Body", false)
        .unwrap();

    // Poll comments: ignore bot and unauthorized users, deliver write/admin user as Input.
    {
        let mut s = forge.0.lock().unwrap();
        s.comments.push(Comment {
            id: 10,
            author: "stranger".to_owned(),
            body: "drive-by".to_owned(),
        });
        s.comments.push(Comment {
            id: 11,
            author: "alice".to_owned(),
            body: "Please rename foo".to_owned(),
        });
        s.comments.push(Comment {
            id: 12,
            author: "alice".to_owned(),
            body: "Also check docs".to_owned(),
        });
    }
    let allowed = BTreeSet::from(["alice".to_owned()]);
    let mut seen = BTreeSet::new();
    let delivered = poll_inputs(
        &store,
        &forge,
        &r,
        &InputPoll {
            project: "widgets",
            issue_id: "widgets#2",
            number: 1,
            active_role: Some("developer"),
            bot_login: "jidoka-bot",
            allowed_authors: &allowed,
            now_ms: 300,
        },
        &mut seen,
    )
    .unwrap();
    assert_eq!(delivered.len(), 2);
    let agent_msgs = store
        .inbox(
            Some("widgets"),
            &Inbox::Agent {
                issue: "widgets#2".to_owned(),
                role: "developer".to_owned(),
            },
            false,
            MessageId(0),
            10,
        )
        .unwrap();
    assert_eq!(agent_msgs.len(), 2);
    assert_eq!(agent_msgs[0].1.kind, Kind::Input);

    // When active_role is None, new Inputs go to both Human and Coordinator Inboxes.
    forge.0.lock().unwrap().comments.push(Comment {
        id: 13,
        author: "alice".to_owned(),
        body: "Needs human + coord".to_owned(),
    });
    let both = poll_inputs(
        &store,
        &forge,
        &r,
        &InputPoll {
            project: "widgets",
            issue_id: "widgets#2",
            number: 1,
            active_role: None,
            bot_login: "jidoka-bot",
            allowed_authors: &allowed,
            now_ms: 400,
        },
        &mut seen,
    )
    .unwrap();
    assert_eq!(both.len(), 2);

    // Merge evaluation: Ready once CI passes and open_inputs == 0.
    forge.0.lock().unwrap().checks.push(CheckRun {
        name: "ci".to_owned(),
        conclusion: CheckConclusion::Pass,
        completed_at_ms: 500,
    });
    let cfg = MergeConfig {
        ci_mode: CiMode::Forge,
        repair_mode: None,
        merge_method: Some(MergeMethod::Squash),
    };
    let (_, decision) = evaluate_merge(&forge, &r, 1, &cfg, true, 0).unwrap();
    assert_eq!(forge.merge_request_files(&r, 1).unwrap().len(), 0);
    assert_eq!(
        decision,
        MergeDecision::Ready {
            method: MergeMethod::Squash
        }
    );
}

fn sample_merge_forge() -> FakeForge {
    let forge = FakeForge::new();
    let mut s = forge.0.lock().unwrap();
    s.mrs.push(MergeRequest {
        number: 1,
        head_branch: "ji/feat/1".to_owned(),
        base_branch: "main".to_owned(),
        head_sha: "sha1".to_owned(),
        draft: false,
        state: MergeRequestState::Open,
        title: "Feat".to_owned(),
        body: String::new(),
    });
    s.rules = Some(RepoRules {
        default_branch: "main".to_owned(),
        allowed_merge_methods: vec![MergeMethod::Squash],
        required_checks: vec!["ci".to_owned()],
        require_up_to_date: true,
        require_signed_commits: false,
    });
    drop(s);
    forge
}

#[test]
fn poll_merge_checks_dedups_failures_and_handles_action_required() {
    use jidoka_domain::merge::CheckPollTracker;
    use jidoka_factory_cli::merge::{MergePoll, MergePollOutcome, poll_merge_checks};
    use jidoka_factory_store::Store as _;

    let store = Sqlite::memory().unwrap();
    let forge = sample_merge_forge();
    let r = repo();
    let check = |conclusion, completed_at_ms| CheckRun {
        name: "ci".to_owned(),
        conclusion,
        completed_at_ms,
    };
    // Superseded older Fail + newer Pass -> Ready!
    forge.0.lock().unwrap().checks = vec![
        check(CheckConclusion::Fail, 10),
        check(CheckConclusion::Pass, 20),
    ];
    let cfg = MergeConfig {
        ci_mode: CiMode::Forge,
        repair_mode: None,
        merge_method: Some(MergeMethod::Squash),
    };
    let mut tracker = CheckPollTracker::default();
    let poll = MergePoll {
        project: "widgets",
        number: 1,
        config: &cfg,
        up_to_date: true,
        open_inputs: 0,
        now_ms: 100,
    };
    assert_eq!(
        poll_merge_checks(&store, &forge, &r, &poll, &mut tracker).unwrap(),
        MergePollOutcome::Decision(MergeDecision::Ready {
            method: MergeMethod::Squash
        })
    );

    // Failing check on sha1 -> reported once, then deduplicated on repeat poll.
    forge.0.lock().unwrap().checks = vec![check(CheckConclusion::Fail, 30)];
    assert!(matches!(
        poll_merge_checks(&store, &forge, &r, &poll, &mut tracker).unwrap(),
        MergePollOutcome::Decision(MergeDecision::ReturnToDevelopment { .. })
    ));
    assert_eq!(
        poll_merge_checks(&store, &forge, &r, &poll, &mut tracker).unwrap(),
        MergePollOutcome::FailuresAlreadyReported {
            head_sha: "sha1".to_owned()
        }
    );

    // ACTION_REQUIRED on sha2 -> emits checks_awaiting_approval Event + human Inbox Handoff once.
    {
        let mut s = forge.0.lock().unwrap();
        s.mrs[0].head_sha = "sha2".to_owned();
        s.checks = vec![check(CheckConclusion::ActionRequired, 40)];
    }
    let first = poll_merge_checks(&store, &forge, &r, &poll, &mut tracker).unwrap();
    assert!(matches!(
        first,
        MergePollOutcome::WaitingForApproval {
            handoff_id: Some(_),
            ..
        }
    ));
    let second = poll_merge_checks(&store, &forge, &r, &poll, &mut tracker).unwrap();
    assert!(matches!(
        second,
        MergePollOutcome::WaitingForApproval {
            handoff_id: None,
            ..
        }
    ));
    assert!(
        store
            .events(0, 100)
            .unwrap()
            .iter()
            .any(|e| e.kind == "checks_awaiting_approval" && e.body.contains("sha2"))
    );

    // Stale branch return is NOT deduplicated by CheckPollTracker.
    let stale_poll = MergePoll {
        up_to_date: false,
        ..poll
    };
    for _ in 0..2 {
        assert!(matches!(
            poll_merge_checks(&store, &forge, &r, &stale_poll, &mut tracker).unwrap(),
            MergePollOutcome::Decision(MergeDecision::ReturnToDevelopment { .. })
        ));
    }
}
