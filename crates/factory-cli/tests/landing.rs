//! The production Forge poller with a Forge whose writes and replies can fail independently.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    reason = "a failed fixture or unexpected Forge call fails the test"
)]

#[path = "landing/listing.rs"]
mod listing;

use std::sync::{Arc, Mutex};

use jidoka_domain::pipeline::{Course, Outcome, State, StepName, dev};
use jidoka_factory_cli::poll::{COMPLETED, Poller, Project};
use jidoka_factory_store::{
    AcceptedHead, Advance, CourseRow, Findings, FindingsCommit, Fleet, ForgeIntent, ForgeRow,
    GuardedActor, Inbox, Intents, Issue as StoredIssue, Merges, MessageId, Messages, People,
    Registry, Replier, Store, WorkerId,
};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge::{
    CheckConclusion, CheckRun, Comment, Error, Forge, InputThread, Issue, MergeFiles, MergeMethod,
    MergeRequest, MergeRequestLookup, MergeRequestState, Repo, RepoRules, Revision,
};

const ISSUE: &str = "widgets#1";
const HEAD: &str = "1111111111111111111111111111111111111111";
const OTHER: &str = "2222222222222222222222222222222222222222";
const BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const NEXT_BASE: &str = "cccccccccccccccccccccccccccccccccccccccc";
const TREE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const FORGE: &str = "https://github.example/api/v3";
const DEV_EVIDENCE: &str = "[[dev.steps]]\nname = 'develop'\nevidence = { jobs = ['gate'] }";

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccessChangeAt {
    InputRead,
    ChangedPaths,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "independent injected Forge failures"
)]
struct World {
    mr: Option<MergeRequest>,
    previous_request: Option<MergeRequest>,
    base: &'static str,
    default_branch: &'static str,
    published: Option<Revision>,
    head_at_merge: Option<String>,
    merged_from: Option<String>,
    land_but_lose_reply: bool,
    lose_merge_observation: bool,
    lose_merge_source_read: bool,
    lose_request_detail: bool,
    close_issue_on_input_scan: bool,
    wrong_request_number: bool,
    conflicting_listing: bool,
    before_request_reply: Option<Box<dyn FnOnce() + Send>>,
    lose_draft_reply: bool,
    refuse_draft_write: bool,
    ambiguous_history: bool,
    close_but_lose_reply: bool,
    open: bool,
    opened: u32,
    merge_calls: u32,
    labels: Vec<String>,
    guarded: bool,
    extra_guarded: bool,
    complete_paths: bool,
    up_to_date: bool,
    merge_settings: Option<&'static str>,
    malformed_settings: Option<&'static str>,
    required: CheckConclusion,
    merge_conflict: bool,
    retarget_on_conflict: bool,
    observed_conflict: bool,
    co_observed_conflict: bool,
    retarget_on_check: bool,
    close_issue_on_check: bool,
    lose_issue_on_check: bool,
    change_default_on_check: bool,
    pending_native_merge: bool,
    pipeline_settings: Option<&'static str>,
    return_cap: Option<usize>,
    lose_checks: bool,
    lose_rules: bool,
    lose_inputs: bool,
    omit_input_snapshot_once: bool,
    lose_issue_on_input_scan: bool,
    confidential_on_input_scan: bool,
    confidential: bool,
    list_confidential_issue: bool,
    lose_confidential_index: bool,
    lose_issues: bool,
    lose_direct_issue_read: bool,
    lose_branch_lookup: bool,
    inputs: Vec<InputThread>,
    change_access: Option<(AccessChangeAt, Box<dyn FnOnce() + Send>)>,
    add_input_after_scan: bool,
}

impl Default for World {
    fn default() -> Self {
        Self {
            mr: None,
            previous_request: None,
            base: BASE,
            default_branch: "main",
            published: Some(Revision {
                sha: HEAD.to_owned(),
                tree: TREE.to_owned(),
            }),
            head_at_merge: None,
            merged_from: None,
            land_but_lose_reply: false,
            lose_merge_observation: false,
            lose_merge_source_read: false,
            lose_request_detail: false,
            close_issue_on_input_scan: false,
            wrong_request_number: false,
            conflicting_listing: false,
            before_request_reply: None,
            lose_draft_reply: false,
            refuse_draft_write: false,
            ambiguous_history: false,
            close_but_lose_reply: false,
            open: true,
            opened: 0,
            merge_calls: 0,
            labels: Vec::new(),
            guarded: false,
            extra_guarded: false,
            complete_paths: true,
            up_to_date: true,
            merge_settings: Some("ci_mode = 'forge'\nmerge_method = 'squash'"),
            malformed_settings: None,
            required: CheckConclusion::Pass,
            merge_conflict: false,
            retarget_on_conflict: false,
            observed_conflict: false,
            co_observed_conflict: false,
            retarget_on_check: false,
            close_issue_on_check: false,
            lose_issue_on_check: false,
            change_default_on_check: false,
            pending_native_merge: false,
            pipeline_settings: None,
            return_cap: None,
            lose_checks: false,
            lose_rules: false,
            lose_inputs: false,
            omit_input_snapshot_once: false,
            lose_issue_on_input_scan: false,
            confidential_on_input_scan: false,
            confidential: false,
            list_confidential_issue: false,
            lose_confidential_index: false,
            lose_issues: false,
            lose_direct_issue_read: false,
            lose_branch_lookup: false,
            inputs: Vec::new(),
            change_access: None,
            add_input_after_scan: false,
        }
    }
}

impl World {
    fn issue(&self) -> Issue {
        Issue {
            number: 1,
            title: "work".to_owned(),
            body: String::new(),
            labels: self.labels.clone(),
            open: self.open,
        }
    }

    fn change_head(&mut self, head: &str, tree: &str) {
        self.published = Some(Revision {
            sha: head.to_owned(),
            tree: tree.to_owned(),
        });
        if let Some(mr) = &mut self.mr {
            head.clone_into(&mut mr.head_sha);
        }
    }
}

struct ForgeStub(Arc<Mutex<World>>);

#[expect(
    clippy::unwrap_in_result,
    reason = "a poisoned test fixture must fail the test"
)]
impl Forge for ForgeStub {
    fn open_issues(&self, _: &Repo) -> Result<Vec<Issue>, Error> {
        let state = self.0.lock().unwrap();
        if state.lose_issues {
            return Err(Error::Unreachable("cannot list issues".to_owned()));
        }
        Ok((state.open && !state.confidential)
            .then(|| state.issue())
            .into_iter()
            .collect())
    }
    fn inspect_open_issues(&self, repo: &Repo) -> jidoka_forge::OpenIssues {
        let shared = self.open_issues(repo);
        let world = self.0.lock().unwrap();
        let confidential = if world.conflicting_listing {
            vec![1, 1]
        } else if world.confidential && world.list_confidential_issue {
            vec![world.issue().number]
        } else {
            Vec::new()
        };
        jidoka_forge::OpenIssues {
            shared,
            confidential,
            confidential_incomplete: world
                .lose_confidential_index
                .then(|| Error::Unreachable("confidential index page unavailable".to_owned())),
        }
    }
    fn issue(&self, _: &Repo, _: u64) -> Result<Issue, Error> {
        let state = self.0.lock().unwrap();
        if state.lose_issues || state.lose_direct_issue_read {
            return Err(Error::Unreachable("cannot read issue".to_owned()));
        }
        if state.confidential {
            return Err(Error::ConfidentialIssue);
        }
        Ok(state.issue())
    }
    fn create_issue(&self, _: &Repo, _: &str, _: &str) -> Result<Issue, Error> {
        panic!("expected no new issue")
    }
    fn comment(&self, _: &Repo, _: u64, _: &str) -> Result<(), Error> {
        panic!("expected no comment write")
    }
    fn set_labels(&self, _: &Repo, _: u64, labels: &[String]) -> Result<(), Error> {
        self.0.lock().unwrap().labels = labels.to_vec();
        Ok(())
    }
    fn close(&self, _: &Repo, _: u64) -> Result<(), Error> {
        let mut state = self.0.lock().unwrap();
        state.open = false;
        if std::mem::take(&mut state.close_but_lose_reply) {
            return Err(Error::Unreachable("lost close reply".to_owned()));
        }
        Ok(())
    }
    fn read_file(&self, _: &Repo, path: &str) -> Result<Option<String>, Error> {
        let world = self.0.lock().unwrap();
        if world.malformed_settings == Some(path) {
            return Ok(Some("key = 'private settings text".to_owned()));
        }
        if path == ".jidoka/roles.toml" {
            return Ok(world
                .return_cap
                .map(|cap| format!("[merger]\nmerge_returns = {cap}")));
        }
        Ok(match path {
            ".jidoka/merge.toml" => world.merge_settings,
            ".jidoka/guarded.toml" if world.extra_guarded => Some("paths = ['deploy/**']"),
            ".jidoka/pipelines.toml" => world.pipeline_settings,
            _ => None,
        }
        .map(str::to_owned))
    }
    fn read_file_at(&self, repo: &Repo, commit: &str, path: &str) -> Result<Option<String>, Error> {
        assert_eq!(commit, self.0.lock().unwrap().base);
        self.read_file(repo, path)
    }
    fn open_merge_request(
        &self,
        _: &Repo,
        head: &str,
        base: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<MergeRequest, Error> {
        let mut state = self.0.lock().unwrap();
        assert!(
            state.mr.is_none(),
            "do not create a duplicate merge request"
        );
        assert!(draft, "open as draft");
        if std::mem::take(&mut state.refuse_draft_write) {
            return Err(Error::Unreachable("draft was not created".to_owned()));
        }
        let mr = MergeRequest {
            number: 7,
            title: title.to_owned(),
            body: body.to_owned(),
            head_branch: head.to_owned(),
            base_branch: base.to_owned(),
            head_sha: state.published.as_ref().unwrap().sha.clone(),
            draft,
            state: MergeRequestState::Open,
        };
        state.mr = Some(mr.clone());
        state.opened += 1;
        if let Some(change) = state.before_request_reply.take() {
            change();
        }
        if std::mem::take(&mut state.lose_draft_reply) {
            return Err(Error::Unreachable("lost draft reply".to_owned()));
        }
        Ok(mr)
    }
    fn find_merge_request(&self, _: &Repo, branch: &str) -> Result<Option<MergeRequest>, Error> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .mr
            .clone()
            .filter(|mr| mr.head_branch == branch && mr.state == MergeRequestState::Open))
    }
    fn find_branch_merge_request(
        &self,
        _: &Repo,
        branch: &str,
        base: Option<&str>,
    ) -> Result<Option<MergeRequest>, Error> {
        let world = self.0.lock().unwrap();
        if base.is_none() && world.ambiguous_history {
            return Err(Error::Bad(
                "multiple historical requests match the branch".to_owned(),
            ));
        }
        let mut lookup = MergeRequestLookup::branch_history(base);
        for mr in world
            .mr
            .iter()
            .chain(&world.previous_request)
            .filter(|mr| mr.head_branch == branch)
        {
            lookup.consider(mr.clone());
        }
        lookup.finish()
    }

    fn find_merge_request_with_intent(
        &self,
        _: &Repo,
        branch: &str,
        visible_id: &str,
    ) -> Result<Option<MergeRequest>, Error> {
        let world = self.0.lock().unwrap();
        let mut lookup = MergeRequestLookup::with_intent(visible_id)?;
        for mr in world
            .mr
            .iter()
            .chain(&world.previous_request)
            .filter(|mr| mr.head_branch == branch)
        {
            lookup.consider(mr.clone());
        }
        lookup.finish()
    }
    fn merge_request(&self, _: &Repo, number: u64) -> Result<MergeRequest, Error> {
        let mut world = self.0.lock().unwrap();
        if let Some(change) = world.before_request_reply.take() {
            change();
        }
        if world.lose_request_detail {
            return Err(Error::Unreachable(
                "cannot read recorded merge request details".to_owned(),
            ));
        }
        if world
            .mr
            .as_ref()
            .is_some_and(|mr| mr.state == MergeRequestState::Merged)
            && std::mem::take(&mut world.lose_merge_observation)
        {
            return Err(Error::Unreachable(
                "could not reread the merged request".to_owned(),
            ));
        }
        let mut request = world
            .mr
            .clone()
            .filter(|mr| mr.number == number)
            .ok_or_else(|| Error::NotFound(number.to_string()))?;
        if world.wrong_request_number {
            request.number += 1;
        }
        Ok(request)
    }
    fn mark_ready(&self, _: &Repo, _: u64) -> Result<(), Error> {
        self.0.lock().unwrap().mr.as_mut().unwrap().draft = false;
        Ok(())
    }
    fn merge(&self, _: &Repo, _: u64, sha: &str, method: MergeMethod) -> Result<(), Error> {
        assert_eq!(method, MergeMethod::Squash);
        let mut state = self.0.lock().unwrap();
        state.merge_calls += 1;
        if let Some(head) = state.head_at_merge.take() {
            state.change_head(&head, TREE);
        }
        if state.merge_conflict {
            if state.retarget_on_conflict {
                "release".clone_into(&mut state.mr.as_mut().unwrap().base_branch);
            }
            return Err(Error::Conflict("conflicting changes".to_owned()));
        }
        if std::mem::take(&mut state.pending_native_merge) {
            return Err(Error::Pending(
                "Forge is still checking mergeability".to_owned(),
            ));
        }
        let mr = state.mr.as_mut().unwrap();
        assert!(!mr.draft);
        if mr.head_sha != sha {
            return Err(Error::Conflict("head moved".to_owned()));
        }
        assert_eq!(
            mr.state,
            MergeRequestState::Open,
            "do not repeat an accepted merge"
        );
        mr.state = MergeRequestState::Merged;
        state.merged_from = (!state.lose_merge_observation).then(|| sha.to_owned());
        if std::mem::take(&mut state.land_but_lose_reply) {
            state.open = false;
            return Err(Error::Unreachable("lost merge reply".to_owned()));
        }
        Ok(())
    }
    fn merged_source_head(&self, _: &Repo, _: u64) -> Result<Option<String>, Error> {
        let forge = self.0.lock().unwrap();
        if forge.lose_merge_source_read {
            return Err(Error::Unreachable(
                "cannot read the historical merge source".to_owned(),
            ));
        }
        Ok(forge.merged_from.clone())
    }
    fn list_comments(&self, _: &Repo, _: u64) -> Result<Vec<Comment>, Error> {
        Ok(Vec::new())
    }
    fn input_threads(&self, _: &Repo, _: u64, mr: Option<u64>) -> Result<Vec<InputThread>, Error> {
        let mut world = self.0.lock().unwrap();
        if world
            .change_access
            .as_ref()
            .is_some_and(|(at, _)| *at == AccessChangeAt::InputRead)
            && let Some((_, change)) = world.change_access.take()
        {
            change();
        }
        if world.lose_inputs {
            return Err(Error::Unreachable("comments could not be read".to_owned()));
        }
        if std::mem::take(&mut world.omit_input_snapshot_once) {
            return Ok(Vec::new());
        }
        if std::mem::take(&mut world.close_issue_on_input_scan) {
            world.open = false;
        }
        if std::mem::take(&mut world.lose_issue_on_input_scan) {
            world.lose_direct_issue_read = true;
        }
        if std::mem::take(&mut world.confidential_on_input_scan) {
            world.confidential = true;
        }
        if world.confidential {
            return Err(Error::ConfidentialIssue);
        }
        Ok(world
            .inputs
            .iter()
            .filter(|thread| mr.is_some() || thread.source == "issue")
            .cloned()
            .collect())
    }
    fn update_comment(&self, _: &Repo, _: u64, _: u64, _: &str) -> Result<(), Error> {
        panic!("expected no comment update")
    }
    fn repo_rules(&self, repo: &Repo) -> Result<RepoRules, Error> {
        if self.0.lock().unwrap().lose_rules {
            return Err(Error::Unreachable(
                "cannot read Forge repository rules".to_owned(),
            ));
        }
        Ok(RepoRules {
            default_branch: self.default_branch(repo)?,
            allowed_merge_methods: vec![MergeMethod::Merge, MergeMethod::Squash],
            required_checks: vec!["gate".to_owned()],
            require_up_to_date: true,
            require_signed_commits: true,
        })
    }
    fn default_branch(&self, _: &Repo) -> Result<String, Error> {
        Ok(self.0.lock().unwrap().default_branch.to_owned())
    }
    fn check_runs(&self, _: &Repo, _: &str) -> Result<Vec<CheckRun>, Error> {
        let mut state = self.0.lock().unwrap();
        if std::mem::take(&mut state.lose_checks) {
            return Err(Error::Unreachable("checks could not be read".to_owned()));
        }
        if state.observed_conflict {
            return Err(Error::Conflict(
                "conflicting changes on the target branch".to_owned(),
            ));
        }
        if std::mem::take(&mut state.retarget_on_check) {
            "release".clone_into(&mut state.mr.as_mut().unwrap().base_branch);
        }
        if std::mem::take(&mut state.close_issue_on_check) {
            state.open = false;
        }
        if std::mem::take(&mut state.lose_issue_on_check) {
            state.lose_direct_issue_read = true;
        }
        if std::mem::take(&mut state.change_default_on_check) {
            state.default_branch = "next";
        }
        Ok(vec![CheckRun {
            name: "gate".to_owned(),
            conclusion: state.required,
            completed_at_ms: 10,
        }])
    }
    fn observe_merge_request_checks(
        &self,
        repo: &Repo,
        _: u64,
        head_sha: &str,
        _: &str,
    ) -> jidoka_forge::MergeChecks {
        let conflict = self
            .0
            .lock()
            .unwrap()
            .co_observed_conflict
            .then(|| "native conflict reported alongside pipeline".to_owned());
        jidoka_forge::MergeChecks {
            runs: self.check_runs(repo, head_sha),
            conflict,
        }
    }
    fn merge_request_files(&self, _: &Repo, _: u64) -> Result<Vec<String>, Error> {
        panic!("use an immutable comparison")
    }
    fn compare_for_merge(&self, _: &Repo, base: &str, head: &str) -> Result<MergeFiles, Error> {
        let mut world = self.0.lock().unwrap();
        if world
            .change_access
            .as_ref()
            .is_some_and(|(at, _)| *at == AccessChangeAt::ChangedPaths)
            && let Some((_, change)) = world.change_access.take()
        {
            change();
        }
        if std::mem::take(&mut world.add_input_after_scan) {
            world.inputs.push(landing_input(
                "code",
                "Input posted while checking changed paths",
            ));
        }
        assert_eq!(base, world.base);
        assert_eq!(world.published.as_ref().unwrap().sha, head);
        let paths = if !world.complete_paths {
            None
        } else if world.guarded {
            Some(vec![
                ".jidoka/pipelines.toml".to_owned(),
                "deploy/settings, deploy/other".to_owned(),
            ])
        } else {
            Some(vec!["src/work.rs".to_owned()])
        };
        Ok(MergeFiles {
            paths,
            up_to_date: world.up_to_date,
        })
    }
    fn branch_head_tree(&self, repo: &Repo, branch: &str) -> Result<Option<String>, Error> {
        Ok(self.branch_revision(repo, branch)?.map(|rev| rev.tree))
    }
    fn branch_revision(&self, _: &Repo, branch: &str) -> Result<Option<Revision>, Error> {
        let mut world = self.0.lock().unwrap();
        if branch == "main" {
            return Ok(Some(Revision {
                sha: world.base.to_owned(),
                tree: BASE.to_owned(),
            }));
        }
        if std::mem::take(&mut world.lose_branch_lookup) {
            return Err(Error::Unreachable(
                "cannot read the published branch".to_owned(),
            ));
        }
        Ok(world.published.clone())
    }
}

