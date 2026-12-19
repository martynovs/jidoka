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
    /// The files of the repository by path.
    pub files: BTreeMap<String, String>,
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
        .open_merge_request(repo, "ji/feat/1-demo", "main", "Add demo", "Body", true)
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

    forge.mark_ready(repo, mr.number).unwrap();
    let ready = forge.merge_request(repo, mr.number).unwrap();
    assert!(!ready.draft);

    // Comments: post via comment_merge_request, list, update in place.
    forge
        .comment_merge_request(repo, mr.number, "status v1")
        .unwrap();
    let listed = forge.list_comments(repo, mr.number).unwrap();
    assert_eq!(listed.len(), 1);
    let comment_id = listed[0].id;
    forge
        .update_comment(repo, mr.number, comment_id, "status v2")
        .unwrap();
    assert_eq!(
        forge.list_comments(repo, mr.number).unwrap()[0].body,
        "status v2"
    );

    // Repo rules and check runs (exercising pass, fail, skipped, and pending conclusions).
    {
        let mut m = stub.model();
        m.required_checks = vec!["ci".to_owned()];
        m.checks.insert(
            mr.head_sha.clone(),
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
    let checks = forge.check_runs(repo, &mr.head_sha).unwrap();
    assert_eq!(checks.len(), 4);
    assert_eq!(checks[0].conclusion, CheckConclusion::Pass);

    // Expected head SHA mismatch is Conflict across all merge methods; matching SHA merges.
    for method in [
        MergeMethod::Merge,
        MergeMethod::Squash,
        MergeMethod::Rebase,
        MergeMethod::FastForward,
    ] {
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
    model.files.get(&percent_decode(path)).map_or_else(
        || Reply {
            status: 404,
            body: serde_json::json!({"message": "not found"}),
        },
        |text| Reply {
            status: 200,
            body: content_answer(text),
        },
    )
}
