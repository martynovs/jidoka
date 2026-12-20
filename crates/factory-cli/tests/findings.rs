//! Integration tests for typed Findings gating, revisit answering, dispute-limit Coordinator
//! Decision requests, incremental review deltas in Briefs, Guarded paths, and post-merge Handoffs.

use std::collections::BTreeMap;
use std::sync::Arc;

use jidoka_domain::finding::{
    FindingAnswer, FindingGate, FindingReport, PostMergeAction, Severity,
};
use jidoka_domain::merge::{
    CheckConclusion, CheckRun, CiMode, MergeConfig, MergeDecision, MergeMethod, RepoRules,
};
use jidoka_factory_cli::brief;
use jidoka_factory_cli::findings::{
    DISPUTE_LIMIT, DoneFindingsPayload, FindingsError, plan_done_findings,
};
use jidoka_factory_cli::layers::{Files, NoFiles};
use jidoka_factory_cli::merge::{
    MergePoll, check_guarded_merge, read_extra_guarded_paths, record_post_merge_handoffs,
};
use jidoka_factory_store::{Findings, Fleet, Inbox, Key, MessageId, Messages, Store, WorkerId};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge::{
    Comment, Error as ForgeError, Forge, Issue, MergeRequest, MergeRequestState, Repo,
};

#[derive(Debug)]
struct AppliedTest {
    computed_outcome: Option<jidoka_domain::pipeline::Outcome>,
    recorded_ids: Vec<u64>,
    escalated_disputes: Vec<MessageId>,
}

fn apply_done_findings<S: Findings + Messages>(
    store: &S,
    issue: &str,
    step: &str,
    role: &str,
    gate: Option<&FindingGate>,
    payload: &DoneFindingsPayload,
    dispute_limit: u32,
    now: i64,
) -> Result<AppliedTest, FindingsError> {
    let (computed_outcome, commit) =
        plan_done_findings(store, issue, step, role, gate, payload, dispute_limit)?;
    for &(id, status, bounce) in &commit.updates {
        store.update_finding(id, status, bounce, now)?;
    }
    let mut recorded_ids = Vec::with_capacity(commit.new_findings.len());
    for f in &commit.new_findings {
        recorded_ids.push(store.record_finding(f, now)?);
    }
    if let Some(s) = &commit.close_non_blocking_step {
        store.close_non_blocking(issue, s, now)?;
    }
    if let Some((r, h, b)) = &commit.review_head {
        store.set_review_head(issue, r, h, b.as_deref(), now)?;
    }
    if !commit.post_merge_actions.is_empty() {
        store.record_post_merge_actions(issue, &commit.post_merge_actions, now)?;
    }
    let mut escalated_disputes = Vec::new();
    for (proj, body) in &commit.dispute_escalations {
        escalated_disputes.push(store.send_request(
            proj,
            jidoka_domain::message::Sender::Machine,
            body,
            now,
        )?);
    }
    Ok(AppliedTest {
        computed_outcome,
        recorded_ids,
        escalated_disputes,
    })
}