#[track_caller]
fn poll_clean(poller: &Poller<Sqlite>) {
    let (_, troubles) = poller.poll();
    assert_eq!(troubles.len(), 0, "{troubles:?}");
}

fn poller(store: &Arc<Sqlite>, world: &Arc<Mutex<World>>) -> Poller<Sqlite> {
    poller_on(store, world, "github")
}

fn poller_on(store: &Arc<Sqlite>, world: &Arc<Mutex<World>>, kind: &str) -> Poller<Sqlite> {
    Poller::new(
        Arc::clone(store),
        vec![
            Project::new(
                "widgets",
                kind,
                Repo {
                    owner: "acme".to_owned(),
                    name: "widgets".to_owned(),
                },
                Box::new(ForgeStub(Arc::clone(world))),
            )
            .at(FORGE),
        ],
    )
    .with_outposts(vec!["o1".to_owned()])
}

fn setup() -> (Arc<Sqlite>, Arc<Mutex<World>>, Poller<Sqlite>) {
    let (store, world, poller) = setup_empty_course();
    set_course(&store, &["planned"], HEAD);
    (store, world, poller)
}

fn setup_empty_course() -> (Arc<Sqlite>, Arc<Mutex<World>>, Poller<Sqlite>) {
    let store = Arc::new(Sqlite::memory().unwrap());
    let world = Arc::new(Mutex::new(World::default()));
    store
        .set_sign_in_forge(
            &ForgeRow {
                name: "github".to_owned(),
                kind: "github".to_owned(),
                url: "https://github.example".to_owned(),
                api: Some("https://github.example:443/api/v3/".to_owned()),
                client_id: "smoke".to_owned(),
                issuer: None,
                pkce: false,
                secret_last_four: String::new(),
            },
            None,
        )
        .unwrap();
    let admins = [("github".to_owned(), "owner".to_owned())];
    store
        .change_directory(&admins, 1, "set up", &mut |directory| {
            let user = directory.forge_sign_in(
                &jidoka_auth::Account {
                    forge: "github".to_owned(),
                    id: "1".to_owned(),
                    username: "owner".to_owned(),
                },
                1,
            )?;
            directory.adopt(user, &jidoka_auth::ProjectId("widgets".to_owned()))?;
            directory.register_outpost(user, "o1")
        })
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store.set_hosts("o1", &[("host".to_owned(), 8)]).unwrap();
    store
        .touch_outpost("o1", jidoka_factory_cli::clock::now_ms(), 1)
        .unwrap();
    let poller = poller(&store, &world);
    store
        .adopt_issue(
            &StoredIssue {
                project: "widgets".to_owned(),
                number: 1,
                title: "work".to_owned(),
            },
            "triage",
            WorkerId("triage-1".to_owned()),
            1,
        )
        .unwrap();
    (store, world, poller)
}

fn set_course(store: &Sqlite, outcomes: &[&str], head: &str) {
    let pipeline = dev();
    let mut course = Course::begin(&pipeline);
    for (i, outcome) in outcomes.iter().enumerate() {
        course
            .done(&pipeline, &Outcome((*outcome).to_owned()))
            .unwrap();
        if i < store
            .course(ISSUE)
            .unwrap()
            .map_or(0, |row| row.visits.len())
        {
            continue;
        }
        accept_visit(store, &course, head);
    }
}

fn accept_visit(store: &Sqlite, course: &Course, head: &str) {
    save_visit(store, &dev(), course, Some(head), &[]);
}

fn save_visit(
    store: &Sqlite,
    pipeline: &jidoka_domain::pipeline::Pipeline,
    course: &Course,
    head: Option<&str>,
    evidence: &[String],
) {
    store
        .advance_with_findings(
            "o1",
            0,
            Some(&Advance {
                issue: ISSUE.to_owned(),
                course: CourseRow::of("dev", pipeline, course),
                next: None,
                close: false,
                decision: None,
            }),
            Some(&FindingsCommit {
                accepted_head: head.map(|head| AcceptedHead {
                    sha: head.to_owned(),
                    tree: TREE.to_owned(),
                    evidence: evidence.to_vec(),
                }),
                ..FindingsCommit::default()
            }),
            None,
            10,
        )
        .unwrap();
}

#[test]
fn a_preexisting_closed_request_gets_a_handoff_instead_of_a_new_draft() {
    let (store, world, poller) = setup();
    {
        let branch = jidoka_factory_cli::brief::branch_of("1", "work");
        let mut forge = world.lock().unwrap();
        forge.mr = Some(MergeRequest {
            number: 7,
            title: "Work".to_owned(),
            body: String::new(),
            head_branch: branch,
            base_branch: "main".to_owned(),
            head_sha: HEAD.to_owned(),
            draft: false,
            state: MergeRequestState::Closed,
        });
    }
    poll_clean(&poller);
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, Some(7));
    assert_eq!(world.lock().unwrap().opened, 0);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    assert!(
        inbox
            .iter()
            .any(|(_, message)| message.body.contains("closed"))
    );
}

#[test]
fn a_new_merge_visit_records_a_wait_when_neither_forge_issue_read_works() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().lose_issues = true;
    assert!(!poller.poll().1.is_empty());
    assert!(
        store
            .merge_progress(ISSUE)
            .unwrap()
            .wait
            .unwrap()
            .contains("Cannot read the Forge issue")
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_listed_issue_must_still_be_readable_to_open_a_draft() {
    let (store, world, poller) = setup();
    world.lock().unwrap().lose_direct_issue_read = true;
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("cannot read issue"))
    );
    assert_eq!(world.lock().unwrap().opened, 0);
    assert_eq!(store.pending_intents("widgets").unwrap(), []);

    world.lock().unwrap().lose_direct_issue_read = false;
    poll_clean(&poller);
    let forge = world.lock().unwrap();
    assert_eq!(forge.opened, 1);
    assert!(forge.mr.as_ref().unwrap().draft);
}

#[test]
fn a_draft_stays_draft_when_the_issue_becomes_unreadable_during_input_observation() {
    for active in [&["planned", "done"][..], &["planned", "done", "approved"]] {
        let (store, world, poller) = setup();
        poll_clean(&poller);
        set_course(&store, active, HEAD);
        world.lock().unwrap().lose_issue_on_input_scan = true;
        let (_, troubles) = poller.poll();
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("cannot read issue"))
        );
        assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);

        world.lock().unwrap().lose_direct_issue_read = false;
        poll_clean(&poller);
        assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn unavailable_comments_do_not_block_the_draft_but_do_block_merge() {
    let (store, world, poller) = setup();
    world.lock().unwrap().lose_inputs = true;
    assert!(!poller.poll().1.is_empty());
    assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);
    set_course(&store, &["planned", "done"], HEAD);
    assert!(!poller.poll().1.is_empty());
    assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
    world.lock().unwrap().lose_inputs = false;
    poll_clean(&poller);
    assert!(store.merge_progress(ISSUE).unwrap().wait.is_none());
    world.lock().unwrap().lose_inputs = true;
    set_course(&store, &["planned", "done", "approved"], HEAD);
    assert!(!poller.poll().1.is_empty());
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    world.lock().unwrap().lose_inputs = false;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn first_adoption_selects_the_only_open_request_into_the_default_branch() {
    let (store, world, poller) = setup();
    let default = MergeRequest {
        number: 7,
        title: "Work".to_owned(),
        body: "Opened manually".to_owned(),
        head_branch: jidoka_factory_cli::brief::branch_of("1", "work"),
        base_branch: "main".to_owned(),
        head_sha: HEAD.to_owned(),
        draft: true,
        state: MergeRequestState::Open,
    };
    world.lock().unwrap().mr = Some(MergeRequest {
        number: 8,
        base_branch: "release".to_owned(),
        ..default.clone()
    });
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("another branch"))
    );
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, None);
    assert_eq!(world.lock().unwrap().opened, 0);
    {
        let mut world = world.lock().unwrap();
        world.previous_request = world.mr.replace(default);
    }

    poll_clean(&poller);
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, Some(7));
    assert_eq!(world.lock().unwrap().opened, 0);
}

#[test]
fn adopting_a_manual_request_recovers_a_failed_draft_after_the_default_changes() {
    let (store, world, poller) = setup();
    world.lock().unwrap().refuse_draft_write = true;
    assert_eq!(poller.poll().1.len(), 1);
    world.lock().unwrap().default_branch = "next";
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("former default branch"))
    );
    assert_eq!(world.lock().unwrap().opened, 0);
    let intent = store.intent_by_id("draft-mr:widgets#1").unwrap().unwrap();
    assert_eq!(intent.completed_at, None);
    assert!(
        store
            .merge_progress(ISSUE)
            .unwrap()
            .wait
            .unwrap()
            .contains("former default branch")
    );
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let [(handoff, message)] = inbox.as_slice() else {
        panic!("expected exactly one draft-destination Handoff");
    };
    assert!(message.body.contains("current default branch"));
    assert!(!poller.poll().1.is_empty());
    assert_eq!(
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap(),
        inbox
    );

    store
        .ensure_merge_handoff(ISSUE, "other-reconciliation", &message.body, 10)
        .unwrap();
    let mut request = MergeRequest {
        number: 7,
        title: "Work".to_owned(),
        body: jidoka_domain::intent::format_with_visible_id(
            "Created from the original draft",
            &intent.visible_id,
        ),
        head_branch: jidoka_factory_cli::brief::branch_of("1", "work"),
        base_branch: "main".to_owned(),
        head_sha: HEAD.to_owned(),
        draft: true,
        state: MergeRequestState::Open,
    };
    world.lock().unwrap().mr = Some(request.clone());
    assert!(!poller.poll().1.is_empty());
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, None);
    assert_eq!(
        store.message(*handoff).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), [intent]);
    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Closed;
    assert!(!poller.poll().1.is_empty());
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, None);

    {
        let mut world = world.lock().unwrap();
        // Keep the old draft open to exercise the destination filter before choosing a unique result.
        world.previous_request = Some(request.clone());
        request.number = 8;
        request.base_branch = "next".to_owned();
        request.body = "Opened manually".to_owned();
        world.mr = Some(request);
    }
    poll_clean(&poller);

    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(progress.number, Some(8));
    assert_eq!(progress.wait, None);
    assert_eq!(world.lock().unwrap().opened, 0);
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    assert_eq!(
        store
            .intent_by_id("draft-mr:widgets#1")
            .unwrap()
            .unwrap()
            .completed_at,
        None
    );
    assert_eq!(
        store.message(*handoff).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    let remaining = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let [(other, other_message)] = remaining.as_slice() else {
        panic!("expected only the unrelated Handoff to remain open");
    };
    assert_ne!(other, handoff);
    assert_eq!(other_message, message);
}

#[test]
fn retargeting_the_original_request_confirms_the_draft_intent() {
    let (store, world, poller) = setup();
    world.lock().unwrap().lose_draft_reply = true;
    assert_eq!(poller.poll().1.len(), 1);
    world.lock().unwrap().default_branch = "next";
    assert!(!poller.poll().1.is_empty());
    assert_eq!(store.merge_progress(ISSUE).unwrap().number, None);
    "next".clone_into(&mut world.lock().unwrap().mr.as_mut().unwrap().base_branch);
    poll_clean(&poller);

    assert_eq!(store.merge_progress(ISSUE).unwrap().number, Some(7));
    assert!(
        store
            .intent_by_id("draft-mr:widgets#1")
            .unwrap()
            .unwrap()
            .completed_at
            .is_some()
    );
    assert_eq!(world.lock().unwrap().opened, 1);
    assert!(
        !store
            .has_merge_handoff(ISSUE, "draft-destination-changed")
            .unwrap()
    );
}

