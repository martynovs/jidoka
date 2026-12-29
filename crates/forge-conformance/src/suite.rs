use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use jidoka_forge::{
    CheckConclusion, Error, Forge, MergeMethod, MergeRequestState, Repo, strip_draft_prefix,
};
use serde_json::Value;

/// An issue in the model.
#[derive(Debug, Clone, Default)]
pub struct ModelIssue {
    /// Its title.
    pub title: String,
    /// Its text.
    pub body: String,
    /// Its labels.
    pub labels: Vec<String>,
    /// Whether it is open.
    pub open: bool,
    /// Its comments, in order.
    pub comments: Vec<String>,
    /// Whether it is a merge request, which a listing of issues leaves out.
    pub pull_request: bool,
}

/// A merge request in the stand-in Forge model.
#[derive(Debug, Clone)]
pub struct ModelMergeRequest {
    /// Number / iid.
    pub number: u64,
    /// Title.
    pub title: String,
    /// Body / description.
    pub body: String,
    /// Source branch.
    pub head_branch: String,
    /// Whether the source branch is in a fork instead of the Project.
    pub from_fork: bool,
    /// Target branch.
    pub base_branch: String,
    /// Head commit SHA.
    pub head_sha: String,
    /// Draft flag.
    pub draft: bool,
    /// State.
    pub state: MergeRequestState,
    /// Comments/notes on this merge request: `(id, author, body)`.
    pub comments: Vec<(u64, String, String)>,
}

/// The repository the stand-in Forge holds.
#[derive(Debug, Default)]
pub struct Model {
    /// The issues by number.
    pub issues: BTreeMap<u64, ModelIssue>,
    /// The number the next issue gets.
    pub next: u64,
    /// The labels the repository has, for a Forge that does not create a label by being given its name.
    pub known_labels: std::collections::BTreeSet<String>,
    /// The files at the current default branch tip, by path.
    pub files: BTreeMap<String, String>,
    /// The files at an immutable revision, keyed by commit and then path.
    pub revision_files: BTreeMap<String, BTreeMap<String, String>>,
    /// Whether the token is refused.
    pub reject: bool,
    /// Merge requests by number.
    pub merge_requests: BTreeMap<u64, ModelMergeRequest>,
    /// Next comment id.
    pub next_comment_id: u64,
    /// Check runs by commit SHA: `(name, status_str)`.
    pub checks: BTreeMap<String, Vec<(String, String)>>,
    /// Required status checks on the default branch.
    pub required_checks: Vec<String>,
}

impl Model {
    /// Add an issue with the next number and return it.
    pub fn add(&mut self, issue: ModelIssue) -> u64 {
        self.next += 1;
        self.issues.insert(self.next, issue);
        self.next
    }

    /// Add a merge request with the next number and return its number.
    pub fn add_mr(&mut self, mut mr: ModelMergeRequest) -> u64 {
        self.next += 1;
        mr.number = self.next;
        self.merge_requests.insert(mr.number, mr);
        self.next
    }

    /// Add a comment to a merge request and return its comment id.
    pub fn add_mr_comment(&mut self, number: u64, author: &str, body: &str) -> Option<u64> {
        self.next_comment_id += 1;
        let id = self.next_comment_id;
        let mr = self.merge_requests.get_mut(&number)?;
        mr.comments.push((id, author.to_owned(), body.to_owned()));
        Some(id)
    }

    /// Update a comment body by comment id across all merge requests.
    pub fn update_mr_comment(&mut self, comment_id: u64, body: &str) -> bool {
        for mr in self.merge_requests.values_mut() {
            if let Some(entry) = mr.comments.iter_mut().find(|(id, _, _)| *id == comment_id) {
                body.clone_into(&mut entry.2);
                return true;
            }
        }
        false
    }