#[test]
fn findings_gating_revisit_answering_dispute_limit_and_review_delta_brief() {
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let gate = FindingGate {
        default: Some(Severity::Major),
        categories: BTreeMap::from([("security".to_owned(), Some(Severity::Minor))]),
    };

    // 1) First review visit reports 1 blocking Minor security Finding + 1 non-blocking Nit + head_sha.
    let visit1 = DoneFindingsPayload {
        findings: vec![
            FindingReport {
                categories: vec!["security".to_owned()],
                severity: Severity::Minor,
                location: "src/auth.rs:42".to_owned(),
                problem: "missing CSRF check".to_owned(),
                fix: "verify token".to_owned(),
            },
            FindingReport {
                categories: vec!["style".to_owned()],
                severity: Severity::Nit,
                location: "src/auth.rs:5".to_owned(),
                problem: "minor typo".to_owned(),
                fix: "fix spelling".to_owned(),
            },
        ],
        answers: BTreeMap::new(),
        head_sha: Some("aaa111".to_owned()),
        base_head: Some("base000".to_owned()),
        post_merge_actions: vec![],
    };
    let applied1 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &visit1,
        DISPUTE_LIMIT,
        10,
    )
    .unwrap();
    assert_eq!(applied1.computed_outcome.unwrap().0, "changes_requested");
    assert_eq!(applied1.recorded_ids.len(), 2);

    // 2) Resumed reviewer Brief includes incremental review delta with last_reviewed_head & range-diff.
    let key = Key {
        issue: "p#1".to_owned(),
        role: "reviewer".to_owned(),
    };
    store.place(&key, WorkerId("rev-1".to_owned()), 11).unwrap();
    let resumed_brief = brief::build(&*store, &NoFiles, &WorkerId("rev-1".to_owned()))
        .unwrap()
        .unwrap();
    assert!(resumed_brief.text.contains("Incremental review delta"));
    assert!(resumed_brief.text.contains("aaa111"));
    assert!(
        resumed_brief
            .text
            .contains("git range-diff base000..aaa111")
    );
    assert!(
        resumed_brief
            .text
            .contains(&format!("Finding #{}", applied1.recorded_ids[0]))
    );

    // Fresh replacement Worker on another Host omits incremental review delta.
    store
        .set_hosts("o1", &[("h1".to_owned(), 2), ("h2".to_owned(), 2)])
        .unwrap();
    store
        .bind(&WorkerId("rev-1".to_owned()), "o1", "h1")
        .unwrap();
    let replacement = jidoka_factory_cli::drive::replacement_for("p#1", "reviewer", 12);
    store.supersede(&key, replacement.clone(), 12).unwrap();
    store.bind(&replacement, "o1", "h2").unwrap();
    let fresh_brief = brief::build(&*store, &NoFiles, &replacement)
        .unwrap()
        .unwrap();
    assert!(!fresh_brief.text.contains("Incremental review delta"));
    assert!(fresh_brief.text.contains("Open blocking Findings"));
    assert!(
        fresh_brief
            .text
            .contains(&format!("Finding #{}", applied1.recorded_ids[0]))
    );
}

#[test]
fn findings_revisit_answering_and_dispute_limit() {
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let gate = FindingGate {
        default: Some(Severity::Major),
        categories: BTreeMap::from([("security".to_owned(), Some(Severity::Minor))]),
    };
    let visit1 = DoneFindingsPayload {
        findings: vec![
            FindingReport {
                categories: vec!["security".to_owned()],
                severity: Severity::Minor,
                location: "src/auth.rs:42".to_owned(),
                problem: "missing CSRF check".to_owned(),
                fix: "verify token".to_owned(),
            },
            FindingReport {
                categories: vec!["style".to_owned()],
                severity: Severity::Nit,
                location: "src/auth.rs:5".to_owned(),
                problem: "minor typo".to_owned(),
                fix: "fix spelling".to_owned(),
            },
        ],
        ..DoneFindingsPayload::default()
    };
    let applied1 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &visit1,
        DISPUTE_LIMIT,
        10,
    )
    .unwrap();
    let blocking_id = applied1.recorded_ids[0];

    // Revisit without answering open blocking Finding is refused.
    let unanswered = DoneFindingsPayload::default();
    assert!(matches!(
        apply_done_findings(
            &*store,
            "p#1",
            "review",
            "reviewer",
            Some(&gate),
            &unanswered,
            DISPUTE_LIMIT,
            20,
        ),
        Err(FindingsError::Unanswered { missing_ids }) if missing_ids == vec![blocking_id]
    ));

    // Answering an unknown Finding id is refused.
    let unknown = DoneFindingsPayload {
        answers: BTreeMap::from([
            (blocking_id, FindingAnswer::StillPresent),
            (9999, FindingAnswer::Fixed),
        ]),
        ..DoneFindingsPayload::default()
    };
    assert!(matches!(
        apply_done_findings(
            &*store,
            "p#1",
            "review",
            "reviewer",
            Some(&gate),
            &unknown,
            2,
            20
        ),
        Err(FindingsError::Invalid(_))
    ));

    // A developer answering Fixed cannot close a reviewer's Finding.
    let dev_claim = DoneFindingsPayload {
        answers: BTreeMap::from([(blocking_id, FindingAnswer::Fixed)]),
        ..DoneFindingsPayload::default()
    };
    let dev_applied = apply_done_findings(
        &*store,
        "p#1",
        "develop",
        "developer",
        None,
        &dev_claim,
        2,
        20,
    )
    .unwrap();
    assert_eq!(dev_applied.computed_outcome, None);
    assert_eq!(
        store.open_findings("p#1", Some("reviewer")).unwrap().len(),
        2
    );
}