#[test]
fn first_push_reconciles_a_lost_draft_reply_then_waits_for_checks() {
    let (store, world, poller) = setup();
    world.lock().unwrap().lose_draft_reply = true;
    assert_eq!(poller.poll().1.len(), 1);
    let intent = store.intent_by_id("draft-mr:widgets#1").unwrap().unwrap();
    {
        let mut world = world.lock().unwrap();
        let reply_lost = world.mr.as_mut().unwrap();
        reply_lost.title =
            jidoka_domain::intent::format_with_visible_id("Assigned draft", &intent.visible_id);
        reply_lost.body.clear();
    }
    poll_clean(&poller);
    assert!(
        store
            .intent_by_id(&intent.id)
            .unwrap()
            .unwrap()
            .completed_at
            .is_some()
    );
    assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);
    set_course(&store, &["planned", "done"], HEAD);
    poll_clean(&poller);
    assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    assert!(
        store
            .merge_progress(ISSUE)
            .unwrap()
            .wait
            .unwrap()
            .contains("required Forge checks")
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    world.lock().unwrap().required = CheckConclusion::Pass;
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(world.lock().unwrap().opened, 1);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn adding_a_guarded_match_requires_fresh_approval_even_for_the_same_head() {
    let (store, world, poller) = setup();
    world.lock().unwrap().guarded = true;
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    poll_clean(&poller);
    let latest = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
            .into_iter()
            .find(|(_, message)| message.body.contains("Approve Guarded paths"))
            .unwrap()
    };
    let (original, initial) = latest();
    assert!(!initial.body.contains("deploy/settings"));
    let actor = GuardedActor::User(jidoka_auth::UserId(1));
    store
        .decide_guarded_handoff_as(original, HEAD, &actor, true, 5)
        .unwrap();

    {
        let mut forge = world.lock().unwrap();
        forge.base = NEXT_BASE;
        forge.extra_guarded = true;
    }
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let (fresh, replacement) = latest();
    assert_ne!(fresh, original);
    assert!(
        replacement
            .body
            .contains("\"deploy/settings, deploy/other\"")
    );
    assert_eq!(
        store.message_extras(fresh).unwrap().head.as_deref(),
        Some(HEAD)
    );
    store
        .decide_guarded_handoff_as(fresh, HEAD, &actor, true, 6)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn replacing_a_head_retires_its_unanswered_guarded_handoff() {
    let (store, world, poller) = setup();
    world.lock().unwrap().guarded = true;
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    poll_clean(&poller);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let (old, _) = inbox.first().unwrap();
    world.lock().unwrap().change_head(OTHER, TREE);
    poll_clean(&poller);
    assert_eq!(
        store.message(*old).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    let actor = GuardedActor::User(jidoka_auth::UserId(1));
    let _ = store
        .decide_guarded_handoff_as(*old, HEAD, &actor, true, 10)
        .unwrap_err();
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn closing_a_merge_request_retires_its_guarded_handoff_and_opens_reconciliation() {
    let (store, world, poller) = setup();
    world.lock().unwrap().guarded = true;
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    poll_clean(&poller);
    let human = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap()
    };
    let (old, _) = human().into_iter().next().unwrap();
    assert!(store.guarded_handoff(old).unwrap().is_some());
    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Closed;
    poll_clean(&poller);
    assert_eq!(
        store.message(old).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    let inbox = human();
    assert_eq!(inbox.len(), 1);
    let (id, message) = inbox.first().unwrap();
    assert!(message.body.contains("Reconcile it on the Forge"));
    assert_eq!(store.guarded_handoff(*id).unwrap(), None);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn expected_head_blocks_racing_push_after_guarded_path_approval() {
    let (store, world, poller) = setup();
    world.lock().unwrap().guarded = true;
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    poller.poll();
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let (message, _) = inbox.first().unwrap();
    store
        .decide_guarded_handoff_as(
            *message,
            HEAD,
            &GuardedActor::User(jidoka_auth::UserId(1)),
            true,
            5,
        )
        .unwrap();
    world.lock().unwrap().head_at_merge = Some(OTHER.to_owned());
    poll_clean(&poller);
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("review".to_owned()))
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    assert!(world.lock().unwrap().open);

    let row = store.course(ISSUE).unwrap().unwrap();
    let mut course = row.course();
    course
        .done(&row.definition, &Outcome("approved".to_owned()))
        .unwrap();
    store
        .advance_with_findings(
            "o1",
            0,
            Some(&Advance {
                issue: ISSUE.to_owned(),
                course: CourseRow::of("dev", &row.definition, &course),
                next: None,
                close: false,
                decision: None,
            }),
            Some(&FindingsCommit {
                accepted_head: Some(AcceptedHead {
                    sha: OTHER.to_owned(),
                    tree: TREE.to_owned(),
                    evidence: Vec::new(),
                }),
                ..FindingsCommit::default()
            }),
            None,
            10,
        )
        .unwrap();
    poll_clean(&poller);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let (fresh, _) = inbox.first().unwrap();
    assert_ne!(fresh, message);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    store
        .decide_guarded_handoff_as(
            *fresh,
            OTHER,
            &GuardedActor::User(jidoka_auth::UserId(1)),
            true,
            11,
        )
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merged_from.as_deref(), Some(OTHER));
    assert_eq!(world.lock().unwrap().merge_calls, 2);
}

#[test]
fn newly_required_evidence_sends_the_accepted_head_back_for_development() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().pipeline_settings = Some(DEV_EVIDENCE);
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn malformed_merge_policy_diagnostics_do_not_repeat_settings_text() {
    for name in [
        ".jidoka/merge.toml",
        ".jidoka/pipelines.toml",
        ".jidoka/guarded.toml",
        ".jidoka/roles.toml",
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.malformed_settings = Some(name);
            if name == ".jidoka/roles.toml" {
                forge.required = CheckConclusion::Fail;
            }
        }
        poller.poll();
        let progress = store.merge_progress(ISSUE).unwrap();
        let reason = progress.wait.unwrap();
        assert!(
            reason.contains(&format!("{name}: invalid TOML at byte")),
            "{reason}"
        );
        assert!(!reason.contains("private settings text"));
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        assert!(
            inbox
                .iter()
                .all(|(_, message)| !message.body.contains("private settings text"))
        );
        assert!(progress.intent.is_none());
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn malformed_evidence_settings_hold_the_merge_gate_until_corrected() {
    let (store, world, poller) = setup();
    poll_clean(&poller);
    set_course(&store, &["planned", "done"], HEAD);
    poll_clean(&poller);
    assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
    set_course(&store, &["planned", "done", "approved"], HEAD);

    for (malformed, expected) in [
        (
            "[[dev.steps]]\nname = 'private Step name'\nevidence = false",
            "evidence on Step 1 must be a table",
        ),
        (
            "[dev]\nsteps = {}",
            "Pipeline \"dev\" must have a non-empty list of steps",
        ),
        (
            "[dev]\nsteps = []",
            "Pipeline \"dev\" must have a non-empty list of steps",
        ),
    ] {
        world.lock().unwrap().pipeline_settings = Some(malformed);
        poll_clean(&poller);
        let progress = store.merge_progress(ISSUE).unwrap();
        let wait = progress.wait.unwrap();
        assert!(wait.contains(expected), "{wait}");
        assert!(!wait.contains("private Step name"));
        assert!(progress.intent.is_none());
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }

    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    assert!(
        inbox
            .iter()
            .all(|(_, message)| !message.body.contains("private Step name"))
    );

    world.lock().unwrap().pipeline_settings = Some("[[dev.steps]]\nname = 'develop'");
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
}

#[test]
fn incompatible_evidence_settings_hold_an_active_course_until_corrected() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);

    world.lock().unwrap().pipeline_settings =
        Some("[[dev.steps]]\nname = 'plan'\nevidence = { jobs = ['plan-check'] }");
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(
        progress
            .wait
            .unwrap()
            .contains("Step \"plan\" cannot be refreshed")
    );
    assert!(progress.intent.is_none());
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    let handoff = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap()
            .into_iter()
            .find(|(_, message)| message.body.contains("Step \"plan\" cannot be refreshed"))
    };
    assert!(handoff().is_some());
    world.lock().unwrap().pipeline_settings = None;
    poll_clean(&poller);
    assert!(handoff().is_none());
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
}