    /// Mark a merge request ready in the model.
    pub fn ready_mr(&mut self, number: u64) -> bool {
        let Some(mr) = self.merge_requests.get_mut(&number) else {
            return false;
        };
        mr.draft = false;
        mr.title = strip_draft_prefix(&mr.title).to_owned();
        true
    }
}

/// A request to the stand-in Forge.
#[derive(Debug)]
pub struct Request {
    /// The HTTP method.
    pub method: String,
    /// The path and query.
    pub path: String,
    /// The headers, names in lower case.
    pub headers: BTreeMap<String, String>,
    /// The JSON body, or null.
    pub body: Value,
}

/// An answer of the stand-in Forge.
#[derive(Debug)]
pub struct Reply {
    /// The status.
    pub status: u16,
    /// The JSON body.
    pub body: Value,
}

/// A stand-in Forge listening on loopback: `handler` is the Forge's API, over the model.
pub struct Stub {
    url: String,
    model: Arc<Mutex<Model>>,
    server: Arc<tiny_http::Server>,
}

impl Stub {
    /// Start a stand-in Forge answering with `handler`.
    ///
    /// # Panics
    /// When the loopback listener cannot be made.
    pub fn start(handler: impl Fn(&mut Model, &Request) -> Reply + Send + 'static) -> Self {
        let server = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let model = Arc::new(Mutex::new(Model::default()));
        let (listening, shared) = (Arc::clone(&server), Arc::clone(&model));
        // The thread ends when the server is unblocked, as it is when the stand-in is dropped.
        std::thread::spawn(move || {
            for mut request in listening.incoming_requests() {
                let mut text = String::new();
                request.as_reader().read_to_string(&mut text).unwrap();
                let seen = Request {
                    method: request.method().as_str().to_owned(),
                    path: request.url().to_owned(),
                    headers: request
                        .headers()
                        .iter()
                        .map(|header| {
                            (
                                header.field.as_str().as_str().to_lowercase(),
                                header.value.as_str().to_owned(),
                            )
                        })
                        .collect(),
                    body: serde_json::from_str(&text).unwrap_or(Value::Null),
                };
                let reply = handler(
                    &mut shared.lock().unwrap_or_else(PoisonError::into_inner),
                    &seen,
                );
                let response = tiny_http::Response::from_string(reply.body.to_string())
                    .with_status_code(reply.status)
                    .with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    );
                drop(request.respond(response));
            }
        });
        Self { url, model, server }
    }

    /// The address to give an adapter.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The model, to arrange and to check.
    pub fn model(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

fn repo() -> Repo {
    Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    }
}

fn open_issue(title: &str, labels: &[&str]) -> ModelIssue {
    ModelIssue {
        title: title.to_owned(),
        body: format!("about {title}"),
        labels: labels.iter().map(|label| (*label).to_owned()).collect(),
        open: true,
        ..ModelIssue::default()
    }
}

/// Run every check of the port against `forge`, which talks to `stub`.
///
/// # Panics
/// When the adapter answers differently from the port's contract.
pub fn conformance(stub: &Stub, forge: &dyn Forge) {
    let repo = repo();
    reads_the_open_issues_and_not_the_merge_requests(stub, forge, &repo);
    creates_comments_labels_and_closes(stub, forge, &repo);
    reads_a_file_and_not_a_file_that_is_not_there(stub, forge, &repo);
    merge_request_lifecycle_rules_comments_and_checks(stub, forge, &repo);
    adopts_only_a_unique_same_repository_request(stub, forge, &repo);
    reports_what_went_wrong(stub, forge, &repo);
}