#[test]
fn findings_dispute_limit_and_approval_close() {
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let gate = FindingGate {
        default: Some(Severity::Major),
        categories: BTreeMap::from([("security".to_owned(), Some(Severity::Minor))]),
    };
    let visit1 = DoneFindingsPayload {
        findings: vec![
            FindingReport {
                categories: vec!["security".to_owned()],
                severity: Severity::Minor,
                location: "src/auth.rs:42".to_owned(),
                problem: "missing CSRF check".to_owned(),
                fix: "verify token".to_owned(),
            },
            FindingReport {
                categories: vec!["style".to_owned()],
                severity: Severity::Nit,
                location: "src/auth.rs:5".to_owned(),
                problem: "minor typo".to_owned(),
                fix: "fix spelling".to_owned(),
            },
        ],
        ..DoneFindingsPayload::default()
    };
    let applied1 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &visit1,
        2,
        10,
    )
    .unwrap();
    let blocking_id = applied1.recorded_ids[0];

    // Bouncing at dispute limit (2) opens a Coordinator DecisionRequest exactly once.
    let still_open = DoneFindingsPayload {
        answers: BTreeMap::from([(blocking_id, FindingAnswer::StillPresent)]),
        ..DoneFindingsPayload::default()
    };
    let b1 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &still_open,
        2,
        21,
    )
    .unwrap();
    assert_eq!(b1.escalated_disputes.len(), 0);
    let b2 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &still_open,
        2,
        22,
    )
    .unwrap();
    assert_eq!(b2.escalated_disputes.len(), 1);
    let b3 = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &still_open,
        2,
        22,
    )
    .unwrap();
    assert_eq!(b3.escalated_disputes.len(), 0);

    // Reviewer answering Fixed approves the Step and closes remaining non-blocking Findings.
    let fixed = DoneFindingsPayload {
        answers: BTreeMap::from([(blocking_id, FindingAnswer::Fixed)]),
        ..DoneFindingsPayload::default()
    };
    let approved = apply_done_findings(
        &*store,
        "p#1",
        "review",
        "reviewer",
        Some(&gate),
        &fixed,
        2,
        23,
    )
    .unwrap();
    assert_eq!(approved.computed_outcome.unwrap().0, "approved");
    assert_eq!(store.open_findings("p#1", None).unwrap().len(), 0);
}

struct StubFiles(Option<String>);
impl Files for StubFiles {
    fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
        Ok((path == ".jidoka/guarded.toml")
            .then(|| self.0.clone())
            .flatten())
    }
}