#[test]
fn missing_intermediate_evidence_uses_the_return_that_can_revisit_the_step() {
    for review_rework in ["develop", "quality"] {
        let (store, world, poller) = setup_empty_course();
        let definition = jidoka_factory_cli::pipelines::parse(&format!(
            r"
            [[steps]]
            name = 'develop'
            role = 'developer'
            routes = {{ done = 'quality' }}
            [[steps]]
            name = 'quality'
            role = 'reviewer'
            routes = {{ done = 'review' }}
            [[steps]]
            name = 'review'
            role = 'reviewer'
            routes = {{ approved = 'merge', rework = '{review_rework}' }}
            [[steps]]
            name = 'merge'
            role = 'merger'
            factory_merge = true
            ends = ['merged']
            routes = {{ return_to_development = 'develop', return_to_review = 'review' }}
            "
        ))
        .unwrap();
        let mut course = Course::begin(&definition);
        for (outcome, head) in [
            ("done", Some(HEAD)),
            ("done", None),
            ("approved", Some(HEAD)),
        ] {
            course
                .done(&definition, &Outcome(outcome.to_owned()))
                .unwrap();
            save_visit(&store, &definition, &course, head, &[]);
        }

        poll_clean(&poller);
        world.lock().unwrap().pipeline_settings =
            Some("[[dev.steps]]\nname = 'quality'\nevidence = { jobs = ['gate'] }");
        poll_clean(&poller);
        let row = store.course(ISSUE).unwrap().unwrap();
        assert_eq!(row.state, State::At(StepName("develop".to_owned())));
        assert_eq!(
            row.visits.last(),
            Some(&(
                StepName("merge".to_owned()),
                Outcome("return_to_development".to_owned())
            ))
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

fn audit_returned_to_development(
    store: &Sqlite,
    finding_role: &str,
) -> (jidoka_domain::pipeline::Pipeline, Course, u64) {
    use jidoka_domain::finding::Severity;
    use jidoka_factory_store::NewFinding;

    let definition = jidoka_factory_cli::pipelines::parse(
        r"
        [[steps]]
        name = 'develop'
        role = 'developer'
        routes = { done = 'audit' }
        [[steps]]
        name = 'audit'
        role = 'auditor'
        optional = true
        routes = { approved = 'review', changes_requested = 'develop', not_run = 'review' }
        [[steps]]
        name = 'review'
        role = 'reviewer'
        routes = { approved = 'merge' }
        [[steps]]
        name = 'merge'
        role = 'merger'
        factory_merge = true
        ends = ['merged']
        routes = { return_to_development = 'develop', return_to_review = 'review' }
        ",
    )
    .unwrap();
    let mut course = Course::begin(&definition);
    course
        .done(&definition, &Outcome("done".to_owned()))
        .unwrap();
    save_visit(store, &definition, &course, Some(HEAD), &[]);
    course.decide(&definition, true).unwrap();
    course
        .done(&definition, &Outcome("changes_requested".to_owned()))
        .unwrap();
    save_visit(store, &definition, &course, None, &[]);
    let finding = store
        .record_finding(
            &NewFinding {
                issue: ISSUE.to_owned(),
                step: "audit".to_owned(),
                role: finding_role.to_owned(),
                categories: vec!["correctness".to_owned()],
                severity: Severity::Major,
                location: "src/lib.rs".to_owned(),
                problem: "Rejecting valid input".to_owned(),
                fix: "Accept empty input".to_owned(),
                blocking: true,
            },
            10,
        )
        .unwrap();
    (definition, course, finding)
}

#[test]
fn a_finding_whose_owner_changed_needs_a_human_not_a_return_to_the_new_owner() {
    let (store, world, poller) = setup_empty_course();
    let (definition, mut course, _) = audit_returned_to_development(&store, "former-auditor");
    course
        .done(&definition, &Outcome("done".to_owned()))
        .unwrap();
    save_visit(&store, &definition, &course, Some(HEAD), &[]);
    course.decide(&definition, false).unwrap();
    save_visit(&store, &definition, &course, None, &[]);
    course
        .done(&definition, &Outcome("approved".to_owned()))
        .unwrap();
    save_visit(&store, &definition, &course, Some(HEAD), &[]);
    poll_clean(&poller);
    poll_clean(&poller);
    assert!(
        store
            .has_merge_handoff(ISSUE, "blocking-finding-owner")
            .unwrap()
    );
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.wait.unwrap().contains("former-auditor"));
    assert_eq!(progress.returns, []);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn skipped_audit_with_a_blocking_finding_returns_without_masking_failed_checks() {
    use jidoka_domain::finding::FindingStatus;
    use jidoka_factory_store::MergeDecisionPurpose;

    let (store, world, poller) = setup_empty_course();
    let (definition, mut course, finding) = audit_returned_to_development(&store, "auditor");
    let skip_and_approve = |course: &mut Course, head| {
        course
            .done(&definition, &Outcome("done".to_owned()))
            .unwrap();
        save_visit(&store, &definition, course, Some(head), &[]);
        course.decide(&definition, false).unwrap();
        save_visit(&store, &definition, course, None, &[]);
        course
            .done(&definition, &Outcome("approved".to_owned()))
            .unwrap();
        save_visit(&store, &definition, course, Some(head), &[]);
    };
    skip_and_approve(&mut course, HEAD);
    {
        let mut world = world.lock().unwrap();
        world.required = CheckConclusion::Fail;
        world.return_cap = Some(3);
    }
    poll_clean(&poller);
    poll_clean(&poller);
    let row = store.course(ISSUE).unwrap().unwrap();
    assert_eq!(row.state, State::At(StepName("develop".to_owned())));
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().returns[0].reasons,
        ["gate"]
    );

    world.lock().unwrap().required = CheckConclusion::Pass;
    skip_and_approve(&mut row.course(), HEAD);
    poll_clean(&poller);
    let row = store.course(ISSUE).unwrap().unwrap();
    assert_eq!(row.state, State::At(StepName("develop".to_owned())));
    assert!(store.merge_progress(ISSUE).unwrap().decision.is_none());

    world.lock().unwrap().change_head(OTHER, TREE);
    skip_and_approve(&mut row.course(), OTHER);
    poll_clean(&poller);
    let request = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(request.head, OTHER);
    assert_eq!(
        request.purpose,
        MergeDecisionPurpose::FindingReturn(finding)
    );
    assert!(
        store
            .message(request.message)
            .unwrap()
            .unwrap()
            .body
            .contains("audit")
    );
    poll_clean(&poller);
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().decision,
        Some(request.clone())
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );

    store
        .reply(request.message, Replier::Coordinator, None, "retry", 50)
        .unwrap();
    poll_clean(&poller);
    let mut course = store.course(ISSUE).unwrap().unwrap().course();
    course
        .done(&definition, &Outcome("done".to_owned()))
        .unwrap();
    assert_eq!(
        course.state(),
        &State::Deciding(StepName("audit".to_owned()))
    );
    save_visit(&store, &definition, &course, Some(OTHER), &[]);
    assert_eq!(store.open_findings(ISSUE, None).unwrap()[0].id, finding);
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    course.decide(&definition, true).unwrap();
    for step in ["audit", "review"] {
        course
            .done(&definition, &Outcome("approved".to_owned()))
            .unwrap();
        if step == "audit" {
            assert!(
                store
                    .update_finding(finding, FindingStatus::Fixed, 0, 60)
                    .unwrap()
            );
        }
        save_visit(&store, &definition, &course, Some(OTHER), &[]);
    }
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_same_tree_head_can_reuse_valid_evidence_only_after_fresh_review() {
    use jidoka_domain::evidence::WrqJobRecord;
    use jidoka_factory_cli::wrq::{WrqClient, WrqError};
    struct Evidence;
    impl WrqClient for Evidence {
        fn name(&self) -> &'static str {
            "wrq-smoke"
        }
        fn get_job(&self, job: &str) -> Result<WrqJobRecord, WrqError> {
            assert_eq!(job, "gate-1");
            Ok(WrqJobRecord {
                id: job.to_owned(),
                name: "gate".to_owned(),
                phase: "Ended".to_owned(),
                outcome: "Passed".to_owned(),
                project: Some("widgets".to_owned()),
                issue: Some(ISSUE.to_owned()),
                worker: Some("developer".to_owned()),
                worktree: None,
                content_hash: Some(TREE.to_owned()),
            })
        }
    }

    let (store, world, poller) = setup();
    let poller = poller.with_wrq(Arc::new(Evidence));
    let pipeline = dev();
    let mut course = store.course(ISSUE).unwrap().unwrap().course();
    course.done(&pipeline, &Outcome("done".to_owned())).unwrap();
    save_visit(
        &store,
        &pipeline,
        &course,
        Some(HEAD),
        &["gate-1".to_owned()],
    );
    poll_clean(&poller);
    course
        .done(&pipeline, &Outcome("approved".to_owned()))
        .unwrap();
    accept_visit(&store, &course, HEAD);
    {
        let mut forge = world.lock().unwrap();
        forge.pipeline_settings = Some(DEV_EVIDENCE);
        forge.change_head(OTHER, TREE);
    }
    poll_clean(&poller);
    let row = store.course(ISSUE).unwrap().unwrap();
    assert_eq!(row.state, State::At(StepName("review".to_owned())));
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let reviewer = store
        .current_workers()
        .unwrap()
        .into_iter()
        .find(|current| current.key.issue == ISSUE && current.key.role == "reviewer")
        .unwrap()
        .worker;
    let brief =
        jidoka_factory_cli::brief::build(&*store, &jidoka_factory_cli::layers::NoFiles, &reviewer)
            .unwrap()
            .unwrap();
    assert!(brief.verify_head);
    assert!(
        !brief.read_only,
        "the reviewing Agent can still run local checks"
    );
    assert!(!brief.text.contains("no shell"), "{}", brief.text);
    assert!(
        !brief
            .tools
            .iter()
            .any(|tool| matches!(tool.as_str(), "push" | "sync"))
    );
    let mut course = row.course();
    course
        .done(&pipeline, &Outcome("approved".to_owned()))
        .unwrap();
    accept_visit(&store, &course, OTHER);
    poll_clean(&poller);
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn optional_review_is_ready_while_deciding_and_skipped_work_needs_no_evidence() {
    optional_review(Some(HEAD));
}

#[test]
fn returning_to_optional_review_explains_the_missing_acceptance_to_the_coordinator() {
    optional_review(None);
}

fn optional_review(accepted: Option<&str>) {
    let (store, world, poller) = setup_empty_course();
    let definition = jidoka_factory_cli::pipelines::parse(
        r"
        [[steps]]
        name = 'develop'
        role = 'developer'
        routes = { done = 'ui' }
        [[steps]]
        name = 'ui'
        role = 'designer'
        optional = true
        routes = { done = 'review', not_run = 'review' }
        [[steps]]
        name = 'review'
        role = 'reviewer'
        optional = true
        routes = { approved = 'merge', not_run = 'develop' }
        [[steps]]
        name = 'merge'
        role = 'merger'
        factory_merge = true
        ends = ['merged']
        routes = { return_to_development = 'develop', return_to_review = 'review' }
    ",
    )
    .unwrap();
    let mut course = Course::begin(&definition);
    course
        .done(&definition, &Outcome("done".to_owned()))
        .unwrap();
    save_visit(&store, &definition, &course, Some(HEAD), &[]);
    poller.poll();
    assert!(world.lock().unwrap().mr.as_ref().unwrap().draft);
    course.decide(&definition, false).unwrap();
    save_visit(&store, &definition, &course, None, &[]);
    poll_clean(&poller);
    assert!(!world.lock().unwrap().mr.as_ref().unwrap().draft);
    world.lock().unwrap().pipeline_settings =
        Some("[[dev.steps]]\nname = 'ui'\nevidence = { jobs = ['ui-check'] }");
    course.decide(&definition, true).unwrap();
    course
        .done(&definition, &Outcome("approved".to_owned()))
        .unwrap();
    save_visit(&store, &definition, &course, accepted, &[]);
    poll_clean(&poller);
    if accepted.is_none() {
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::Deciding(StepName("review".to_owned()))
        );
        assert!(
            store
                .inbox(Some("widgets"), &Inbox::Coordinator, true, MessageId(0), 20)
                .unwrap()
                .iter()
                .any(|(_, message)| message.body.contains("Merge returned: no accepted review"))
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
        return;
    }
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn bad_settings_or_unreadable_changed_paths_never_start_merge_dispatch() {
    for (settings, complete_paths, lose_checks, expected) in [
        (None, true, false, "Select a CI mode"),
        (
            Some("ci_mode = 'main'\nmerge_method = 'squash'"),
            false,
            true,
            "Select a Repair mode for CI mode `main`",
        ),
        (
            Some("ci_mode = 'main'\nmerge_method = 'squash'\nrepair_mode = 'block'"),
            true,
            false,
            "cannot merge until",
        ),
        (
            Some("ci_mode = 'forge'\nmerge_method = 'rebase'"),
            true,
            true,
            "merge method",
        ),
        (
            Some("ci_mode = 'forge'"),
            false,
            true,
            "select a merge method",
        ),
        (
            Some("ci_mode = 'forge'\nmerge_method = 'squash'"),
            false,
            false,
            "incomplete changed-path comparison",
        ),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        {
            let mut forge = world.lock().unwrap();
            forge.merge_settings = settings;
            forge.complete_paths = complete_paths;
            forge.lose_checks = lose_checks;
        }
        poller.poll();
        poller.poll();
        let progress = store.merge_progress(ISSUE).unwrap();
        assert!(progress.wait.unwrap().contains(expected), "{expected}");
        assert!(progress.intent.is_none());
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn a_disallowed_method_records_a_rules_failure_until_the_method_is_corrected() {
    use jidoka_factory_store::{FailureId, Failures};

    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().merge_settings = Some("ci_mode = 'forge'\nmerge_method = 'rebase'");
    poll_clean(&poller);
    poll_clean(&poller);
    let failures = || {
        store
            .failures(Some("merge_rules_mismatch"), true, FailureId(0), 10)
            .unwrap()
    };
    let open = failures();
    let [(_, failure)] = open.as_slice() else {
        panic!("expected one repository rules failure");
    };
    assert_eq!(failure.subject.seen_by.as_deref(), Some("widgets"));
    let wait = store.merge_progress(ISSUE).unwrap().wait.unwrap();
    assert!(wait.contains("`rebase` is not allowed"));
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().merge_settings = Some("ci_mode = 'forge'\nmerge_method = 'squash'");
    poll_clean(&poller);
    assert_eq!(failures().len(), 0);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn valid_settings_retire_only_the_configuration_handoff() {
    for old in [
        None,
        Some("ci_mode = 'forge'"),
        Some("ci_mode = 'main'\nmerge_method = 'squash'\nrepair_mode = 'block'"),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world.lock().unwrap().merge_settings = old;
        poll_clean(&poller);
        poll_clean(&poller);
        let human = || {
            store
                .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
                .unwrap()
        };
        assert!(
            store
                .has_merge_handoff(ISSUE, "merge-configuration")
                .unwrap()
        );
        let (missing, _) = human().into_iter().next().unwrap();
        store
            .ensure_merge_handoff(ISSUE, "other-reconciliation", "Resolve another concern", 10)
            .unwrap();

        world.lock().unwrap().merge_settings = Some("ci_mode = 'forge'\nmerge_method = 'squash'");
        poll_clean(&poller);
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::Completed
        );
        assert_eq!(
            store.message(missing).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
        let inbox = human();
        assert_eq!(inbox.len(), 1);
        assert!(inbox.first().unwrap().1.body.contains("another concern"));
    }
}

#[test]
fn required_rebase_returns_the_course_and_tells_the_developer_why() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().up_to_date = false;
    poller.poll();
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let agent = Inbox::Agent {
        issue: ISSUE.to_owned(),
        role: "developer".to_owned(),
    };
    assert!(
        store
            .inbox(Some("widgets"), &agent, false, MessageId(0), 20)
            .unwrap()
            .iter()
            .any(|(_, message)| message.body.contains("rebased"))
    );
}

#[test]
fn a_branch_ahead_of_the_request_waits_for_a_consistent_head() {
    let (store, world, poller) = setup();
    poll_clean(&poller);
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().published.as_mut().unwrap().sha = OTHER.to_owned();
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(
        progress
            .wait
            .unwrap()
            .contains("consistent Forge observation")
    );
    assert!(progress.intent.is_none());
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_return_without_a_routed_outpost_waits_without_consuming_the_return() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().required = CheckConclusion::Fail;
    poll_clean(&poller.with_outposts(Vec::new()));
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.wait.unwrap().contains("no authorized Outpost"));
    assert_eq!(progress.returns, []);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn changed_tree_returns_to_development_before_any_merge_write() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world
        .lock()
        .unwrap()
        .change_head(OTHER, "cccccccccccccccccccccccccccccccccccccccc");
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_merge_return_waits_for_quota_with_the_reset_then_resumes() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, QuotaReport, SubscriptionId};
    use jidoka_factory_store::{Quotas, RoleCandidate, RoleSetting};

    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    store
        .set_role_setting(
            "global",
            "developer",
            &RoleSetting {
                candidates: Some(vec![RoleCandidate {
                    kind: "claude-code".to_owned(),
                    model: "sonnet".to_owned(),
                    effort: None,
                    subscription: None,
                    max_utilization_pct: Some(85),
                }]),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    store
        .set_capabilities(
            "o1",
            &[Capability {
                outpost: "o1".to_owned(),
                host: "host".to_owned(),
                kind: AgentKind::ClaudeCode,
                model: "sonnet".to_owned(),
                subscription: SubscriptionId::new("sub"),
            }],
        )
        .unwrap();
    let quota = |utilization_pct, reported_at_ms| QuotaReport {
        subscription: SubscriptionId::new("sub"),
        utilization_pct,
        window: "5h".to_owned(),
        resets_at_ms: Some(i64::MAX),
        cooldown_until_ms: None,
        reported_at_ms,
    };
    store.upsert_quotas(&[quota(100, 1)]).unwrap();
    world.lock().unwrap().change_head(OTHER, NEXT_BASE);
    poll_clean(&poller);
    let wait = store.merge_progress(ISSUE).unwrap().wait.unwrap();
    assert!(
        wait.contains("quota") && wait.contains(&i64::MAX.to_string()),
        "{wait}"
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    store.upsert_quotas(&[quota(1, 2)]).unwrap();
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn lost_merge_reply_reconciles_after_restart_when_the_issue_is_already_closed() {
    let (store, world, first) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    first.poll();
    world.lock().unwrap().land_but_lose_reply = true;
    assert_eq!(first.poll().1.len(), 1);
    let second = poller(&store, &world);
    poll_clean(&second);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(world.lock().unwrap().labels, ["completed"]);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
}

#[test]
fn confidential_issue_allows_read_only_confirmation_but_no_issue_writes() {
    for (private_before_poll, reported_by_index) in [(false, false), (true, false), (true, true)] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        world.lock().unwrap().land_but_lose_reply = true;
        assert!(!poller.poll().1.is_empty());
        {
            let mut forge = world.lock().unwrap();
            forge.open = true;
            forge.confidential_on_input_scan = !private_before_poll;
            forge.confidential = private_before_poll;
            forge.list_confidential_issue = reported_by_index;
        }
        let (_, troubles) = poller.poll();
        assert_eq!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("issue is confidential")),
            !reported_by_index
        );
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::Completed
        );
        assert_eq!(store.pending_intents("widgets").unwrap(), []);
        assert!(!store.merge_progress(ISSUE).unwrap().finalized);
        let forge = world.lock().unwrap();
        assert!(forge.open);
        assert_eq!(forge.labels, Vec::<String>::new());
        assert_eq!(forge.merge_calls, 1);
    }
}

#[test]
fn recorded_request_inputs_still_reconcile_when_request_details_cannot_be_read() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    {
        let mut forge = world.lock().unwrap();
        forge.lose_request_detail = true;
        forge
            .inputs
            .push(landing_input("code", "Readable despite detail outage"));
    }
    let (_, troubles) = poller.poll();
    assert!(troubles.iter().any(|trouble| {
        trouble
            .what
            .contains("cannot read recorded merge request details")
    }));
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    let id = inbox
        .into_iter()
        .find(|(_, message)| message.body.contains("Readable despite detail outage"))
        .unwrap()
        .0;
    world.lock().unwrap().inputs.clear();
    poller.poll();
    assert_eq!(
        store.message(id).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn inputs_on_a_reported_merge_still_reconcile_while_its_expected_head_is_unconfirmed() {
    for (issue_open, history_outage) in [(true, false), (false, false), (true, true), (false, true)]
    {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        world.lock().unwrap().land_but_lose_reply = true;
        assert!(!poller.poll().1.is_empty());
        {
            let mut forge = world.lock().unwrap();
            forge.open = issue_open;
            forge.merged_from = None;
            forge.lose_merge_source_read = history_outage;
            forge.inputs.push(landing_input(
                "code",
                "Unresolved on the recorded merge request",
            ));
        }
        let (_, troubles) = poller.poll();
        assert_eq!(
            troubles.iter().any(|trouble| trouble
                .what
                .contains("cannot read the historical merge source")),
            history_outage
        );
        let history = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        let id = history
            .into_iter()
            .find(|(_, message)| {
                message
                    .body
                    .contains("Unresolved on the recorded merge request")
            })
            .unwrap()
            .0;
        world.lock().unwrap().inputs.clear();
        poller.poll();
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::At(StepName("merge".to_owned()))
        );
        assert_eq!(world.lock().unwrap().merge_calls, 1);
    }
}

#[test]
fn confirming_a_merge_retires_handoffs_that_only_blocked_automatic_merge() {
    for (open, state, settings_missing, subject) in [
        (
            true,
            MergeRequestState::Closed,
            false,
            "closed-merge-request",
        ),
        (false, MergeRequestState::Open, false, "closed-issue"),
        (true, MergeRequestState::Open, true, "merge-configuration"),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        world.lock().unwrap().land_but_lose_reply = true;
        assert!(!poller.poll().1.is_empty());

        {
            let mut forge = world.lock().unwrap();
            forge.open = open;
            forge.mr.as_mut().unwrap().state = state;
            if settings_missing {
                forge.merge_settings = None;
            }
        }
        poll_clean(&poller);
        assert!(store.has_merge_handoff(ISSUE, subject).unwrap());

        world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Merged;
        poll_clean(&poller);
        assert!(!store.has_merge_handoff(ISSUE, subject).unwrap());
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::Completed
        );
        assert_eq!(world.lock().unwrap().merge_calls, 1);
    }
}

#[test]
fn a_lost_merge_reply_is_confirmed_before_the_issue_becomes_readable_again() {
    let (store, world, first) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    first.poll();
    world.lock().unwrap().land_but_lose_reply = true;
    assert!(!first.poll().1.is_empty());

    let source = world.lock().unwrap().merged_from.take().unwrap();
    poll_clean(&first);
    let intent = store.merge_progress(ISSUE).unwrap().intent.unwrap();
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let handoff = inbox
        .iter()
        .find(|(_, message)| {
            message
                .body
                .contains("cannot confirm a merge from the head")
        })
        .unwrap()
        .0;
    assert!(
        store
            .has_merge_handoff(ISSUE, "unconfirmed-source-head")
            .unwrap()
    );
    store
        .ensure_merge_handoff(ISSUE, "other-reconciliation", "Resolve another concern", 10)
        .unwrap();

    {
        let mut forge = world.lock().unwrap();
        forge.open = true;
        forge.lose_issues = true;
        forge.merged_from = Some(source);
    }
    let restarted = poller(&store, &world);
    assert!(!restarted.poll().1.is_empty());
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert!(
        store
            .intent_by_id(&intent)
            .unwrap()
            .unwrap()
            .completed_at
            .is_some()
    );
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(!progress.finalized);
    assert!(
        progress
            .wait
            .unwrap()
            .contains("Cannot read the Forge issue")
    );
    assert_eq!(
        store.message(handoff).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert!(
        store
            .has_merge_handoff(ISSUE, "other-reconciliation")
            .unwrap()
    );
    {
        let mut forge = world.lock().unwrap();
        assert_eq!(forge.merge_calls, 1);
        assert!(forge.open);
        assert_eq!(forge.labels, Vec::<String>::new());
        forge.lose_issues = false;
    }

    poll_clean(&restarted);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.finalized);
    assert!(progress.wait.is_none());
    let forge = world.lock().unwrap();
    assert_eq!(forge.merge_calls, 1);
    assert_eq!(forge.labels, ["completed"]);
    assert!(!forge.open);
}

#[test]
fn a_success_receipt_survives_an_unreadable_merge_request_and_restart() {
    let (store, world, first) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    first.poll();
    world.lock().unwrap().lose_merge_observation = true;
    assert!(!first.poll().1.is_empty());
    assert!(store.merge_progress(ISSUE).unwrap().receipt);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert!(world.lock().unwrap().merged_from.is_none());
    let restarted = poller(&store, &world);
    poll_clean(&restarted);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(store.pending_intents("widgets").unwrap(), []);
    let forge = world.lock().unwrap();
    assert_eq!(forge.merge_calls, 1);
    assert!(!forge.open);
}

#[test]
fn lost_close_reply_retries_completion_without_sending_a_merge_again() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().close_but_lose_reply = true;
    assert_eq!(poller.poll().1.len(), 1);
    assert!(!world.lock().unwrap().open);
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert!(store.merge_progress(ISSUE).unwrap().finalized);
}

#[test]
fn unrelated_merge_cannot_confirm_the_pending_intent() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().land_but_lose_reply = true;
    poller.poll();
    world.lock().unwrap().merged_from = Some(OTHER.to_owned());
    poller.poll();
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(store.pending_intents("widgets").unwrap().len(), 1);
    assert_eq!(world.lock().unwrap().labels, [] as [String; 0]);
}