fn reads_the_open_issues_and_not_the_merge_requests(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    assert_eq!(
        forge.open_issues(repo).unwrap(),
        vec![],
        "an empty repository"
    );
    {
        let mut model = stub.model();
        model.add(open_issue("first", &["bug", "ui"]));
        model.add(ModelIssue {
            open: false,
            ..open_issue("closed", &[])
        });
        model.add(ModelIssue {
            pull_request: true,
            ..open_issue("a merge request", &[])
        });
        for number in 0..120 {
            model.add(open_issue(&format!("many {number}"), &[]));
        }
    }
    let issues = forge.open_issues(repo).unwrap();
    assert_eq!(
        issues.len(),
        121,
        "every page is read, and neither the closed issue nor the merge request is in it"
    );
    assert_eq!(issues[0].number, 1);
    assert_eq!(issues[0].title, "first");
    assert_eq!(issues[0].body, "about first");
    assert_eq!(issues[0].labels, ["bug", "ui"]);
    assert!(issues[0].open);
    stub.model().issues.clear();
}

fn creates_comments_labels_and_closes(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    let created = forge.create_issue(repo, "a title", "a body").unwrap();
    assert!(created.open);
    assert_eq!(
        (created.title.as_str(), created.body.as_str()),
        ("a title", "a body")
    );
    assert_eq!(stub.model().issues[&created.number].title, "a title");

    forge.comment(repo, created.number, "first").unwrap();
    forge.comment(repo, created.number, "second").unwrap();
    assert_eq!(
        stub.model().issues[&created.number].comments,
        ["first", "second"]
    );

    forge
        .set_labels(repo, created.number, &["a".to_owned(), "b".to_owned()])
        .unwrap();
    assert_eq!(stub.model().issues[&created.number].labels, ["a", "b"]);
    forge
        .set_labels(repo, created.number, &["c".to_owned()])
        .unwrap();
    assert_eq!(
        stub.model().issues[&created.number].labels,
        ["c"],
        "the labels are exactly those given"
    );
    forge.set_labels(repo, created.number, &[]).unwrap();
    assert_eq!(
        stub.model().issues[&created.number].labels,
        Vec::<String>::new()
    );

    forge.close(repo, created.number).unwrap();
    assert!(!stub.model().issues[&created.number].open);
    let closed = forge.issue(repo, created.number).unwrap();
    assert_eq!(closed.number, created.number);
    assert!(!closed.open);
    assert_eq!(
        forge.open_issues(repo).unwrap(),
        vec![],
        "a closed issue is not listed"
    );
}

fn merge_request_lifecycle_rules_comments_and_checks(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    assert_eq!(
        forge.find_merge_request(repo, "ji/feat/1-demo").unwrap(),
        None
    );
    let mr = forge
        .open_merge_request(
            repo,
            "ji/feat/1-demo",
            "main",
            "Add demo",
            "Body\n\nji:D34F2C",
            true,
        )
        .unwrap();
    assert!(mr.draft);
    assert_eq!(mr.state, MergeRequestState::Open);
    assert_eq!(mr.head_branch, "ji/feat/1-demo");
    assert_eq!(
        forge
            .find_merge_request(repo, "ji/feat/1-demo")
            .unwrap()
            .map(|m| m.number),
        Some(mr.number)
    );

    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, "ji/feat/1-demo", "ji:000001")
            .unwrap(),
        None
    );
    assert_eq!(forge.merged_source_head(repo, mr.number).unwrap(), None);

    forge.mark_ready(repo, mr.number).unwrap();
    let ready = forge.merge_request(repo, mr.number).unwrap();
    assert!(!ready.draft);

    updates_merge_request_comment(forge, repo, mr.number);

    reads_repo_rules_and_check_runs(stub, forge, repo, &mr.head_sha);

    // Expected head SHA mismatch is Conflict across all merge methods; matching SHA merges.
    for method in [MergeMethod::Merge, MergeMethod::Squash, MergeMethod::Rebase] {
        assert!(matches!(
            forge.merge(repo, mr.number, "wrong-sha", method),
            Err(Error::Conflict(_))
        ));
    }
    forge
        .merge(repo, mr.number, &mr.head_sha, MergeMethod::Squash)
        .unwrap();
    assert_eq!(
        forge.merge_request(repo, mr.number).unwrap().state,
        MergeRequestState::Merged
    );
    assert_eq!(
        forge
            .find_branch_merge_request(repo, &mr.head_branch, None)
            .unwrap()
            .map(|request| (request.number, request.state)),
        Some((mr.number, MergeRequestState::Merged))
    );
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, &mr.head_branch, "ji:D34F2C")
            .unwrap()
            .map(|request| (request.number, request.state)),
        Some((mr.number, MergeRequestState::Merged))
    );
    assert!(matches!(
        forge.merged_source_head(repo, mr.number),
        Ok(None)
    ));
    {
        let mut model = stub.model();
        model.merge_requests.get_mut(&mr.number).unwrap().state = MergeRequestState::Closed;
    }
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, "ji/feat/1-demo", "ji:D34F2C")
            .unwrap()
            .map(|request| (request.number, request.state)),
        Some((mr.number, MergeRequestState::Closed))
    );
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, "ji/feat/1-demo", "ji:D34F00")
            .unwrap(),
        None
    );
    // Missing MR and rejected token paths for MR/check endpoints.
    assert!(matches!(
        forge.merge_request(repo, 999_999),
        Err(Error::NotFound(_))
    ));
    stub.model().reject = true;
    assert!(matches!(
        forge.find_merge_request(repo, "ji/feat/1-demo"),
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        forge.check_runs(repo, &mr.head_sha),
        Err(Error::Denied(_))
    ));
    stub.model().reject = false;
}