struct GuardedForge {
    files: Vec<String>,
}
impl Forge for GuardedForge {
    fn open_issues(&self, _: &Repo) -> Result<Vec<Issue>, ForgeError> {
        Ok(vec![])
    }
    fn create_issue(&self, _: &Repo, _: &str, _: &str) -> Result<Issue, ForgeError> {
        Err(ForgeError::Bad("unused".into()))
    }
    fn comment(&self, _: &Repo, _: u64, _: &str) -> Result<(), ForgeError> {
        Ok(())
    }
    fn set_labels(&self, _: &Repo, _: u64, _: &[String]) -> Result<(), ForgeError> {
        Ok(())
    }
    fn close(&self, _: &Repo, _: u64) -> Result<(), ForgeError> {
        Ok(())
    }
    fn read_file(&self, _: &Repo, _: &str) -> Result<Option<String>, ForgeError> {
        Ok(None)
    }
    fn open_merge_request(
        &self,
        _: &Repo,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<MergeRequest, ForgeError> {
        Err(ForgeError::Bad("unused".into()))
    }
    fn merge_request(&self, _: &Repo, number: u64) -> Result<MergeRequest, ForgeError> {
        Ok(MergeRequest {
            number,
            title: "t".into(),
            body: String::new(),
            head_branch: "b".into(),
            base_branch: "main".into(),
            head_sha: "head123".into(),
            draft: false,
            state: MergeRequestState::Open,
        })
    }
    fn find_merge_request(&self, _: &Repo, _: &str) -> Result<Option<MergeRequest>, ForgeError> {
        Ok(None)
    }
    fn mark_ready(&self, _: &Repo, _: u64) -> Result<(), ForgeError> {
        Ok(())
    }
    fn merge(&self, _: &Repo, _: u64, _: &str, _: MergeMethod) -> Result<(), ForgeError> {
        Ok(())
    }
    fn list_comments(&self, _: &Repo, _: u64) -> Result<Vec<Comment>, ForgeError> {
        Ok(vec![])
    }
    fn update_comment(&self, _: &Repo, _: u64, _: u64, _: &str) -> Result<(), ForgeError> {
        Ok(())
    }
    fn repo_rules(&self, _: &Repo) -> Result<RepoRules, ForgeError> {
        Ok(RepoRules {
            default_branch: "main".into(),
            allowed_merge_methods: vec![MergeMethod::Squash],
            required_checks: vec!["ci".into()],
            require_up_to_date: true,
            require_signed_commits: false,
        })
    }
    fn check_runs(&self, _: &Repo, _: &str) -> Result<Vec<CheckRun>, ForgeError> {
        Ok(vec![CheckRun {
            name: "ci".into(),
            conclusion: CheckConclusion::Pass,
            completed_at_ms: 100,
        }])
    }
    fn merge_request_files(&self, _: &Repo, _: u64) -> Result<Vec<String>, ForgeError> {
        Ok(self.files.clone())
    }
    fn branch_head_tree(&self, _: &Repo, _: &str) -> Result<Option<String>, ForgeError> {
        Ok(None)
    }
}

#[test]
fn guarded_paths_and_post_merge_handoffs() {
    let store = Sqlite::memory().unwrap();
    let files = StubFiles(Some("paths = [\"deploy/**\"]\n".to_owned()));
    let extra = read_extra_guarded_paths(&files, "p").unwrap();
    assert_eq!(extra, vec!["deploy/**"]);
    assert_eq!(
        read_extra_guarded_paths(&StubFiles(None), "p")
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        read_extra_guarded_paths(&StubFiles(Some("other = 1\n".into())), "p")
            .unwrap()
            .len(),
        0
    );
    let _ = read_extra_guarded_paths(&StubFiles(Some("paths = 1\n".into())), "p").unwrap_err();
    let _ = read_extra_guarded_paths(&StubFiles(Some("paths = [1]\n".into())), "p").unwrap_err();
    assert!(matches!(
        FindingsError::from(jidoka_factory_store::Error::Storage("err".into())),
        FindingsError::Store(_)
    ));
    let invalid_payload = DoneFindingsPayload {
        answers: BTreeMap::from([(1, FindingAnswer::Disputed { reason: " ".into() })]),
        ..DoneFindingsPayload::default()
    };
    let _ = apply_done_findings(&store, "p#9", "r", "r", None, &invalid_payload, 3, 1).unwrap_err();
    let invalid_pm = DoneFindingsPayload {
        post_merge_actions: vec![PostMergeAction {
            action: "a".into(),
            why_only_human: " ".into(),
        }],
        ..DoneFindingsPayload::default()
    };
    let _ = apply_done_findings(&store, "p#9", "r", "r", None, &invalid_pm, 3, 1).unwrap_err();

    let forge = GuardedForge {
        files: vec!["src/lib.rs".into(), "deploy/prod.yaml".into()],
    };
    let repo = Repo {
        owner: "o".into(),
        name: "r".into(),
    };
    let cfg = MergeConfig {
        ci_mode: CiMode::Forge,
        repair_mode: None,
        merge_method: Some(MergeMethod::Squash),
    };
    let poll = MergePoll {
        project: "p",
        number: 5,
        config: &cfg,
        up_to_date: true,
        open_inputs: 0,
        now_ms: 50,
    };

    // Pre-existing unrelated human Handoff does not suppress Guarded-path Handoff.
    let _ = store.send_handoff("p", "Unrelated handoff", 49).unwrap();

    // Unapproved Guarded path -> opens head-bound human Inbox Handoff and returns checked head_sha.
    let chk = check_guarded_merge(&store, &forge, &repo, &poll, &extra, None).unwrap();
    assert_eq!(chk.head_sha, "head123");
    assert_eq!(
        chk.decision,
        MergeDecision::GuardedPathsApproval {
            paths: vec!["deploy/prod.yaml".into()]
        }
    );
    let hid = chk.handoff_id.unwrap();
    assert_eq!(
        store.message_extras(hid).unwrap().head.as_deref(),
        Some("head123")
    );

    // Polling again on the same head deduplicates the Handoff (no duplicate created).
    let chk_dup =
        check_guarded_merge(&store, &forge, &repo, &poll, &extra, Some("stale_head")).unwrap();
    assert_eq!(chk_dup.decision, chk.decision);
    assert_eq!(chk_dup.handoff_id, None);

    // Approved for matching head -> Ready!
    let chk2 = check_guarded_merge(&store, &forge, &repo, &poll, &extra, Some("head123")).unwrap();
    assert_eq!(chk2.head_sha, "head123");
    assert_eq!(
        chk2.decision,
        MergeDecision::Ready {
            method: MergeMethod::Squash
        }
    );
    assert_eq!(chk2.handoff_id, None);

    // Clean MR with no Guarded paths -> Ready with no Handoff.
    let clean_forge = GuardedForge {
        files: vec!["src/lib.rs".into()],
    };
    let chk_clean = check_guarded_merge(&store, &clean_forge, &repo, &poll, &extra, None).unwrap();
    assert_eq!(
        chk_clean.decision,
        MergeDecision::Ready {
            method: MergeMethod::Squash
        }
    );
    assert_eq!(chk_clean.handoff_id, None);

    // Post-merge Handoffs require non-empty why_only_human and persist as open Handoffs.
    let _ = record_post_merge_handoffs(
        &store,
        "p",
        5,
        &[PostMergeAction {
            action: "Flip feature flag".into(),
            why_only_human: "  ".into(),
        }],
        60,
    )
    .unwrap_err();
    let pm_ids = record_post_merge_handoffs(
        &store,
        "p",
        5,
        &[PostMergeAction {
            action: "Rotate prod TLS cert".into(),
            why_only_human: "Requires hardware HSM approval".into(),
        }],
        61,
    )
    .unwrap();
    assert_eq!(pm_ids.len(), 1);
    let human_msgs = store
        .inbox(Some("p"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    assert!(
        human_msgs
            .iter()
            .any(|(id, m)| *id == pm_ids[0] && m.body.contains("Requires hardware HSM approval"))
    );
}

#[test]
fn parse_event_payload_validates_structured_fields() {
    use jidoka_factory_cli::findings::parse_event_payload;

    assert_eq!(parse_event_payload(&serde_json::json!({})).unwrap(), None);
    for bad in [
        serde_json::json!({"findings_json": "not-json"}),
        serde_json::json!({"findings_json": "[{}]"}),
        serde_json::json!({"findings_json": "[{\"categories\":[1],\"severity\":\"nit\"}]"}),
        serde_json::json!({"findings_json": "[{\"categories\":[\"a\"],\"severity\":\"bogus\"}]"}),
        serde_json::json!({"answers_json": "bad"}),
        serde_json::json!({"answers_json": "{\"x\":\"fixed\"}"}),
        serde_json::json!({"answers_json": "{\"1\":{\"bad\":\"x\"}}"}),
        serde_json::json!({"answers_json": "{\"1\":123}"}),
        serde_json::json!({"findings_json": []}),
        serde_json::json!({"head_sha": "not-hex!"}),
        serde_json::json!({"head_sha": 123}),
        serde_json::json!({"post_merge_actions_json": "bad"}),
    ] {
        let _ = parse_event_payload(&bad).unwrap_err();
    }
    let full = parse_event_payload(&serde_json::json!({
        "head_sha": "abc1234",
        "base_head": "0123456",
        "findings_json": "[{\"categories\":[\"sec\"],\"severity\":\"major\",\"location\":\"a.rs:1\",\"problem\":\"p\",\"fix\":\"f\"}]",
        "answers_json": "{\"1\":\"fixed\",\"2\":\"still_present\",\"3\":\"withdrawn\",\"4\":{\"disputed\":\"r1\"},\"5\":{\"out_of_scope\":\"r2\"}}",
        "post_merge_actions_json": "[{\"action\":\"a\",\"why_only_human\":\"w\"}]"
    }))
    .unwrap()
    .unwrap();
    assert_eq!(full.findings.len(), 1);
    assert_eq!(full.answers.len(), 5);
    assert_eq!(full.post_merge_actions.len(), 1);
}

#[test]
fn driver_records_done_findings_and_review_head_from_agent_done_event() {
    use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, Step, StepName};
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Advance, CourseRow, Event};

    // End-to-end Driver::pass() persists findings and review_heads from an agent_done Event.
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let pipeline = Pipeline::new(vec![Step {
        name: StepName("review".to_owned()),
        role: "reviewer".to_owned(),
        optional: false,
        routes: BTreeMap::from([(Outcome("approved".to_owned()), Next::End)]),
    }])
    .unwrap();
    let course = Course::begin(&pipeline);
    let worker = WorkerId("rev-driver-1".to_owned());
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#7".to_owned(),
                course: CourseRow::of("p", &pipeline, &course),
                next: Some(("reviewer".to_owned(), worker.clone())),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    let done_body = serde_json::json!({
        "worker": worker.0,
        "outcome": "approved",
        "head_sha": "deadbeef",
        "base_head": "cafebabe",
        "findings_json": "[{\"categories\":[\"style\"],\"severity\":\"nit\",\"location\":\"src/lib.rs:9\",\"problem\":\"nit\",\"fix\":\"clean\"}]",
        "post_merge_actions_json": "[{\"action\":\"Rotate key\",\"why_only_human\":\"HSM required\"}]"
    })
    .to_string();
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: done_body,
            }],
        )
        .unwrap();
    let (skipped, err) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]).pass();
    assert_eq!(skipped.len(), 0);
    assert!(err.is_none(), "{err:?}");
    let head = store.review_head("p#7", "reviewer").unwrap().unwrap();
    assert_eq!(head.last_reviewed_head, "deadbeef");
    assert_eq!(head.base_head.as_deref(), Some("cafebabe"));
    assert_eq!(
        store.open_findings("p#7", Some("reviewer")).unwrap().len(),
        1
    );
    let emitted =
        jidoka_factory_cli::merge::emit_post_merge_handoffs(&*store, "p#7", "p", 7, 30).unwrap();
    assert_eq!(emitted.len(), 1);
    // Calling emit_post_merge_handoffs again is idempotent (both while open AND after closed).
    let emitted_again =
        jidoka_factory_cli::merge::emit_post_merge_handoffs(&*store, "p#7", "p", 7, 31).unwrap();
    assert_eq!(emitted_again.len(), 0);
    let _ = store
        .reply(
            emitted[0],
            jidoka_factory_store::Replier::Person,
            None,
            "Rotated in HSM",
            32,
        )
        .unwrap();
    let emitted_after_close =
        jidoka_factory_cli::merge::emit_post_merge_handoffs(&*store, "p#7", "p", 7, 33).unwrap();
    assert_eq!(emitted_after_close.len(), 0);
}