#[test]
fn issue_input_reaches_the_active_role_before_any_published_branch() {
    let (store, world, poller) = setup();
    {
        let mut forge = world.lock().unwrap();
        forge.published = None;
        forge.inputs.push(InputThread {
            source: "issue".to_owned(),
            id: 8,
            comments: vec![Comment {
                id: 8,
                author: "owner".to_owned(),
                body: "Clarify the work".to_owned(),
            }],
            author_ids: [(8, "1".to_owned())].into(),
            resolved: false,
            resolver_id: None,
            resolved_through: None,
        });
    }
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().opened, 0);
    let agent = Inbox::Agent {
        issue: ISSUE.to_owned(),
        role: "developer".to_owned(),
    };
    let messages = store
        .inbox(Some("widgets"), &agent, true, MessageId(0), 10)
        .unwrap();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].1.body.contains("Clarify the work"));
}

#[test]
fn issue_input_does_not_inherit_authority_from_another_provider_at_the_same_endpoint() {
    let (store, world, _) = setup();
    let poller = poller_on(&store, &world, "forgejo");
    {
        let mut forge = world.lock().unwrap();
        forge.published = None;
        forge.inputs.push(InputThread {
            source: "issue".to_owned(),
            id: 8,
            comments: vec![Comment {
                id: 8,
                author: "owner".to_owned(),
                body: "Clarify the work".to_owned(),
            }],
            author_ids: [(8, "1".to_owned())].into(),
            resolved: false,
            resolver_id: None,
            resolved_through: None,
        });
    }

    poll_clean(&poller);

    let agent = Inbox::Agent {
        issue: ISSUE.to_owned(),
        role: "developer".to_owned(),
    };
    let messages = store
        .inbox(Some("widgets"), &agent, true, MessageId(0), 10)
        .unwrap();
    assert_eq!(messages, Vec::new());
}

#[test]
fn unresolved_forge_input_blocks_merge_after_sign_in_is_disabled() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().inputs.push(InputThread {
        source: "issue".to_owned(),
        id: 8,
        comments: vec![Comment {
            id: 8,
            author: "owner".to_owned(),
            body: "Check the deployment".to_owned(),
        }],
        author_ids: [(8, "1".to_owned())].into(),
        resolved: false,
        resolver_id: None,
        resolved_through: None,
    });
    poller.poll();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    assert!(store.remove_sign_in_forge("github").unwrap());
    assert_eq!(store.sign_in_forges().unwrap(), Vec::new());
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    {
        let mut forge = world.lock().unwrap();
        let thread = &mut forge.inputs[0];
        thread.resolved = true;
        thread.resolver_id = Some("1".to_owned());
        thread.resolved_through = Some(8);
    }
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn human_and_coordinator_inboxes_show_all_comments_covered_by_a_resolution() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    let comment = |id, body: &str| Comment {
        id,
        author: "owner".to_owned(),
        body: body.to_owned(),
    };
    world.lock().unwrap().inputs.push(InputThread {
        source: "issue".to_owned(),
        id: 21,
        comments: vec![
            comment(21, "Check the deployment"),
            comment(4, "Untrusted reply"),
            comment(9, "Check the permissions too"),
        ],
        author_ids: [
            (21, "1".to_owned()),
            (4, "56".to_owned()),
            (9, "1".to_owned()),
        ]
        .into(),
        resolved: false,
        resolver_id: None,
        resolved_through: None,
    });
    poller.poll();
    poll_clean(&poller);
    let latest = |inbox| {
        store
            .inbox(Some("widgets"), &inbox, true, MessageId(0), 10)
            .unwrap()
            .into_iter()
            .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
            .unwrap()
    };
    let (first, original) = latest(Inbox::Human);
    let (_, coordinator) = latest(Inbox::Coordinator);
    for body in [&original.body, &coordinator.body] {
        assert!(body.contains("Check the deployment"));
        assert!(body.contains("Check the permissions too"));
        assert!(body.find("Check the deployment") < body.find("Check the permissions too"));
        assert!(!body.contains("Untrusted reply"));
    }
    {
        let mut forge = world.lock().unwrap();
        forge.inputs[0]
            .comments
            .push(comment(2, "Check the backup"));
        forge.inputs[0].author_ids.insert(2, "1".to_owned());
    }
    let actor = GuardedActor::User(jidoka_auth::UserId(1));
    store.resolve_forge_input(first, &actor, 20).unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let (fresh, replacement) = latest(Inbox::Human);
    assert!(replacement.body.contains("Check the backup"));
    assert!(!replacement.body.contains("Check the deployment"));
    store.resolve_forge_input(fresh, &actor, 21).unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn human_input_resolution_is_not_a_steering_reply_and_is_bound_to_the_latest_comment() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    let comment = |id| Comment {
        id,
        author: "owner".to_owned(),
        body: format!("Address {id}"),
    };
    world.lock().unwrap().inputs.push(InputThread {
        source: "issue".to_owned(),
        id: 8,
        comments: vec![comment(8)],
        author_ids: [(8, "1".to_owned())].into(),
        resolved: false,
        resolver_id: None,
        resolved_through: None,
    });
    poller.poll();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let human = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, false, MessageId(0), 20)
            .unwrap()
    };
    let (first, _) = human()
        .into_iter()
        .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        .unwrap();
    assert_ne!(
        jidoka_factory_cli::coordinator::requests(&*store, "widgets", MessageId(0), 20).unwrap(),
        Vec::new()
    );
    let _ = store
        .reply(
            first,
            Replier::Person,
            Some(jidoka_auth::UserId(1)),
            "I will look",
            20,
        )
        .unwrap_err();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    store
        .resolve_forge_input(first, &GuardedActor::User(jidoka_auth::UserId(1)), 21)
        .unwrap();
    {
        let mut world = world.lock().unwrap();
        world.inputs[0].comments.push(comment(9));
        world.inputs[0].author_ids.insert(9, "1".to_owned());
        world.inputs[0].comments.push(Comment {
            id: 10,
            author: "owner".to_owned(),
            body: "Same login, not the authorized account".to_owned(),
        });
        world.inputs[0].author_ids.insert(10, "56".to_owned());
    }
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let messages = human();
    assert!(
        messages
            .iter()
            .all(|(_, message)| !message.body.contains("not the authorized account"))
    );
    let (current, _) = messages
        .into_iter()
        .find(|(_, message)| message.body.contains("Address 9"))
        .unwrap();
    store
        .resolve_forge_input(current, &GuardedActor::User(jidoka_auth::UserId(1)), 22)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn editing_a_resolved_forge_input_holds_the_merge_until_that_text_is_resolved() {
    for restore in [false, true] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world.lock().unwrap().inputs.push(InputThread {
            source: "issue".to_owned(),
            id: 8,
            comments: vec![Comment {
                id: 8,
                author: "owner".to_owned(),
                body: "Check the logs".to_owned(),
            }],
            author_ids: [(8, "1".to_owned())].into(),
            resolved: false,
            resolver_id: None,
            resolved_through: None,
        });
        poll_clean(&poller);
        poll_clean(&poller);
        let current = || {
            store
                .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
                .unwrap()
                .into_iter()
                .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        };
        let (previous, _) = current().unwrap();
        let actor = GuardedActor::User(jidoka_auth::UserId(1));
        store.resolve_forge_input(previous, &actor, 20).unwrap();

        world.lock().unwrap().inputs[0].comments[0].body =
            "Check permissions before landing".to_owned();
        poll_clean(&poller);
        let (refreshed, input) = current().unwrap();
        assert_ne!(refreshed, previous);
        assert!(input.body.contains("Check permissions before landing"));
        assert_eq!(world.lock().unwrap().merge_calls, 0);

        if restore {
            world.lock().unwrap().inputs[0].comments[0].body = "Check the logs".to_owned();
        } else {
            store.resolve_forge_input(refreshed, &actor, 21).unwrap();
        }
        poll_clean(&poller);
        assert!(current().is_none());
        assert_eq!(world.lock().unwrap().merge_calls, 1);
    }
}