fn updates_merge_request_comment(forge: &dyn Forge, repo: &Repo, number: u64) {
    forge
        .comment_merge_request(repo, number, "status v1")
        .unwrap();
    let listed = forge.list_comments(repo, number).unwrap();
    assert_eq!(listed.len(), 1);
    forge
        .update_comment(repo, number, listed[0].id, "status v2")
        .unwrap();
    assert_eq!(
        forge.list_comments(repo, number).unwrap()[0].body,
        "status v2"
    );
}

fn reads_repo_rules_and_check_runs(stub: &Stub, forge: &dyn Forge, repo: &Repo, head_sha: &str) {
    {
        let mut m = stub.model();
        m.required_checks = vec!["ci".to_owned()];
        m.checks.insert(
            head_sha.to_owned(),
            vec![
                ("ci".to_owned(), "success".to_owned()),
                ("lint".to_owned(), "failure".to_owned()),
                ("opt".to_owned(), "skipped".to_owned()),
                ("slow".to_owned(), "pending".to_owned()),
            ],
        );
        assert!(!m.update_mr_comment(999_999, "none"));
        assert!(!m.ready_mr(999_999));
    }
    let rules = forge.repo_rules(repo).unwrap();
    assert_eq!(rules.default_branch, "main");
    assert_ne!(rules.allowed_merge_methods, []);
    let checks = forge.check_runs(repo, head_sha).unwrap();
    assert_eq!(checks.len(), 4);
    assert_eq!(checks[0].conclusion, CheckConclusion::Pass);
}