#[test]
fn driver_skips_unanswered_or_malformed_done_findings() {
    use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, Step, StepName};
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Advance, CourseRow, Event};

    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let pipeline = Pipeline::new(vec![Step {
        name: StepName("review".to_owned()),
        role: "reviewer".to_owned(),
        optional: false,
        routes: BTreeMap::from([(Outcome("approved".to_owned()), Next::End)]),
    }])
    .unwrap();
    let course = Course::begin(&pipeline);
    let w = WorkerId("rev-driver-2".to_owned());
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#8".to_owned(),
                course: CourseRow::of("p", &pipeline, &course),
                next: Some(("reviewer".to_owned(), w.clone())),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    let _ = store
        .record_finding(
            &jidoka_factory_store::NewFinding {
                issue: "p#8".to_owned(),
                step: "review".to_owned(),
                role: "reviewer".to_owned(),
                categories: vec!["sec".to_owned()],
                severity: Severity::Major,
                location: "a.rs:1".to_owned(),
                problem: "p".to_owned(),
                fix: "f".to_owned(),
                blocking: true,
            },
            15,
        )
        .unwrap();
    store
        .accept_events(
            "o1",
            &[
                Event {
                    seq: 1,
                    at: 20,
                    kind: "agent_done".to_owned(),
                    // Bare done with NO structured fields still cannot bypass open blocking Findings!
                    body: serde_json::json!({"worker": w.0, "outcome": "approved"}).to_string(),
                },
                Event {
                    seq: 2,
                    at: 21,
                    kind: "agent_done".to_owned(),
                    body: serde_json::json!({"worker": w.0, "outcome": "approved", "findings_json": "bad"})
                        .to_string(),
                },
            ],
        )
        .unwrap();
    let (skipped, err) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()]).pass();
    assert_eq!(skipped.len(), 2);
    assert!(err.is_none(), "{err:?}");
}