#[test]
fn passing_checks_retire_an_unanswered_return_request() {
    use jidoka_factory_store::MergeDecisionPurpose;
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut world = world.lock().unwrap();
        world.return_cap = Some(0);
        world.required = CheckConclusion::Fail;
    }
    poll_clean(&poller);
    poll_clean(&poller);
    let request = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(
        request.purpose,
        MergeDecisionPurpose::Return(vec!["gate".to_owned()])
    );
    poll_clean(&poller);
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().decision,
        Some(request.clone())
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().required = CheckConclusion::Pass;
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(
        store.message(request.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn repeating_a_check_failure_on_the_same_head_asks_the_coordinator_instead_of_placing_again() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Fail;
    poller.poll();
    poll_clean(&poller);
    let row = store.course(ISSUE).unwrap().unwrap();
    assert_eq!(row.state, State::At(StepName("develop".to_owned())));
    assert_eq!(store.merge_progress(ISSUE).unwrap().returns.len(), 1);
    let agent = Inbox::Agent {
        issue: ISSUE.to_owned(),
        role: "developer".to_owned(),
    };
    assert!(
        store
            .inbox(Some("widgets"), &agent, false, MessageId(0), 20)
            .unwrap()
            .iter()
            .any(|(_, message)| message.body.contains("gate"))
    );
    let mut course = Course::restore(row.state, row.visits);
    for outcome in ["done", "approved"] {
        course.done(&dev(), &Outcome(outcome.to_owned())).unwrap();
        accept_visit(&store, &course, HEAD);
    }
    poll_clean(&poller);
    let asked = store.merge_progress(ISSUE).unwrap();
    let request = asked.decision.unwrap().message;
    let msg = store.message(request).unwrap().unwrap();
    assert!(msg.body.contains("gate"));
    assert!(msg.body.contains(HEAD));
    poll_clean(&poller);
    let still_waiting = store.merge_progress(ISSUE).unwrap();
    assert_eq!(still_waiting.decision.unwrap().message, request);
    assert_eq!(still_waiting.returns.len(), 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

fn landing_input(source: &str, body: &str) -> InputThread {
    InputThread {
        source: source.to_owned(),
        id: 8,
        comments: vec![Comment {
            id: 8,
            author: "owner".to_owned(),
            body: body.to_owned(),
        }],
        author_ids: [(8, "1".to_owned())].into(),
        resolved: false,
        resolver_id: None,
        resolved_through: None,
    }
}

#[test]
fn a_failed_required_check_returns_the_course_without_resolving_its_input() {
    for (complete_paths, lose_inputs, required) in [
        (true, false, CheckConclusion::ActionRequiredWithFailure),
        (false, false, CheckConclusion::Fail),
        (true, true, CheckConclusion::Fail),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world
            .lock()
            .unwrap()
            .inputs
            .push(landing_input("issue", "Keep this under review"));
        poll_clean(&poller);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.required = required;
            forge.complete_paths = complete_paths;
            forge.lose_inputs = lose_inputs;
        }
        poll_clean(&poller);
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::At(StepName("develop".to_owned()))
        );
        assert_eq!(
            store.merge_progress(ISSUE).unwrap().returns[0].reasons,
            ["gate"]
        );
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        assert!(
            inbox
                .iter()
                .any(|(_, message)| message.body.contains("Keep this under review"))
        );
        assert_eq!(
            inbox
                .iter()
                .any(|(_, message)| message.body.contains("awaits approval on the Forge")),
            required == CheckConclusion::ActionRequiredWithFailure
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn deleted_forge_inputs_close_only_after_a_complete_observation() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().inputs = vec![
        landing_input("issue", "Check the Issue"),
        landing_input("code", "Check the merge request"),
    ];
    poll_clean(&poller);
    poll_clean(&poller);
    let inputs = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
    };
    let before = inputs();
    assert_eq!(before.len(), 2);

    {
        let mut forge = world.lock().unwrap();
        forge.inputs.clear();
        forge.lose_inputs = true;
    }
    assert!(!poller.poll().1.is_empty());
    assert_eq!(inputs(), before);
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().lose_inputs = false;
    poll_clean(&poller);
    assert_eq!(inputs(), Vec::new());
    for (id, _) in before {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
    }
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_closed_issue_without_a_first_push_still_retires_its_deleted_input() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned"], HEAD);
    {
        let mut forge = world.lock().unwrap();
        forge.published = None;
        forge
            .inputs
            .push(landing_input("issue", "Unresolved before the first push"));
    }
    poll_clean(&poller);
    let agent = Inbox::Agent {
        issue: ISSUE.to_owned(),
        role: "developer".to_owned(),
    };
    let id = store
        .inbox(Some("widgets"), &agent, true, MessageId(0), 20)
        .unwrap()
        .into_iter()
        .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        .unwrap()
        .0;
    assert_eq!(store.merge_progress(ISSUE).unwrap().version, 0);
    {
        let mut forge = world.lock().unwrap();
        forge.open = false;
        forge.inputs.clear();
    }
    poll_clean(&poller);
    assert_eq!(
        store.message(id).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    let forge = world.lock().unwrap();
    assert_eq!(forge.opened, 0);
    assert_eq!(forge.merge_calls, 0);
}

#[test]
fn confirmed_confidentiality_withdraws_input_from_the_project_inboxes() {
    for during_input_scan in [false, true] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world
            .lock()
            .unwrap()
            .inputs
            .push(landing_input("issue", "No longer public"));
        poll_clean(&poller);
        poll_clean(&poller);
        let inbox = |destination| {
            store
                .inbox(Some("widgets"), &destination, false, MessageId(0), 20)
                .unwrap()
        };
        let original = inbox(Inbox::Human)
            .into_iter()
            .find(|(_, message)| message.body.contains("No longer public"))
            .unwrap()
            .0;
        {
            let mut forge = world.lock().unwrap();
            forge.confidential = !during_input_scan;
            forge.confidential_on_input_scan = during_input_scan;
        }
        let (_, troubles) = poller.poll();
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("issue is confidential"))
        );
        for destination in [Inbox::Human, Inbox::Coordinator] {
            assert!(
                inbox(destination)
                    .iter()
                    .all(|(_, message)| !message.body.contains("No longer public"))
            );
        }
        assert!(matches!(
            store.resolve_forge_input(original, &GuardedActor::User(jidoka_auth::UserId(1)), 40),
            Err(jidoka_factory_store::Error::Message(
                jidoka_domain::message::Refusal::NotOpen
            ))
        ));
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn confirmed_confidential_ids_withdraw_closed_history_without_an_unfinished_merge() {
    for completed in [false, true] {
        let (store, world, poller) = setup();
        set_course(
            &store,
            if completed {
                &["planned", "done", "approved"]
            } else {
                &["planned"]
            },
            HEAD,
        );
        let destination = if completed {
            Inbox::Human
        } else {
            world.lock().unwrap().published = None;
            Inbox::Agent {
                issue: ISSUE.to_owned(),
                role: "developer".to_owned(),
            }
        };
        world
            .lock()
            .unwrap()
            .inputs
            .push(landing_input("issue", "Later made confidential"));
        poll_clean(&poller);
        if completed {
            poll_clean(&poller);
        }
        let history = || {
            store
                .inbox(Some("widgets"), &destination, false, MessageId(0), 20)
                .unwrap()
        };
        assert!(
            history()
                .iter()
                .any(|(_, message)| message.body.contains("Later made confidential"))
        );
        world.lock().unwrap().inputs.clear();
        poll_clean(&poller);
        assert!(
            history()
                .iter()
                .all(|(_, message)| message.state != jidoka_factory_store::State::Open)
        );
        assert_eq!(
            store.unfinished_merges("widgets").unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(store.merge_progress(ISSUE).unwrap().finalized, completed);

        {
            let mut forge = world.lock().unwrap();
            assert_eq!(forge.open, !completed);
            forge.confidential = true;
            forge.list_confidential_issue = true;
            forge.lose_confidential_index = true;
        }
        let held = store.try_lock_merge(ISSUE).unwrap().unwrap();
        let (_, troubles) = poller.poll();
        drop(held);
        assert!(troubles.iter().any(|trouble| {
            trouble
                .what
                .contains("cannot finish reading confidential Forge issues")
        }));
        assert!(
            history()
                .iter()
                .all(|(_, message)| !message.body.contains("Later made confidential"))
        );
        assert_eq!(world.lock().unwrap().merge_calls, u32::from(completed));
    }
}

#[test]
fn an_incomplete_confidential_index_does_not_block_a_public_issues_first_push() {
    let (_, world, poller) = setup();
    world.lock().unwrap().lose_confidential_index = true;
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("confidential index page unavailable"))
    );
    let forge = world.lock().unwrap();
    assert_eq!(forge.opened, 1);
    assert!(forge.mr.as_ref().unwrap().draft);
}

#[test]
fn inputs_are_reconciled_when_either_the_issue_or_its_request_closes() {
    for (issue_open, request_closed, handoff) in [
        (true, true, "missing-merge-intent"),
        (false, true, "missing-merge-intent"),
        (false, false, "closed-issue"),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world
            .lock()
            .unwrap()
            .inputs
            .push(landing_input("code", "Former concern on the request"));
        poll_clean(&poller);
        poll_clean(&poller);
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        let (input, _) = inbox
            .iter()
            .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
            .unwrap();
        {
            let mut forge = world.lock().unwrap();
            if request_closed {
                forge.mr.as_mut().unwrap().state = MergeRequestState::Closed;
            }
            forge.open = issue_open;
            forge.inputs.clear();
        }
        poll_clean(&poller);
        assert_eq!(
            store.message(*input).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
        assert!(store.has_merge_handoff(ISSUE, handoff).unwrap());
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn a_conversation_missing_from_one_scan_does_not_close_the_input_or_allow_merge() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world
        .lock()
        .unwrap()
        .inputs
        .push(landing_input("code", "Keep this unresolved concern"));
    poll_clean(&poller);
    poll_clean(&poller);
    let id = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap()
        .into_iter()
        .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        .unwrap()
        .0;

    world.lock().unwrap().omit_input_snapshot_once = true;
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("Inputs changed while being read"))
    );
    assert_eq!(
        store.message(id).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().inputs.clear();
    poll_clean(&poller);
    assert_eq!(
        store.message(id).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_review_and_a_request_comment_can_share_an_id_without_hiding_either_input() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().inputs = vec![
        landing_input("merge_request:review", "Review text"),
        landing_input("merge_request", "Follow-up comment"),
    ];
    poll_clean(&poller);
    poll_clean(&poller);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    for body in ["Review text", "Follow-up comment"] {
        assert!(inbox.iter().any(|(_, message)| message.body.contains(body)));
    }
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn input_projections_are_unchanged_when_the_forge_snapshot_is_rejected() {
    for case in 0..5 {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        world
            .lock()
            .unwrap()
            .inputs
            .push(landing_input("code", "Previously shown"));
        poll_clean(&poller);
        poll_clean(&poller);
        let inbox = || {
            store
                .inbox(Some("widgets"), &Inbox::Human, false, MessageId(0), 20)
                .unwrap()
        };
        let original = inbox();
        assert_eq!(original.len(), 1);
        {
            let mut forge = world.lock().unwrap();
            forge.inputs[0].comments[0].body = "Unconfirmed edit".to_owned();
            match case {
                0 => {
                    let mut duplicate = landing_input("code", "Duplicate conversation");
                    duplicate.comments[0].id = 9;
                    duplicate.author_ids.insert(9, "1".to_owned());
                    forge.inputs.push(duplicate);
                }
                1 => forge.inputs[0].author_ids.clear(),
                4 => forge
                    .inputs
                    .push(landing_input("unknown", "Unscoped comment")),
                2 => {
                    let thread = &mut forge.inputs[0];
                    thread.comments.push(thread.comments[0].clone());
                    thread.author_ids.insert(8, "99".to_owned());
                }
                _ => {
                    let mut other = landing_input("code", "Same note under a different thread");
                    other.id = 9;
                    other.author_ids.insert(8, "99".to_owned());
                    forge.inputs.push(other);
                }
            }
        }
        assert!(!poller.poll().1.is_empty());
        assert_eq!(inbox(), original);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn losing_project_write_access_retires_an_authors_open_input_without_resolving_it() {
    use jidoka_auth::{Access, Account, ProjectId, UserId};
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    let admins = [("github".to_owned(), "writer".to_owned())];
    let project = ProjectId("widgets".to_owned());
    let mut writer = UserId(0);
    store
        .change_directory(&admins, 10, "new writer", &mut |directory| {
            writer = directory.forge_sign_in(
                &Account {
                    forge: "github".to_owned(),
                    id: "2".to_owned(),
                    username: "writer".to_owned(),
                },
                10,
            )?;
            directory.grant(UserId(1), &project, writer, Access::Write)
        })
        .unwrap();
    let mut thread = landing_input("issue", "Review the permissions");
    thread.author_ids.insert(8, "2".to_owned());
    world.lock().unwrap().inputs.push(thread);
    poll_clean(&poller);
    poll_clean(&poller);
    let inbox = |route| {
        store
            .inbox(Some("widgets"), &route, true, MessageId(0), 20)
            .unwrap()
    };
    let original = [inbox(Inbox::Human)[0].0, inbox(Inbox::Coordinator)[0].0];
    store
        .change_directory(&[], 11, "revoke write access", &mut |directory| {
            directory.grant(UserId(1), &project, writer, Access::Read)
        })
        .unwrap();
    poll_clean(&poller);
    for id in original {
        assert_eq!(
            store.message(id).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
    }
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn an_input_from_a_newly_authorized_writer_blocks_a_merge_during_the_same_pass() {
    use jidoka_auth::{Access, Account, ProjectId, UserId};
    use jidoka_factory_store::People as _;

    for at in [AccessChangeAt::InputRead, AccessChangeAt::ChangedPaths] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        let mut writer = UserId(0);
        store
            .change_directory(
                &[("github".to_owned(), "writer".to_owned())],
                10,
                "new reader",
                &mut |directory| {
                    writer = directory.forge_sign_in(
                        &Account {
                            forge: "github".to_owned(),
                            id: "2".to_owned(),
                            username: "writer".to_owned(),
                        },
                        10,
                    )?;
                    directory.grant(
                        UserId(1),
                        &ProjectId("widgets".to_owned()),
                        writer,
                        Access::Read,
                    )
                },
            )
            .unwrap();
        world.lock().unwrap().required = CheckConclusion::Pending;
        poll_clean(&poller);
        let mut input = landing_input("code", "Newly authorized Input still needs a decision");
        input.author_ids.insert(8, "2".to_owned());
        let access_store = Arc::clone(&store);
        {
            let mut forge = world.lock().unwrap();
            forge.inputs.push(input);
            forge.required = CheckConclusion::Pass;
            forge.change_access = Some((
                at,
                Box::new(move || {
                    access_store
                        .change_directory(&[], 11, "grant write Access", &mut |directory| {
                            directory.grant(
                                UserId(1),
                                &ProjectId("widgets".to_owned()),
                                writer,
                                Access::Write,
                            )
                        })
                        .unwrap();
                }),
            ));
        }
        poller.poll();
        assert_eq!(world.lock().unwrap().merge_calls, 0);
        poll_clean(&poller);
        assert!(
            store
                .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
                .unwrap()
                .iter()
                .any(|(_, message)| message.body.contains("Newly authorized Input"))
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn an_input_added_after_the_gate_scan_still_blocks_native_dispatch() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    {
        let mut forge = world.lock().unwrap();
        forge.required = CheckConclusion::Pass;
        forge.add_input_after_scan = true;
    }
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    assert!(
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
            .iter()
            .any(|(_, message)| message
                .body
                .contains("Input posted while checking changed paths"))
    );
}

#[test]
fn guarded_approval_can_be_recorded_while_an_input_independently_holds_the_merge() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut forge = world.lock().unwrap();
        forge.guarded = true;
        forge
            .inputs
            .push(landing_input("issue", "Verify deployment permissions"));
    }
    poll_clean(&poller);
    poll_clean(&poller);
    let projected = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    let (input, _) = projected
        .iter()
        .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        .unwrap();
    let approval = projected
        .iter()
        .find_map(|(id, _)| store.guarded_handoff(*id).unwrap().map(|_| *id))
        .unwrap();
    let actor = GuardedActor::User(jidoka_auth::UserId(1));
    store
        .decide_guarded_handoff_as(approval, HEAD, &actor, true, 10)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().wait.as_deref(),
        Some("waiting for 1 open Input threads")
    );
    store.resolve_forge_input(*input, &actor, 11).unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn guarded_approval_can_be_recorded_while_a_failed_check_hits_the_return_cap() {
    use jidoka_factory_store::MergeDecisionPurpose;

    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut forge = world.lock().unwrap();
        forge.guarded = true;
        forge.required = CheckConclusion::Fail;
        forge.return_cap = Some(0);
    }
    poll_clean(&poller);
    poll_clean(&poller);
    let decision = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(
        decision.purpose,
        MergeDecisionPurpose::Return(vec!["gate".to_owned()])
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let approval = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap()
        .into_iter()
        .find_map(|(id, _)| store.guarded_handoff(id).unwrap().map(|_| id))
        .unwrap();
    store
        .decide_guarded_handoff_as(
            approval,
            HEAD,
            &GuardedActor::User(jidoka_auth::UserId(1)),
            true,
            10,
        )
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().required = CheckConclusion::Pass;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_rebase_at_the_return_cap_does_not_hide_guarded_approval() {
    use jidoka_factory_store::MergeDecisionPurpose;

    for lose_checks in [false, true] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.guarded = true;
            forge.base = NEXT_BASE;
            forge.up_to_date = false;
            forge.return_cap = Some(0);
            forge.lose_checks = lose_checks;
        }
        poll_clean(&poller);
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::At(StepName("merge".to_owned()))
        );
        assert_eq!(
            store
                .merge_progress(ISSUE)
                .unwrap()
                .decision
                .unwrap()
                .purpose,
            MergeDecisionPurpose::Return(vec![
                jidoka_domain::merge::STALE_BRANCH_REASON.to_owned()
            ])
        );
        let approval = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
            .into_iter()
            .find_map(|(id, _)| store.guarded_handoff(id).unwrap().map(|_| id))
            .unwrap();
        store
            .decide_guarded_handoff_as(
                approval,
                HEAD,
                &GuardedActor::User(jidoka_auth::UserId(1)),
                true,
                10,
            )
            .unwrap();
        poll_clean(&poller);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn unavailable_rules_cannot_merge_but_still_expose_guarded_paths_for_a_verified_default_branch() {
    for paths_available in [true, false] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.guarded = true;
            forge.complete_paths = paths_available;
            forge.lose_rules = true;
        }
        let (_, troubles) = poller.poll();
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("cannot read Forge repository rules"))
        );
        let approval = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
            .into_iter()
            .find_map(|(id, _)| store.guarded_handoff(id).unwrap());
        assert_eq!(
            approval.as_ref().map(|one| one.head.as_str()),
            paths_available.then_some(HEAD)
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn a_native_conflict_does_not_hide_a_bound_check_approval_or_failure() {
    for required in [
        CheckConclusion::ActionRequired,
        CheckConclusion::Fail,
        CheckConclusion::Pass,
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.co_observed_conflict = true;
            forge.required = required;
            forge.return_cap = Some(0);
        }
        poll_clean(&poller);
        let progress = store.merge_progress(ISSUE).unwrap();
        assert_eq!(progress.conflict.unwrap().head, HEAD);
        assert_eq!(
            progress.decision.map(|decision| decision.purpose),
            (required == CheckConclusion::Fail).then(|| {
                jidoka_factory_store::MergeDecisionPurpose::Return(vec!["gate".to_owned()])
            })
        );
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        assert_eq!(
            inbox
                .iter()
                .any(|(_, message)| message.body.contains("awaits approval on the Forge")),
            required == CheckConclusion::ActionRequired
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn unavailable_merge_policy_does_not_hide_guarded_approval() {
    for settings in [
        None,
        Some("ci_mode = 'main'\nmerge_method = 'squash'\nrepair_mode = 'block'"),
        Some("ci_mode = 'unrecognized'"),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.merge_settings = settings;
            forge.guarded = true;
        }
        poller.poll();
        let mut inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap()
            .into_iter();
        let approval = inbox
            .find_map(|(id, _)| store.guarded_handoff(id).unwrap())
            .unwrap();
        assert_eq!(approval.head, HEAD);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn invalid_merge_method_does_not_hide_required_check_or_guarded_approvals() {
    for (settings, hold) in [
        ("ci_mode = 'forge'", "select a merge method"),
        (
            "ci_mode = 'forge'\nmerge_method = 'unrecognized'",
            "unknown merge method",
        ),
        (
            "ci_mode = 'forge'\nmerge_method = 1",
            "merge_method must be a string",
        ),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.guarded = true;
            forge.required = CheckConclusion::ActionRequired;
            forge.merge_settings = Some(settings);
        }
        poll_clean(&poller);
        assert!(
            store
                .merge_progress(ISSUE)
                .unwrap()
                .wait
                .unwrap()
                .contains(hold)
        );
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
            .unwrap();
        assert!(
            inbox
                .iter()
                .any(|(id, _)| store.guarded_handoff(*id).unwrap().is_some())
        );
        assert!(
            inbox
                .iter()
                .any(|(_, message)| message.body.contains("check gate")
                    && message.body.contains("awaits approval on the Forge"))
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn invalid_merge_method_does_not_hide_a_failed_required_check() {
    for capped in [false, true] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.required = CheckConclusion::Fail;
            forge.merge_settings = Some("ci_mode = 'forge'\nmerge_method = 'unrecognized'");
            forge.return_cap = capped.then_some(0);
        }
        poll_clean(&poller);
        let progress = store.merge_progress(ISSUE).unwrap();
        if capped {
            assert_eq!(
                progress.decision.unwrap().purpose,
                jidoka_factory_store::MergeDecisionPurpose::Return(vec!["gate".to_owned()])
            );
        } else {
            assert_eq!(
                store.course(ISSUE).unwrap().unwrap().state,
                State::At(StepName("develop".to_owned()))
            );
            assert_eq!(progress.returns[0].reasons, ["gate"]);
        }
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn required_check_approval_is_visible_while_an_input_blocks_the_merge() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut forge = world.lock().unwrap();
        forge.required = CheckConclusion::ActionRequired;
        forge
            .inputs
            .push(landing_input("issue", "Check production settings"));
    }
    poll_clean(&poller);
    world.lock().unwrap().complete_paths = false;
    poll_clean(&poller);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    let (approval, _) = inbox
        .iter()
        .find(|(_, message)| message.body.contains("awaits approval on the Forge"))
        .unwrap();
    let (input, _) = inbox
        .iter()
        .find(|(_, message)| message.kind == jidoka_factory_store::Kind::Input)
        .unwrap();
    assert_eq!(
        store.message_extras(*approval).unwrap().head.as_deref(),
        Some(HEAD)
    );
    {
        let mut forge = world.lock().unwrap();
        forge.complete_paths = true;
        forge.required = CheckConclusion::Pass;
    }
    poll_clean(&poller);
    assert_eq!(
        store.message(*approval).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert!(
        store
            .merge_progress(ISSUE)
            .unwrap()
            .wait
            .unwrap()
            .contains("open Input threads")
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    store
        .resolve_forge_input(*input, &GuardedActor::User(jidoka_auth::UserId(1)), 20)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn action_required_checks_open_a_single_head_bound_handoff() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::ActionRequired;
    poller.poll();
    poll_clean(&poller);
    world.lock().unwrap().lose_checks = true;
    assert!(!poller.poll().1.is_empty());
    poll_clean(&poller);
    let handoffs = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    assert_eq!(handoffs.len(), 1);
    assert_eq!(
        store.message_extras(handoffs[0].0).unwrap().head.as_deref(),
        Some(HEAD)
    );
    let old = handoffs[0].0;
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    {
        let mut world = world.lock().unwrap();
        world.guarded = true;
        world.required = CheckConclusion::Pass;
    }
    poll_clean(&poller);
    assert_eq!(
        store.message(old).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    world.lock().unwrap().required = CheckConclusion::ActionRequired;
    poll_clean(&poller);
    let active = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 20)
        .unwrap();
    let (fresh, _) = active
        .iter()
        .find(|(_, message)| message.body.contains("awaits approval on the Forge"))
        .unwrap();
    assert_ne!(*fresh, old);
    world.lock().unwrap().change_head(OTHER, TREE);
    poll_clean(&poller);
    assert_eq!(
        store.message(*fresh).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn publishing_a_replacement_from_development_retires_the_prior_check_handoff() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::ActionRequired;
    poll_clean(&poller);
    poll_clean(&poller);
    let human = || {
        store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap()
    };
    let (old, _) = human().into_iter().next().unwrap();
    world.lock().unwrap().up_to_date = false;
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(
        store.message(old).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    );
    world.lock().unwrap().change_head(OTHER, TREE);
    poll_clean(&poller);
    assert_eq!(
        store.message(old).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn required_rebase_uses_verified_ancestry_without_paths_or_checks() {
    for native_conflict in [false, true] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.base = NEXT_BASE;
            forge.up_to_date = false;
            forge.complete_paths = false;
            forge.lose_checks = !native_conflict;
            forge.observed_conflict = native_conflict;
        }
        poll_clean(&poller);
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::At(StepName("develop".to_owned()))
        );
        let progress = store.merge_progress(ISSUE).unwrap();
        assert_eq!(
            progress.returns[0].reasons,
            [jidoka_domain::merge::STALE_BRANCH_REASON]
        );
        assert!(progress.conflict.is_none());
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn required_rebase_supersedes_an_unanswered_check_timeout() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    progress.check_wait.as_mut().unwrap().since = 0;
    assert!(
        store
            .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
            .unwrap()
    );
    poll_clean(&poller);
    let timed_out = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(timed_out.purpose, MergeDecisionPurpose::ChecksTimeout);

    {
        let mut world = world.lock().unwrap();
        world.base = NEXT_BASE;
        world.up_to_date = false;
        world.lose_inputs = true;
    }
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(
        store.message(timed_out.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(progress.decision, None);
    assert_eq!(progress.check_wait, None);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn check_wait_and_timeout_follow_checks_even_when_other_gate_observations_are_unavailable() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    for (complete_paths, lose_inputs, blocked_by) in [
        (false, false, "incomplete changed-path comparison"),
        (true, true, "comments could not be read"),
    ] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.required = CheckConclusion::Pending;
            forge.complete_paths = complete_paths;
            forge.lose_inputs = lose_inputs;
        }
        poll_clean(&poller);
        let mut progress = store.merge_progress(ISSUE).unwrap();
        progress.check_wait.as_mut().unwrap().since = 0;
        assert!(
            store
                .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
                .unwrap()
        );
        poll_clean(&poller);
        let request = store.merge_progress(ISSUE).unwrap().decision.unwrap();
        assert_eq!(request.purpose, MergeDecisionPurpose::ChecksTimeout);
        assert!(
            store
                .message(request.message)
                .unwrap()
                .unwrap()
                .body
                .contains("gate")
        );

        world.lock().unwrap().required = CheckConclusion::Pass;
        let (_, troubles) = poller.poll();
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains(blocked_by))
        );
        let progress = store.merge_progress(ISSUE).unwrap();
        assert_eq!(progress.check_wait, None);
        assert_eq!(progress.decision, None);
        assert_eq!(
            store.message(request.message).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );

        world.lock().unwrap().required = CheckConclusion::Pending;
        poll_clean(&poller);
        let fresh = store.merge_progress(ISSUE).unwrap();
        assert_eq!(fresh.decision, None);
        assert!(fresh.check_wait.unwrap().since > 0);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn a_passing_check_closes_its_timeout_request_and_restarts_the_wait_for_a_rerun() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut world = world.lock().unwrap();
        world.guarded = true;
        world.required = CheckConclusion::Pending;
    }
    poll_clean(&poller);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    progress.check_wait.as_mut().unwrap().since = 0;
    assert!(
        store
            .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
            .unwrap()
    );
    poll_clean(&poller);
    let timed_out = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(timed_out.purpose, MergeDecisionPurpose::ChecksTimeout);

    world.lock().unwrap().required = CheckConclusion::Pass;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(progress.check_wait, None);
    assert_eq!(progress.decision, None);
    assert_eq!(
        store.message(timed_out.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert!(progress.wait.unwrap().contains("Guarded-path approval"));

    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    let fresh = store.merge_progress(ISSUE).unwrap();
    assert_eq!(fresh.decision, None);
    assert!(fresh.check_wait.unwrap().since > 0);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn closing_a_merge_request_cancels_the_timed_out_coordinator_request() {
    use jidoka_factory_store::MergeEffect;
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    progress.check_wait.as_mut().unwrap().since = 0;
    assert!(
        store
            .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
            .unwrap()
    );
    poll_clean(&poller);
    let timed_out = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Closed;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(progress.check_wait, None);
    assert_eq!(progress.decision, None);
    assert_eq!(
        store.message(timed_out.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_failed_check_or_forge_approval_replaces_an_unanswered_timeout() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    for conclusion in [CheckConclusion::Fail, CheckConclusion::ActionRequired] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        {
            let mut world = world.lock().unwrap();
            world.return_cap = Some(0);
            world.required = CheckConclusion::Pending;
        }
        poll_clean(&poller);
        poll_clean(&poller);
        let mut progress = store.merge_progress(ISSUE).unwrap();
        progress.check_wait.as_mut().unwrap().since = 0;
        assert!(
            store
                .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
                .unwrap()
        );
        poll_clean(&poller);
        let timed_out = store.merge_progress(ISSUE).unwrap().decision.unwrap();
        assert_eq!(timed_out.purpose, MergeDecisionPurpose::ChecksTimeout);

        world.lock().unwrap().required = conclusion;
        poll_clean(&poller);
        let progress = store.merge_progress(ISSUE).unwrap();
        assert_eq!(progress.check_wait, None);
        assert_eq!(
            store.message(timed_out.message).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
        if conclusion == CheckConclusion::Fail {
            assert_eq!(
                progress.decision.unwrap().purpose,
                MergeDecisionPurpose::Return(vec!["gate".to_owned()]),
            );
        } else {
            let human = store
                .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
                .unwrap();
            assert!(
                human
                    .iter()
                    .any(|(_, message)| message.body.contains("awaits approval on the Forge"))
            );
            assert_eq!(progress.decision, None);
        }
        assert_eq!(world.lock().unwrap().merge_calls, 0);
    }
}

#[test]
fn retrying_pending_checks_starts_a_fresh_timeout_on_the_same_head() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    world.lock().unwrap().required = CheckConclusion::Pending;
    poll_clean(&poller);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    progress.check_wait.as_mut().unwrap().since = 0;
    assert!(
        store
            .save_merge(
                ISSUE,
                &progress,
                jidoka_factory_store::MergeEffect::default(),
                3
            )
            .unwrap()
    );
    poll_clean(&poller);
    let request = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    store
        .reply(request.message, Replier::Coordinator, None, "retry", 50)
        .unwrap();
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.decision.is_none());
    let wait = progress.check_wait.unwrap();
    assert_eq!(wait.head, HEAD);
    assert!(wait.since > 0);
    assert!(
        progress
            .wait
            .unwrap()
            .contains("waiting for required Forge checks")
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_check_recheck_does_not_authorize_a_return_past_the_project_limit() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    {
        let mut world = world.lock().unwrap();
        world.return_cap = Some(0);
        world.required = CheckConclusion::Pending;
    }
    poller.poll();
    poller.poll();
    let mut progress = store.merge_progress(ISSUE).unwrap();
    progress.check_wait.as_mut().unwrap().since = 0;
    assert!(
        store
            .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
            .unwrap()
    );
    poll_clean(&poller);
    let timed_out = store.merge_progress(ISSUE).unwrap().decision.unwrap();
    assert_eq!(timed_out.purpose, MergeDecisionPurpose::ChecksTimeout);
    store
        .reply(timed_out.message, Replier::Coordinator, None, "retry", 50)
        .unwrap();
    world.lock().unwrap().required = CheckConclusion::Fail;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert_eq!(progress.returns, []);
    assert_eq!(
        progress.decision.unwrap().purpose,
        MergeDecisionPurpose::Return(vec!["gate".to_owned()])
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn replacing_a_head_cancels_the_old_conflict_request() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().merge_conflict = true;
    poll_clean(&poller);
    let old = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    world.lock().unwrap().change_head(OTHER, TREE);
    poll_clean(&poller);
    assert!(store.merge_progress(ISSUE).unwrap().conflict.is_none());
    assert_eq!(
        store.message(old.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("review".to_owned()))
    );
}

#[test]
fn reopening_a_merge_request_cannot_reuse_the_closed_conflict_request() {
    use jidoka_factory_store::MergeDecisionPurpose;

    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().observed_conflict = true;
    poll_clean(&poller);
    let old = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    assert_eq!(old.purpose, MergeDecisionPurpose::Conflict);

    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Closed;
    poll_clean(&poller);
    assert_eq!(store.merge_progress(ISSUE).unwrap().conflict, None);
    assert_eq!(
        store.message(old.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert!(matches!(
        store.reply(old.message, Replier::Coordinator, None, "retry", 50),
        Err(jidoka_factory_store::Error::Message(
            jidoka_domain::message::Refusal::NotOpen
        ))
    ));

    world.lock().unwrap().mr.as_mut().unwrap().state = MergeRequestState::Open;
    poll_clean(&poller);
    let fresh = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    assert_ne!(fresh.message, old.message);
    assert_eq!(fresh.head, HEAD);

    world.lock().unwrap().observed_conflict = false;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    store
        .reply(fresh.message, Replier::Coordinator, None, "retry", 51)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_merge_into_another_branch_does_not_confirm_the_intent() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().land_but_lose_reply = true;
    assert!(!poller.poll().1.is_empty());
    world.lock().unwrap().mr.as_mut().unwrap().base_branch = "release".to_owned();
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("merge".to_owned()))
    );
    assert_eq!(store.pending_intents("widgets").unwrap().len(), 1);
    let forge = world.lock().unwrap();
    assert_eq!(forge.merge_calls, 1);
    assert!(!forge.labels.iter().any(|label| label == COMPLETED));
}

#[test]
fn pending_native_mergeability_is_rechecked_without_escalating_a_conflict() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().pending_native_merge = true;
    poll_clean(&poller);
    let waiting = store.merge_progress(ISSUE).unwrap();
    let intent = waiting.intent.unwrap();
    assert!(waiting.decision.is_none());
    assert!(waiting.wait.unwrap().contains("checking mergeability"));
    poll_clean(&poller);
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().intent.as_deref(),
        Some(intent.as_str())
    );
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
    assert_eq!(world.lock().unwrap().merge_calls, 2);
}

#[test]
fn persistent_native_mergeability_refusal_asks_the_coordinator() {
    use jidoka_domain::intent::{IntentKind, VisibleId};
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    let mut progress = store.merge_progress(ISSUE).unwrap();
    let number = progress.number.unwrap();
    let id = "land:aged";
    let recorded = ForgeIntent {
        id: id.to_owned(), project: "widgets".to_owned(), target: number.to_string(),
        kind: IntentKind::Merge, visible_id: VisibleId::from_u32(3), decided_at: 1, completed_at: None,
        body: serde_json::json!({"expected_head_sha": HEAD, "base_branch": "main", "base": BASE, "method": "squash", "visit": 3}).to_string(),
    };
    progress.intent = Some(id.to_owned());
    assert!(
        store
            .save_merge(
                ISSUE,
                &progress,
                MergeEffect {
                    record: Some(&recorded),
                    ..MergeEffect::default()
                },
                1
            )
            .unwrap()
    );
    world.lock().unwrap().pending_native_merge = true;
    poll_clean(&poller);
    let decision = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    assert_eq!(decision.purpose, MergeDecisionPurpose::Conflict);
    assert_eq!(decision.head, HEAD);
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn native_conflict_before_dispatch_asks_the_coordinator_without_a_merge_intent() {
    use jidoka_factory_store::MergeDecisionPurpose;
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().observed_conflict = true;
    poll_clean(&poller);
    let pending = store.merge_progress(ISSUE).unwrap();
    assert_eq!(pending.intent, None);
    let decision = pending.conflict.unwrap();
    assert_eq!(decision.purpose, MergeDecisionPurpose::Conflict);
    assert_eq!(decision.head, HEAD);
    poll_clean(&poller);
    assert_eq!(
        store.merge_progress(ISSUE).unwrap().conflict,
        Some(decision.clone())
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);

    world.lock().unwrap().observed_conflict = false;
    store
        .reply(decision.message, Replier::Coordinator, None, "retry", 50)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
}

#[test]
fn a_cleared_conflict_does_not_hide_a_new_check_failure_while_waiting_for_retry() {
    use jidoka_factory_store::MergeDecisionPurpose;
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().observed_conflict = true;
    poll_clean(&poller);
    let conflict = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    assert_eq!(conflict.purpose, MergeDecisionPurpose::Conflict);
    {
        let mut forge = world.lock().unwrap();
        forge.observed_conflict = false;
        forge.required = CheckConclusion::Fail;
    }
    poll_clean(&poller);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::At(StepName("develop".to_owned()))
    );
    assert_eq!(
        store.message(conflict.message).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn check_timeout_or_capped_return_does_not_authorize_retrying_a_conflict() {
    use jidoka_factory_store::{MergeDecisionPurpose, MergeEffect};
    for check in [CheckConclusion::Pending, CheckConclusion::Fail] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        world.lock().unwrap().observed_conflict = true;
        poll_clean(&poller);
        let conflict = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
        {
            let mut forge = world.lock().unwrap();
            forge.observed_conflict = false;
            forge.required = check;
            forge.return_cap = Some(0);
        }
        poll_clean(&poller);
        if check == CheckConclusion::Pending {
            let mut progress = store.merge_progress(ISSUE).unwrap();
            progress.check_wait.as_mut().unwrap().since = 0;
            assert!(
                store
                    .save_merge(ISSUE, &progress, MergeEffect::default(), 3)
                    .unwrap()
            );
            poll_clean(&poller);
        }
        let progress = store.merge_progress(ISSUE).unwrap();
        assert_eq!(progress.conflict, Some(conflict.clone()));
        let decision = progress.decision.unwrap();
        let expected = if check == CheckConclusion::Pending {
            MergeDecisionPurpose::ChecksTimeout
        } else {
            MergeDecisionPurpose::Return(vec!["gate".to_owned()])
        };
        assert_eq!(decision.purpose, expected);
        store
            .reply(decision.message, Replier::Coordinator, None, "retry", 50)
            .unwrap();
        world.lock().unwrap().required = CheckConclusion::Pass;
        poll_clean(&poller);
        assert_eq!(world.lock().unwrap().merge_calls, 0);
        assert!(store.merge_progress(ISSUE).unwrap().decision.is_none());
        store
            .reply(conflict.message, Replier::Coordinator, None, "retry", 51)
            .unwrap();
        poll_clean(&poller);
        assert_eq!(world.lock().unwrap().merge_calls, 1);
    }
}

#[test]
fn an_issue_closed_or_unreadable_during_checks_blocks_dispatch() {
    for close in [true, false] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut forge = world.lock().unwrap();
            forge.close_issue_on_check = close;
            forge.lose_issue_on_check = !close;
        }
        let (_, troubles) = poller.poll();
        assert_eq!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("cannot read issue")),
            !close
        );
        assert_eq!(world.lock().unwrap().merge_calls, 0);
        assert_eq!(
            store.has_merge_handoff(ISSUE, "closed-issue").unwrap(),
            close
        );
        assert_eq!(store.pending_intents("widgets").unwrap().len(), 1);
        {
            let mut forge = world.lock().unwrap();
            forge.open = true;
            forge.lose_direct_issue_read = false;
        }
        poll_clean(&poller);
        assert_eq!(world.lock().unwrap().merge_calls, 1);
    }
}

#[test]
fn a_retarget_between_observation_and_dispatch_prevents_the_forge_write() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().retarget_on_check = true;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.wait.unwrap().contains("changed before the merge"));
    assert!(!progress.finalized);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn reopened_or_retargeted_requests_retire_their_obsolete_reconciliation_handoff() {
    enum Hold {
        ClosedRequest,
        ClosedIssue,
        WrongTarget,
    }
    for hold in [Hold::ClosedRequest, Hold::ClosedIssue, Hold::WrongTarget] {
        let (store, world, poller) = setup();
        set_course(&store, &["planned", "done", "approved"], HEAD);
        poll_clean(&poller);
        {
            let mut world = world.lock().unwrap();
            match hold {
                Hold::ClosedRequest => world.mr.as_mut().unwrap().state = MergeRequestState::Closed,
                Hold::ClosedIssue => world.open = false,
                Hold::WrongTarget => {
                    "release".clone_into(&mut world.mr.as_mut().unwrap().base_branch);
                }
            }
        }
        poll_clean(&poller);
        let human = || {
            store
                .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
                .unwrap()
        };
        let inbox = human();
        assert_eq!(inbox.len(), 1);
        let (handed_off, _) = inbox.first().unwrap();
        assert_eq!(world.lock().unwrap().merge_calls, 0);

        {
            let mut world = world.lock().unwrap();
            world.open = true;
            let mr = world.mr.as_mut().unwrap();
            mr.state = MergeRequestState::Open;
            "main".clone_into(&mut mr.base_branch);
        }
        poll_clean(&poller);
        assert_eq!(
            store.course(ISSUE).unwrap().unwrap().state,
            State::Completed
        );
        assert_eq!(
            store.message(*handed_off).unwrap().unwrap().state,
            jidoka_factory_store::State::Closed(None)
        );
        assert_eq!(human(), Vec::new());
    }
}

#[test]
fn switching_the_project_default_branch_prevents_merging_into_the_old_one() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().change_default_on_check = true;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.wait.unwrap().contains("default branch moved"));
    assert!(!progress.finalized);
    assert_eq!(world.lock().unwrap().merge_calls, 0);
}

#[test]
fn a_retarget_during_a_conflicting_write_does_not_request_a_retry_for_the_new_target() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    {
        let mut forge = world.lock().unwrap();
        forge.merge_conflict = true;
        forge.retarget_on_conflict = true;
    }
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.conflict.is_none());
    assert!(
        progress
            .wait
            .unwrap()
            .contains("changed while checking for conflicts")
    );
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn declining_a_conflict_retry_keeps_the_merge_on_hold_after_the_conflict_clears() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poll_clean(&poller);
    world.lock().unwrap().merge_conflict = true;
    poll_clean(&poller);
    let request = store.merge_progress(ISSUE).unwrap().conflict.unwrap();
    store
        .reply(request.message, Replier::Coordinator, None, "stop", 50)
        .unwrap();
    world.lock().unwrap().merge_conflict = false;
    poll_clean(&poller);
    let progress = store.merge_progress(ISSUE).unwrap();
    assert!(progress.wait.unwrap().contains("did not authorize a retry"));
    assert_eq!(world.lock().unwrap().merge_calls, 1);
}

#[test]
fn a_confirmed_merge_conflict_waits_for_the_coordinator_without_repeating_the_write() {
    let (store, world, poller) = setup();
    set_course(&store, &["planned", "done", "approved"], HEAD);
    poller.poll();
    world.lock().unwrap().merge_conflict = true;
    poller.poll();
    let progress = store.merge_progress(ISSUE).unwrap();
    let request = progress.conflict.unwrap().message;
    assert!(matches!(
        store.message(request).unwrap().unwrap().state,
        jidoka_factory_store::State::Open
    ));
    world.lock().unwrap().merge_conflict = false;
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    store
        .reply(request, Replier::Coordinator, None, "retry", 50)
        .unwrap();
    poll_clean(&poller);
    assert_eq!(world.lock().unwrap().merge_calls, 2);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
}

fn complete_without_a_merge_step(store: &Sqlite) {
    let definition = jidoka_factory_cli::pipelines::parse(
        "[[steps]]\nname = 'plan'\nrole = 'planner'\nends = ['planned']",
    )
    .unwrap();
    let mut course = Course::begin(&definition);
    course
        .done(&definition, &Outcome("planned".to_owned()))
        .unwrap();
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: ISSUE.to_owned(),
                course: CourseRow::of("planning", &definition, &course),
                next: None,
                close: true,
                decision: None,
            }),
            2,
        )
        .unwrap();
}

struct LegacyCourseDb(std::path::PathBuf);

impl LegacyCourseDb {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "jidoka-legacy-course-{name}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Self(dir);
        rusqlite::Connection::open(db.0.join("factory.db"))
            .unwrap()
            .execute_batch(
                "CREATE TABLE issues (
                     project TEXT NOT NULL, number INTEGER NOT NULL, title TEXT NOT NULL,
                     PRIMARY KEY (project, number)
                 );
                 CREATE TABLE courses (
                     issue TEXT PRIMARY KEY, pipeline TEXT NOT NULL, state TEXT NOT NULL, step TEXT
                 );
                 CREATE TABLE course_visits (
                     issue TEXT NOT NULL, position INTEGER NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL,
                     PRIMARY KEY (issue, position)
                 );
                 CREATE TABLE pipelines (scope TEXT NOT NULL, name TEXT NOT NULL, PRIMARY KEY (scope, name));
                 CREATE TABLE pipeline_steps (
                     scope TEXT NOT NULL, name TEXT NOT NULL, position INTEGER NOT NULL,
                     step TEXT NOT NULL, role TEXT NOT NULL, optional INTEGER NOT NULL,
                     PRIMARY KEY (scope, name, position)
                 );
                 CREATE TABLE pipeline_routes (
                     scope TEXT NOT NULL, name TEXT NOT NULL, step TEXT NOT NULL, outcome TEXT NOT NULL, next TEXT,
                     PRIMARY KEY (scope, name, step, outcome)
                 );
                 INSERT INTO issues VALUES ('widgets', 1, 'before rename');
                 INSERT INTO courses VALUES ('widgets#1', 'planning', 'completed', NULL);
                 INSERT INTO course_visits VALUES ('widgets#1', 0, 'plan', 'planned');
                 INSERT INTO pipelines VALUES ('course/widgets#1', 'planning');
                 INSERT INTO pipeline_steps VALUES ('course/widgets#1', 'planning', 0, 'plan', 'planner', 0);
                 INSERT INTO pipeline_routes VALUES ('course/widgets#1', 'planning', 'plan', 'planned', NULL);",
            )
            .unwrap();
        db
    }

    fn open(&self) -> Arc<Sqlite> {
        Arc::new(Sqlite::open(&self.0.join("factory.db")).unwrap())
    }
}