fn adopts_only_a_unique_same_repository_request(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    let branch = "ji/feat/another";
    let visible_id = "ji:C9876D";
    let fork = ModelMergeRequest {
        number: 0,
        title: "Proposed".to_owned(),
        body: visible_id.to_owned(),
        head_branch: branch.to_owned(),
        from_fork: true,
        base_branch: "main".to_owned(),
        head_sha: "a".repeat(40),
        draft: true,
        state: MergeRequestState::Open,
        comments: Vec::new(),
    };
    let mut local = fork.clone();
    local.from_fork = false;
    local.body = format!("unrelated_{visible_id}");
    local.state = MergeRequestState::Closed;
    let number = {
        let mut model = stub.model();
        for _ in 0..100 {
            model.add_mr(fork.clone());
        }
        model.add_mr(local)
    };
    assert_eq!(
        forge
            .find_branch_merge_request(repo, branch, None)
            .unwrap()
            .map(|mr| (mr.number, mr.state)),
        Some((number, MergeRequestState::Closed)),
        "initial lookup finds a closed same-repository request past a full page of forks"
    );
    assert_eq!(forge.find_merge_request(repo, branch).unwrap(), None);
    assert_eq!(
        forge
            .find_branch_merge_request(repo, branch, Some("main"))
            .unwrap(),
        None
    );

    let mut local = stub.model().merge_requests[&number].clone();
    local.body.clear();
    local.state = MergeRequestState::Open;
    "release/current".clone_into(&mut local.base_branch);
    let competing = stub.model().add_mr(local);
    assert_eq!(
        forge
            .find_branch_merge_request(repo, branch, None)
            .unwrap()
            .map(|mr| mr.number),
        Some(competing),
        "an open request takes priority over history"
    );
    assert_eq!(
        forge
            .find_merge_request(repo, branch)
            .unwrap()
            .map(|mr| mr.number),
        Some(competing)
    );
    stub.model().merge_requests.get_mut(&number).unwrap().state = MergeRequestState::Open;
    assert!(matches!(
        forge.find_branch_merge_request(repo, branch, None),
        Err(Error::Conflict(_))
    ));
    only_open_requests_at_the_requested_base_compete(stub, forge, repo, branch, number, competing);
    assert!(matches!(
        forge.find_merge_request(repo, branch),
        Err(Error::Conflict(_))
    ));
    only_the_exact_intent_can_match(stub, forge, repo, branch, visible_id, number, competing);
}

fn only_the_exact_intent_can_match(
    stub: &Stub,
    forge: &dyn Forge,
    repo: &Repo,
    branch: &str,
    visible_id: &str,
    number: u64,
    competing: u64,
) {
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, branch, visible_id)
            .unwrap(),
        None,
        "unmarked open requests do not compete in an Intent lookup"
    );
    {
        let mut model = stub.model();
        model.merge_requests.get_mut(&number).unwrap().state = MergeRequestState::Closed;
        model.merge_requests.get_mut(&competing).unwrap().state = MergeRequestState::Merged;
    }
    assert!(matches!(
        forge.find_branch_merge_request(repo, branch, None),
        Err(Error::Conflict(_))
    ));
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, branch, visible_id)
            .unwrap(),
        None
    );
    stub.model().merge_requests.get_mut(&number).unwrap().body =
        format!("Intent [{visible_id}]: See issue.");
    assert_eq!(
        forge
            .find_merge_request_with_intent(repo, branch, "ji:c9876d")
            .unwrap()
            .map(|mr| mr.number),
        Some(number)
    );
    {
        let mut model = stub.model();
        let other = model.merge_requests.get_mut(&competing).unwrap();
        other.state = MergeRequestState::Open;
        visible_id.clone_into(&mut other.title);
    }
    assert!(matches!(
        forge.find_merge_request_with_intent(repo, branch, visible_id),
        Err(Error::Conflict(_))
    ));
}

fn only_open_requests_at_the_requested_base_compete(
    stub: &Stub,
    forge: &dyn Forge,
    repo: &Repo,
    branch: &str,
    previous: u64,
    current: u64,
) {
    let base = "release/current";
    assert_eq!(
        forge
            .find_branch_merge_request(repo, branch, Some(base))
            .unwrap()
            .map(|mr| mr.number),
        Some(current)
    );
    base.clone_into(
        &mut stub
            .model()
            .merge_requests
            .get_mut(&previous)
            .unwrap()
            .base_branch,
    );
    assert!(matches!(
        forge.find_branch_merge_request(repo, branch, Some(base)),
        Err(Error::Conflict(_))
    ));
}