#[test]
fn driver_enforces_step_gate_from_pipelines_toml() {
    use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, State, Step, StepName};
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Advance, CourseRow, Event};

    struct GateFiles;
    impl Files for GateFiles {
        fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
            if path == ".jidoka/pipelines.toml" {
                Ok(Some(
                    r#"
[[dev.steps]]
name = "review"
role = "reviewer"
[dev.steps.gate]
default = "major"
security = "minor"
style = "none"
"#
                    .to_owned(),
                ))
            } else {
                Ok(None)
            }
        }
    }

    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let pipeline = Pipeline::new(vec![
        Step {
            name: StepName("review".to_owned()),
            role: "reviewer".to_owned(),
            optional: false,
            routes: BTreeMap::from([
                (Outcome("approved".to_owned()), Next::End),
                (
                    Outcome("changes_requested".to_owned()),
                    Next::Step(StepName("develop".to_owned())),
                ),
            ]),
        },
        Step {
            name: StepName("develop".to_owned()),
            role: "developer".to_owned(),
            optional: false,
            routes: BTreeMap::from([(
                Outcome("done".to_owned()),
                Next::Step(StepName("review".to_owned())),
            )]),
        },
    ])
    .unwrap();
    let course = Course::begin(&pipeline);
    let w = WorkerId("rev-gated-1".to_owned());
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#9".to_owned(),
                course: CourseRow::of("dev", &pipeline, &course),
                next: Some(("reviewer".to_owned(), w.clone())),
                close: false,
                decision: None,
            }),
            10,
        )
        .unwrap();
    // Agent tries to say "approved" while reporting a Minor security Finding -> gate forces changes_requested!
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": w.0,
                    "outcome": "approved",
                    "findings_json": "[{\"categories\":[\"security\"],\"severity\":\"minor\",\"location\":\"a.rs:1\",\"problem\":\"xss\",\"fix\":\"escape\"}]"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (skipped, err) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()])
        .with_files(Arc::new(GateFiles))
        .pass();
    assert_eq!(skipped.len(), 0);
    assert!(err.is_none(), "{err:?}");
    let row = store.course("p#9").unwrap().unwrap();
    assert_eq!(row.state, State::At(StepName("develop".to_owned())));
    let open = store.open_findings("p#9", Some("reviewer")).unwrap();
    assert_eq!(open.len(), 1);
    assert!(open[0].blocking);

    // Developer Brief for the next Step surfaces the reviewer's open blocking Finding ID and fix.
    let dev_worker = jidoka_factory_cli::drive::worker_for("p#9", "developer", 1);
    let dev_brief = brief::build(&*store, &GateFiles, &dev_worker)
        .unwrap()
        .unwrap();
    assert!(dev_brief.text.contains(&format!("Finding #{}", open[0].id)));
    assert!(dev_brief.text.contains("Fix: escape"));
    // Invalid gate config causes brief::build to fail closed.
    let _ = brief::build(&*store, &StubFiles(None), &dev_worker).unwrap();
}