impl Drop for LegacyCourseDb {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

#[test]
fn migrated_course_with_a_published_branch_waits_for_confirmed_merge_without_sending() {
    let db = LegacyCourseDb::new("published");
    let world = Arc::new(Mutex::new(World {
        lose_branch_lookup: true,
        ..World::default()
    }));
    {
        let store = db.open();
        let landing = poller(&store, &world);
        let troubles = landing.poll().1;
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.what.contains("cannot read the published branch"))
        );
        assert!(world.lock().unwrap().open);
        assert_eq!(world.lock().unwrap().labels, Vec::<String>::new());

        poll_clean(&landing);
        let inbox = store
            .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
            .unwrap();
        assert!(
            inbox
                .iter()
                .any(|(_, message)| message.body.contains("without a confirmed Forge merge"))
        );
        assert!(world.lock().unwrap().open);
        assert_eq!(world.lock().unwrap().labels, Vec::<String>::new());
    }

    // After a restart a deleted branch still needs reconciliation.
    let store = db.open();
    let landing = poller(&store, &world);
    world.lock().unwrap().published = None;
    poll_clean(&landing);
    assert!(world.lock().unwrap().open);
    assert_eq!(world.lock().unwrap().labels, Vec::<String>::new());

    {
        let mut forge = world.lock().unwrap();
        forge.mr = Some(MergeRequest {
            number: 7,
            title: "Work".to_owned(),
            body: String::new(),
            head_branch: jidoka_factory_cli::brief::branch_of("1", "before rename"),
            base_branch: "main".to_owned(),
            head_sha: HEAD.to_owned(),
            draft: false,
            state: MergeRequestState::Merged,
        });
        forge.merged_from = Some(OTHER.to_owned());
    }
    poll_clean(&landing);
    assert!(world.lock().unwrap().open);
    assert_eq!(world.lock().unwrap().labels, Vec::<String>::new());

    {
        let mut forge = world.lock().unwrap();
        forge.merged_from = Some(HEAD.to_owned());
        forge.ambiguous_history = true;
    }
    poll_clean(&landing);
    let forge = world.lock().unwrap();
    assert!(!forge.open);
    assert!(forge.labels.iter().any(|label| label == COMPLETED));
    assert_eq!(forge.opened, 0);
    assert_eq!(forge.merge_calls, 0);
}