fn reports_what_went_wrong(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    assert!(matches!(
        forge.comment(repo, 9999, "x"),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(forge.close(repo, 9999), Err(Error::NotFound(_))));
    assert!(matches!(
        forge.set_labels(repo, 9999, &[]),
        Err(Error::NotFound(_))
    ));
    stub.model().reject = true;
    assert!(matches!(forge.open_issues(repo), Err(Error::Denied(_))));
    assert!(matches!(
        forge.create_issue(repo, "t", "b"),
        Err(Error::Denied(_))
    ));
    stub.model().reject = false;
}

/// What a Forge answers to a request for a file: its text as base64 in lines of 60, with the encoding named, as all three of them do.
///
/// # Panics
/// Never: base64 is ASCII.
#[must_use]
pub fn content_answer(text: &str) -> serde_json::Value {
    use base64::Engine as _;
    let packed = base64::engine::general_purpose::STANDARD.encode(text);
    let lines: Vec<&str> = packed
        .as_bytes()
        .chunks(60)
        .map(|chunk| std::str::from_utf8(chunk).unwrap())
        .collect();
    serde_json::json!({"type": "file", "encoding": "base64", "content": lines.join("\n")})
}

fn reads_a_file_and_not_a_file_that_is_not_there(stub: &Stub, forge: &dyn Forge, repo: &Repo) {
    assert_eq!(forge.read_file(repo, ".jidoka/roles.json").unwrap(), None);
    let long = format!(
        "{{\"developer\": {{\"section\": \"{}\"}}}}\n",
        "ü ".repeat(80)
    );
    stub.model()
        .files
        .insert(".jidoka/roles.json".to_owned(), long.clone());
    stub.model()
        .files
        .insert("dir with space/file name.md".to_owned(), "x".to_owned());
    assert_eq!(
        forge.read_file(repo, ".jidoka/roles.json").unwrap(),
        Some(long),
        "a long text with more than one line of base64, and not only ASCII"
    );
    assert_eq!(
        forge
            .read_file(repo, "dir with space/file name.md")
            .unwrap(),
        Some("x".to_owned()),
        "a path with a space"
    );
    assert_eq!(forge.read_file(repo, "other.json").unwrap(), None);

    let commit = "a".repeat(40);
    stub.model().revision_files.insert(
        commit.clone(),
        BTreeMap::from([(
            "dir with space/file name.md".to_owned(),
            "pinned".to_owned(),
        )]),
    );
    assert_eq!(
        forge
            .read_file_at(repo, &commit, "dir with space/file name.md")
            .unwrap()
            .as_deref(),
        Some("pinned"),
        "the file does not come from the current default branch"
    );
    assert_eq!(
        forge
            .read_file_at(repo, &commit, ".jidoka/roles.json")
            .unwrap(),
        None
    );
    assert!(matches!(
        forge.read_file_at(repo, "main", ".jidoka/roles.json"),
        Err(Error::Bad(_))
    ));
    stub.model().files.clear();
}

/// A path as a stand-in Forge receives it, percent-decoded.
///
/// # Panics
/// When what is decoded is not UTF-8, which a stand-in is never sent.
#[must_use]
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = text.get(index + 1..index + 3)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            decoded.push(byte);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).unwrap()
}

/// What a stand-in Forge answers to a request for the file at `path`: its content, or not found.
#[must_use]
pub fn file_reply(model: &Model, path: &str) -> Reply {
    file_content_reply(model.files.get(&percent_decode(path)), None)
}

/// The contents response at an immutable revision, not at the current default branch tip.
#[must_use]
pub fn file_at_reply(model: &Model, path: &str, commit: &str) -> Reply {
    let text = model
        .revision_files
        .get(commit)
        .and_then(|files| files.get(&percent_decode(path)));
    file_content_reply(text, Some(commit))
}

fn file_content_reply(text: Option<&String>, commit: Option<&str>) -> Reply {
    text.map_or_else(
        || Reply {
            status: 404,
            body: serde_json::json!({"message": "not found"}),
        },
        |text| {
            let mut body = content_answer(text);
            if let Some(sha) = commit {
                body["commit_id"] = serde_json::json!(sha);
            }
            Reply { status: 200, body }
        },
    )
}