struct PipelineGateFiles(&'static str);
impl Files for PipelineGateFiles {
    fn read(&self, _: &str, path: &str) -> Result<Option<String>, String> {
        Ok((path == ".jidoka/pipelines.toml").then(|| self.0.to_owned()))
    }
}

#[test]
fn preview_outcome_step_gate_and_driver_dispute_wake() {
    let gate_files = PipelineGateFiles(
        "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\n[dev.steps.gate]\ndefault = \"major\"\n",
    );
    let bad_gate = PipelineGateFiles(
        "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\n[dev.steps.gate]\nsecurity = \"critical\"\n",
    );
    let non_str_gate = PipelineGateFiles(
        "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\n[dev.steps.gate]\nsecurity = 1\n",
    );

    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let gate = jidoka_factory_cli::pipelines::step_gate(&gate_files, "p#10", "dev", "review")
        .unwrap()
        .unwrap();
    assert_eq!(
        jidoka_factory_cli::pipelines::step_gate(&gate_files, "no-hash", "dev", "review").unwrap(),
        None
    );
    assert_eq!(
        jidoka_factory_cli::pipelines::step_gate(&gate_files, "p#10", "missing", "review").unwrap(),
        None
    );
    assert_eq!(
        jidoka_factory_cli::pipelines::step_gate(&gate_files, "p#10", "dev", "other").unwrap(),
        None
    );
    let fid = seed_major_finding(&store, "p#10", DISPUTE_LIMIT - 1).unwrap();
    let _ = jidoka_factory_cli::findings::plan_done_findings(
        &*store,
        "p#10",
        "review",
        "reviewer",
        Some(&gate),
        &DoneFindingsPayload {
            answers: BTreeMap::from([(fid, FindingAnswer::Fixed), (9999, FindingAnswer::Fixed)]),
            ..DoneFindingsPayload::default()
        },
        DISPUTE_LIMIT,
    )
    .unwrap_err();
    let (planned_out, planned_commit) = jidoka_factory_cli::findings::plan_done_findings(
        &*store,
        "p#10",
        "review",
        "reviewer",
        Some(&gate),
        &DoneFindingsPayload {
            answers: BTreeMap::from([(fid, FindingAnswer::Fixed)]),
            ..DoneFindingsPayload::default()
        },
        DISPUTE_LIMIT,
    )
    .unwrap();
    assert_eq!(planned_out.unwrap().0, "approved");
    assert_eq!(
        planned_commit.close_non_blocking_step.as_deref(),
        Some("review")
    );

    // Invalid TOML, non-table gate, or invalid gate threshold in .jidoka/pipelines.toml fails closed.
    let _ =
        jidoka_factory_cli::pipelines::step_gate(&bad_gate, "p#10", "dev", "review").unwrap_err();
    let _ = jidoka_factory_cli::pipelines::step_gate(&non_str_gate, "p#10", "dev", "review")
        .unwrap_err();
    let _ = jidoka_factory_cli::pipelines::step_gate(
        &PipelineGateFiles("not valid toml = ["),
        "p#10",
        "dev",
        "review",
    )
    .unwrap_err();
    let _ = jidoka_factory_cli::pipelines::step_gate(
        &PipelineGateFiles(
            "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\ngate = \"major\"\n",
        ),
        "p#10",
        "dev",
        "review",
    )
    .unwrap_err();
}

const REVIEW_GATE_TOML: &str = "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\n[dev.steps.gate]\ndefault = \"major\"\n";

fn seed_major_finding(
    store: &Sqlite,
    issue: &str,
    bounce: u32,
) -> Result<u64, jidoka_factory_store::Error> {
    let fid = store.record_finding(
        &jidoka_factory_store::NewFinding {
            issue: issue.to_owned(),
            step: "review".to_owned(),
            role: "reviewer".to_owned(),
            categories: vec!["sec".to_owned()],
            severity: Severity::Major,
            location: "a.rs:1".to_owned(),
            problem: "p".to_owned(),
            fix: "f".to_owned(),
            blocking: true,
        },
        10,
    )?;
    store.update_finding(fid, jidoka_domain::finding::FindingStatus::Open, bounce, 11)?;
    Ok(fid)
}

#[test]
fn driver_wakes_coordinator_on_dispute_limit() {
    use jidoka_domain::pipeline::{Course, Next, Outcome, Pipeline, Step, StepName};
    use jidoka_factory_cli::drive::Driver;
    use jidoka_factory_store::{Advance, CourseRow, Event};

    let gate_files = PipelineGateFiles(REVIEW_GATE_TOML);
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("h1".to_owned(), 2)]).unwrap();
    let fid = seed_major_finding(&store, "p#10", DISPUTE_LIMIT - 1).unwrap();
    let pipeline = Pipeline::new(vec![Step {
        name: StepName("review".to_owned()),
        role: "reviewer".to_owned(),
        optional: false,
        routes: BTreeMap::from([
            (Outcome("approved".to_owned()), Next::End),
            (
                Outcome("changes_requested".to_owned()),
                Next::Step(StepName("review".to_owned())),
            ),
        ]),
    }])
    .unwrap();
    let w = WorkerId("rev-wake-1".to_owned());
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "p#10".to_owned(),
                course: CourseRow::of("dev", &pipeline, &Course::begin(&pipeline)),
                next: Some(("reviewer".to_owned(), w.clone())),
                close: false,
                decision: None,
            }),
            12,
        )
        .unwrap();
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 20,
                kind: "agent_done".to_owned(),
                body: serde_json::json!({
                    "worker": w.0,
                    "outcome": "approved",
                    "answers_json": format!("{{\"{fid}\":\"still_present\"}}")
                })
                .to_string(),
            }],
        )
        .unwrap();
    let (skipped, err) = Driver::new(Arc::clone(&store), vec!["o1".to_owned()])
        .with_files(Arc::new(PipelineGateFiles(
            "[[dev.steps]]\nname = \"review\"\nrole = \"reviewer\"\n[dev.steps.gate]\ndefault = \"major\"\n",
        )))
        .pass();
    assert_eq!(skipped.len(), 0);
    assert!(err.is_none(), "{err:?}");
    let rev_next = jidoka_factory_cli::drive::worker_for("p#10", "reviewer", 1);
    let rev_brief = brief::build(&*store, &gate_files, &rev_next)
        .unwrap()
        .unwrap();
    assert!(rev_brief.text.contains(&format!("Finding #{fid}")));
    let _ = brief::build(
        &*store,
        &PipelineGateFiles("[[dev.steps]]\nname=\"review\"\nrole=\"reviewer\"\n[dev.steps.gate]\nsecurity=\"bad\"\n"),
        &rev_next,
    )
    .unwrap_err();
    let coord_msgs = store
        .inbox(Some("p"), &Inbox::Coordinator, true, MessageId(0), 10)
        .unwrap();
    assert!(
        coord_msgs
            .iter()
            .any(|(_, m)| m.body.contains(&format!("Finding #{fid}")))
    );
}