#[test]
fn migrated_course_with_neither_a_branch_nor_a_request_finishes() {
    let db = LegacyCourseDb::new("unpublished");
    let store = db.open();
    let world = Arc::new(Mutex::new(World {
        published: None,
        ..World::default()
    }));
    poll_clean(&poller(&store, &world));
    let forge = world.lock().unwrap();
    assert!(!forge.open);
    assert!(forge.labels.iter().any(|label| label == COMPLETED));
    assert_eq!(forge.opened, 0);
    assert_eq!(forge.merge_calls, 0);
}

#[test]
fn new_course_without_a_merge_step_finishes_without_reading_the_branch() {
    let (store, world, poller) = setup_empty_course();
    complete_without_a_merge_step(&store);
    world.lock().unwrap().lose_branch_lookup = true;
    poll_clean(&poller);
    let forge = world.lock().unwrap();
    assert!(!forge.open);
    assert!(forge.labels.iter().any(|label| label == COMPLETED));
    assert!(forge.lose_branch_lookup);
    assert_eq!(forge.opened, 0);
    assert_eq!(forge.merge_calls, 0);
}

#[test]
fn legacy_draft_intent_is_not_confirmed_by_an_unmarked_merge_request() {
    use jidoka_domain::intent::{IntentKind, VisibleId, format_with_visible_id};
    let (store, world, poller) = setup();
    poller.poll();
    complete_without_a_merge_step(&store);
    let visible_id = VisibleId::from_u32(19);
    let branch = world
        .lock()
        .unwrap()
        .mr
        .as_ref()
        .unwrap()
        .head_branch
        .clone();
    let id = "open-mr:widgets:1";
    store
        .record_intent(&ForgeIntent {
            id: id.to_owned(),
            project: "widgets".to_owned(),
            target: branch,
            kind: IntentKind::OpenMergeRequest,
            visible_id: visible_id.clone(),
            body: String::new(),
            decided_at: 4,
            completed_at: None,
        })
        .unwrap();
    world.lock().unwrap().lose_issues = true;
    poller.poll();
    assert!(
        store
            .intent_by_id(id)
            .unwrap()
            .unwrap()
            .completed_at
            .is_none()
    );
    assert!(
        store
            .has_merge_handoff(ISSUE, "unconfirmed-legacy-course")
            .unwrap()
    );
    world.lock().unwrap().mr.as_mut().unwrap().body =
        format_with_visible_id("Related issue: #1", &visible_id);
    poller.poll();
    assert!(
        store
            .intent_by_id(id)
            .unwrap()
            .unwrap()
            .completed_at
            .is_some()
    );
    {
        let mut forge = world.lock().unwrap();
        assert!(forge.open);
        assert_eq!(forge.labels, Vec::<String>::new());
        forge.lose_issues = false;
    }
    poll_clean(&poller);
    let forge = world.lock().unwrap();
    assert!(forge.open);
    assert_eq!(forge.labels, Vec::<String>::new());
    assert_eq!(forge.opened, 1);
    assert_eq!(forge.merge_calls, 0);
    assert!(
        store
            .has_merge_handoff(ISSUE, "unconfirmed-legacy-course")
            .unwrap()
    );
}

#[test]
fn legacy_intent_on_non_merge_pipeline_is_reconciled_without_sending() {
    use jidoka_domain::intent::{IntentKind, VisibleId};
    let (store, world, poller) = setup();
    poller.poll();
    complete_without_a_merge_step(&store);
    let id = "merge-mr:widgets:1";
    store
        .record_intent(&ForgeIntent {
            id: id.to_owned(),
            project: "widgets".to_owned(),
            target: "7".to_owned(),
            kind: IntentKind::Merge,
            visible_id: VisibleId::from_u32(7),
            body: serde_json::json!({"expected_head_sha": HEAD, "method": "squash"}).to_string(),
            decided_at: 4,
            completed_at: None,
        })
        .unwrap();
    poll_clean(&poller);
    assert!(world.lock().unwrap().open);
    assert!(
        !world
            .lock()
            .unwrap()
            .labels
            .iter()
            .any(|label| label == COMPLETED)
    );
    assert_eq!(world.lock().unwrap().merge_calls, 0);
    let inbox = store
        .inbox(Some("widgets"), &Inbox::Human, true, MessageId(0), 10)
        .unwrap();
    let (unconfirmed, _) = inbox.first().unwrap();
    store
        .ensure_merge_handoff(ISSUE, "other-reconciliation", "Resolve another concern", 10)
        .unwrap();
    {
        let mut forge = world.lock().unwrap();
        forge.lose_issues = true;
        forge.merged_from = Some(OTHER.to_owned());
        forge.mr.as_mut().unwrap().state = MergeRequestState::Merged;
    }
    poller.poll();
    assert!(
        store
            .intent_by_id(id)
            .unwrap()
            .unwrap()
            .completed_at
            .is_none()
    );
    assert!(
        store
            .has_merge_handoff(ISSUE, "unconfirmed-legacy-intent")
            .unwrap()
    );

    world.lock().unwrap().merged_from = Some(HEAD.to_owned());
    poller.poll();
    assert!(
        store
            .intent_by_id(id)
            .unwrap()
            .unwrap()
            .completed_at
            .is_some()
    );
    assert!(!store.merge_progress(ISSUE).unwrap().finalized);
    assert_eq!(
        store.message(*unconfirmed).unwrap().unwrap().state,
        jidoka_factory_store::State::Closed(None)
    );
    assert!(
        store
            .has_merge_handoff(ISSUE, "other-reconciliation")
            .unwrap()
    );
    {
        let mut forge = world.lock().unwrap();
        assert!(forge.open);
        assert_eq!(forge.labels, Vec::<String>::new());
        assert_eq!(forge.opened, 1);
        assert_eq!(forge.merge_calls, 0);
        forge.lose_issues = false;
    }

    poll_clean(&poller);
    assert!(store.merge_progress(ISSUE).unwrap().finalized);
    let forge = world.lock().unwrap();
    assert!(!forge.open);
    assert!(forge.labels.iter().any(|label| label == COMPLETED));
    assert_eq!(forge.opened, 1);
    assert_eq!(forge.merge_calls, 0);
}

// r[verify adr-0015]
#[test]
fn independent_pollers_sharing_a_store_do_not_send_competing_writes() {
    let (store, world, first) = setup();
    let second = poller(&store, &world);
    set_course(&store, &["planned", "done", "approved"], HEAD);
    first.poll();
    std::thread::scope(|scope| {
        let a = scope.spawn(|| poll_clean(&first));
        let b = scope.spawn(|| poll_clean(&second));
        a.join().unwrap();
        b.join().unwrap();
    });
    assert_eq!(world.lock().unwrap().merge_calls, 1);
    assert_eq!(
        store.course(ISSUE).unwrap().unwrap().state,
        State::Completed
    );
}
