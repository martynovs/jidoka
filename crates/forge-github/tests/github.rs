//! The GitHub adapter against a stand-in of GitHub's API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{Error, Forge, MergeRequestState, Repo};
use jidoka_forge_conformance::{
    Model, ModelIssue, ModelMergeRequest, Reply, Request, Stub, conformance, file_reply,
    percent_decode,
};
use jidoka_forge_github::Github;
use serde_json::{Value, json};

const REPO: &str = "/repos/acme/widgets/issues";

fn issue_json(number: u64, issue: &ModelIssue) -> Value {
    let mut value = json!({
        "number": number,
        "title": issue.title,
        "body": issue.body,
        "state": if issue.open { "open" } else { "closed" },
        "labels": issue.labels.iter().map(|name| json!({"name": name, "id": 1})).collect::<Vec<_>>(),
    });
    if issue.pull_request {
        value["pull_request"] = json!({"merged": false});
    }
    value
}

fn number_of(rest: &str) -> Option<u64> {
    rest.trim_start_matches('/').split('/').next()?.parse().ok()
}

fn missing() -> Reply {
    Reply {
        status: 404,
        body: json!({"message": "not found"}),
    }
}

fn mr_json(mr: &ModelMergeRequest) -> Value {
    json!({
        "number": mr.number,
        "node_id": format!("PR_{}", mr.number),
        "title": mr.title,
        "body": mr.body,
        "draft": mr.draft,
        "merged": mr.state == MergeRequestState::Merged,
        "state": if mr.state == MergeRequestState::Open { "open" } else { "closed" },
        "head": {"ref": mr.head_branch, "sha": mr.head_sha},
        "base": {"ref": mr.base_branch},
    })
}

fn handle_extra(model: &mut Model, request: &Request, path: &str, query: &str) -> Option<Reply> {
    if request.method == "POST" && path == "/graphql" {
        let id = request
            .body
            .pointer("/variables/id")
            .and_then(Value::as_str)?;
        let num: u64 = id.strip_prefix("PR_")?.parse().ok()?;
        model.ready_mr(num);
        return Some(Reply {
            status: 200,
            body: json!({"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": false}}}}),
        });
    }
    if request.method == "GET" && path == "/repos/acme/widgets" {
        return Some(Reply {
            status: 200,
            body: json!({"default_branch": "main", "allow_merge_commit": true, "allow_squash_merge": true, "allow_rebase_merge": true}),
        });
    }
    if request.method == "GET"
        && path.starts_with("/repos/acme/widgets/branches/")
        && path.ends_with("/protection")
    {
        return Some(Reply {
            status: 200,
            body: json!({"required_status_checks": {"strict": true, "contexts": model.required_checks}, "required_signatures": {"enabled": false}}),
        });
    }
    if let Some(rest) = path.strip_prefix("/repos/acme/widgets/commits/")
        && let Some(sha) = rest.strip_suffix("/check-runs")
    {
        let runs: Vec<Value> = model
            .checks
            .get(sha)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, (name, conc))| {
                let status = if conc == "pending" {
                    "in_progress"
                } else {
                    "completed"
                };
                json!({"id": i + 1, "name": name, "status": status, "conclusion": conc})
            })
            .collect();
        return Some(Reply {
            status: 200,
            body: json!({"check_runs": runs}),
        });
    }
    if let Some(cid) = path.strip_prefix("/repos/acme/widgets/issues/comments/")
        && request.method == "PATCH"
    {
        let id: u64 = cid.parse().ok()?;
        model.update_mr_comment(id, request.body["body"].as_str().unwrap_or_default());
        return Some(Reply {
            status: 200,
            body: json!({"id": id}),
        });
    }
    if let Some(rest) = path.strip_prefix("/repos/acme/widgets/pulls") {
        return Some(handle_pulls(model, request, rest, query));
    }
    if request.method == "GET"
        && let Some(rest) = path.strip_prefix(REPO)
        && let Some(number) = number_of(rest)
        && rest.trim_start_matches(&format!("/{number}")) == "/comments"
        && let Some(mr) = model.merge_requests.get(&number)
    {
        let list: Vec<Value> = mr
            .comments
            .iter()
            .map(|(id, author, body)| json!({"id": id, "user": {"login": author}, "body": body}))
            .collect();
        return Some(Reply {
            status: 200,
            body: Value::Array(list),
        });
    }
    if request.method == "POST"
        && let Some(rest) = path.strip_prefix(REPO)
        && let Some(number) = number_of(rest)
        && rest.trim_start_matches(&format!("/{number}")) == "/comments"
        && model.merge_requests.contains_key(&number)
    {
        let body = request.body["body"].as_str().unwrap_or_default();
        let id = model.add_mr_comment(number, "jidoka-bot", body)?;
        return Some(Reply {
            status: 201,
            body: json!({"id": id}),
        });
    }
    None
}

fn handle_pulls(model: &mut Model, request: &Request, rest: &str, query: &str) -> Reply {
    match (request.method.as_str(), rest) {
        ("POST", "") => {
            let num = model.add_mr(ModelMergeRequest {
                number: 0,
                title: request.body["title"].as_str().unwrap().to_owned(),
                body: request.body["body"].as_str().unwrap_or_default().to_owned(),
                head_branch: request.body["head"].as_str().unwrap().to_owned(),
                base_branch: request.body["base"].as_str().unwrap().to_owned(),
                head_sha: "abc1234".to_owned(),
                draft: request.body["draft"].as_bool().unwrap_or(false),
                state: MergeRequestState::Open,
                comments: Vec::new(),
            });
            Reply {
                status: 201,
                body: mr_json(&model.merge_requests[&num]),
            }
        }
        ("GET", "") => {
            let head = query
                .split('&')
                .find_map(|p| p.strip_prefix("head="))
                .map(percent_decode)
                .unwrap_or_default();
            let branch = head.split_once(':').map_or(head.as_str(), |(_, b)| b);
            let list: Vec<Value> = model
                .merge_requests
                .values()
                .filter(|m| m.state == MergeRequestState::Open && m.head_branch == branch)
                .map(mr_json)
                .collect();
            Reply {
                status: 200,
                body: Value::Array(list),
            }
        }
        (method, rest) => {
            let Some(num) = number_of(rest) else {
                return missing();
            };
            let tail = rest.trim_start_matches(&format!("/{num}"));
            match (method, tail) {
                ("GET", "") => model
                    .merge_requests
                    .get(&num)
                    .map_or_else(missing, |m| Reply {
                        status: 200,
                        body: mr_json(m),
                    }),
                ("PUT", "/merge") => {
                    let Some(mr) = model.merge_requests.get_mut(&num) else {
                        return missing();
                    };
                    if request.body["sha"].as_str() != Some(mr.head_sha.as_str()) {
                        return Reply {
                            status: 409,
                            body: json!({"message": "head mismatch"}),
                        };
                    }
                    mr.state = MergeRequestState::Merged;
                    Reply {
                        status: 200,
                        body: json!({"merged": true}),
                    }
                }
                _ => missing(),
            }
        }
    }
}

fn api(model: &mut Model, request: &Request) -> Reply {
    if model.reject
        || request.headers.get("authorization").map(String::as_str) != Some("Bearer secret")
    {
        return Reply {
            status: 401,
            body: json!({"message": "bad token"}),
        };
    }
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    if let Some(file) = path.strip_prefix("/repos/acme/widgets/contents/") {
        return file_reply(model, file);
    }
    if let Some(reply) = handle_extra(model, request, path, query) {
        return reply;
    }
    let Some(rest) = path.strip_prefix(REPO) else {
        return missing();
    };
    let param = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    match (request.method.as_str(), rest) {
        ("GET", "") => {
            assert_eq!(param("state").as_deref(), Some("open"));
            let limit: usize = param("per_page").unwrap().parse().unwrap();
            let page: usize = param("page").unwrap().parse().unwrap();
            let open: Vec<Value> = model
                .issues
                .iter()
                .filter(|(_, issue)| issue.open)
                .map(|(number, issue)| issue_json(*number, issue))
                .collect();
            Reply {
                status: 200,
                body: Value::Array(
                    open.into_iter()
                        .skip((page - 1) * limit)
                        .take(limit)
                        .collect(),
                ),
            }
        }
        ("POST", "") => {
            let number = model.add(ModelIssue {
                title: request.body["title"].as_str().unwrap().to_owned(),
                body: request.body["body"].as_str().unwrap().to_owned(),
                open: true,
                ..ModelIssue::default()
            });
            Reply {
                status: 201,
                body: issue_json(number, &model.issues[&number]),
            }
        }
        (method, rest) => {
            let Some(number) = number_of(rest) else {
                return missing();
            };
            if method == "GET" && rest.trim_start_matches(&format!("/{number}")) == "/comments" {
                return missing();
            }
            let Some(issue) = model.issues.get_mut(&number) else {
                return missing();
            };
            match (method, rest.trim_start_matches(&format!("/{number}"))) {
                ("POST", "/comments") => {
                    issue
                        .comments
                        .push(request.body["body"].as_str().unwrap().to_owned());
                    Reply {
                        status: 201,
                        body: json!({"id": 1}),
                    }
                }
                ("PUT", "/labels") => {
                    issue.labels = request.body["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|name| name.as_str().unwrap().to_owned())
                        .collect();
                    Reply {
                        status: 200,
                        body: json!([]),
                    }
                }
                ("PATCH", "") => {
                    issue.open = request.body["state"] != "closed";
                    Reply {
                        status: 201,
                        body: json!({"number": number}),
                    }
                }
                _ => missing(),
            }
        }
    }
}

#[test]
fn github_conforms_to_the_port() {
    let stub = Stub::start(api);
    conformance(&stub, &Github::new(stub.url(), "secret"));
}

#[test]
fn a_wrong_token_is_denied_and_a_closed_port_is_unreachable() {
    let stub = Stub::start(api);
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        Github::new(stub.url(), "wrong").open_issues(&repo),
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        Github::new("http://127.0.0.1:1", "secret").open_issues(&repo),
        Err(Error::Unreachable(_))
    ));
}

#[test]
fn an_answer_that_is_not_what_the_api_says_is_bad() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let object = Stub::start(|_, _| Reply {
        status: 200,
        body: json!({"not": "a list"}),
    });
    assert!(matches!(
        Github::new(object.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let nameless = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"title": "no number"}]),
    });
    assert!(matches!(
        Github::new(nameless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let untitled = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"number": 1}]),
    });
    assert!(matches!(
        Github::new(untitled.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let broken = Stub::start(|_, _| Reply {
        status: 500,
        body: json!({}),
    });
    assert!(matches!(
        Github::new(broken.url(), "secret").open_issues(&repo),
        Err(Error::Unreachable(_))
    ));
    let empty = Stub::start(|_, _| Reply {
        status: 204,
        body: Value::Null,
    });
    assert!(matches!(
        Github::new(empty.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

#[test]
fn a_listing_that_never_ends_is_an_error_and_not_a_poll_that_never_returns() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    // A Forge, or a proxy in front of one, that ignores the page and always answers with the same full page of issues.
    let endless = Stub::start(|_, _| {
        Reply {
        status: 200,
        body: Value::Array(
            (0..100)
                .map(|_| json!({"number": 1, "title": "again", "body": "", "state": "open", "labels": []}))
                .collect(),
        ),
    }
    });
    assert!(matches!(
        Github::new(endless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

#[test]
fn a_repository_with_more_than_the_pages_github_serves_is_refused_with_the_limit() {
    let stub = Stub::start(|model, request| {
        // As GitHub does: no page past the tenth of 100.
        let page: usize = request
            .path
            .split("&page=")
            .nth(1)
            .and_then(|rest| rest.split('&').next())
            .and_then(|page| page.parse().ok())
            .unwrap_or(1);
        if page > 10 {
            return Reply {
                status: 422,
                body: json!({"message": "Pagination with the page parameter is not supported for large datasets"}),
            };
        }
        api(model, request)
    });
    {
        let mut model = stub.model();
        for number in 0..1001 {
            model.add(ModelIssue {
                title: format!("issue {number}"),
                open: true,
                ..ModelIssue::default()
            });
        }
    }
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let refused = Github::new(stub.url(), "secret").open_issues(&repo);
    assert!(
        matches!(&refused, Err(Error::Bad(message)) if message.contains("at most 1000")),
        "{refused:?}"
    );
}

#[test]
fn a_repository_that_fills_exactly_the_pages_it_may_read_is_refused_and_one_short_of_it_is_not() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (count, listed) in [(999, true), (1000, false)] {
        let stub = Stub::start(|model, request| {
            let page: usize = request
                .path
                .split("&page=")
                .nth(1)
                .and_then(|rest| rest.split('&').next())
                .and_then(|page| page.parse().ok())
                .unwrap_or(1);
            if page > 10 {
                return Reply {
                    status: 422,
                    body: json!({"message": "Pagination with the page parameter is not supported for large datasets"}),
                };
            }
            api(model, request)
        });
        {
            let mut model = stub.model();
            for number in 0..count {
                model.add(ModelIssue {
                    title: format!("issue {number}"),
                    open: true,
                    ..ModelIssue::default()
                });
            }
        }
        let outcome = Github::new(stub.url(), "secret").open_issues(&repo);
        assert_eq!(outcome.is_ok(), listed, "{count}: {outcome:?}");
    }
}

struct RecordedRequest {
    page: usize,
    if_none_match: Option<String>,
    status: u16,
}

struct EtagServer {
    url: String,
    state: std::sync::Arc<std::sync::Mutex<EtagState>>,
    server: std::sync::Arc<tiny_http::Server>,
}

struct EtagState {
    issues: Vec<ModelIssue>,
    override_reply: Option<(u16, String)>,
    requests: Vec<RecordedRequest>,
}

impl Drop for EtagServer {
    fn drop(&mut self) {
        self.server.unblock();
    }
}

impl EtagServer {
    fn start(issues: Vec<ModelIssue>) -> Self {
        let server = std::sync::Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
        let url = format!("http://{}", server.server_addr().to_ip().unwrap());
        let state = std::sync::Arc::new(std::sync::Mutex::new(EtagState {
            issues,
            override_reply: None,
            requests: Vec::new(),
        }));
        let (listening, shared) = (
            std::sync::Arc::clone(&server),
            std::sync::Arc::clone(&state),
        );
        std::thread::spawn(move || {
            for request in listening.incoming_requests() {
                let page: usize = request
                    .url()
                    .split("&page=")
                    .nth(1)
                    .and_then(|rest| rest.split('&').next())
                    .and_then(|page| page.parse().ok())
                    .unwrap_or(1);
                let if_none_match = request
                    .headers()
                    .iter()
                    .find(|header| {
                        header
                            .field
                            .as_str()
                            .as_str()
                            .eq_ignore_ascii_case("if-none-match")
                    })
                    .map(|header| header.value.as_str().to_owned());
                let (status, body, etag) = {
                    let mut guard = shared.lock().unwrap();
                    if let Some((status, body)) = guard.override_reply.take() {
                        guard.requests.push(RecordedRequest {
                            page,
                            if_none_match,
                            status,
                        });
                        (status, body, None)
                    } else {
                        let slice: Vec<Value> = guard
                            .issues
                            .iter()
                            .enumerate()
                            .filter(|(_, issue)| issue.open)
                            .skip((page - 1) * 100)
                            .take(100)
                            .map(|(index, issue)| issue_json((index + 1) as u64, issue))
                            .collect();
                        let body = Value::Array(slice).to_string();
                        // Weak ETag as GitHub sends it.
                        let etag = format!(
                            "W/\"p{page}-{}-{}\"",
                            body.len(),
                            body.bytes().fold(0u64, |acc, byte| acc
                                .wrapping_mul(31)
                                .wrapping_add(u64::from(byte)))
                        );
                        let status = if if_none_match.as_deref() == Some(etag.as_str()) {
                            304
                        } else {
                            200
                        };
                        guard.requests.push(RecordedRequest {
                            page,
                            if_none_match,
                            status,
                        });
                        if status == 304 {
                            (304, String::new(), Some(etag))
                        } else {
                            (200, body, Some(etag))
                        }
                    }
                };
                let mut response = tiny_http::Response::from_string(body)
                    .with_status_code(status)
                    .with_header(
                        tiny_http::Header::from_bytes("Content-Type", "application/json").unwrap(),
                    );
                if let Some(etag) = etag {
                    response = response.with_header(
                        tiny_http::Header::from_bytes("ETag", etag.as_bytes()).unwrap(),
                    );
                }
                drop(request.respond(response));
            }
        });
        Self { url, state, server }
    }

    fn take_requests(&self) -> Vec<RecordedRequest> {
        std::mem::take(&mut self.state.lock().unwrap().requests)
    }
}

#[test]
fn conditional_requests_reuse_cached_pages_and_update_only_changed_pages() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    // 105 items across 2 pages, with one pull request on page 1 to verify unfiltered full-page pagination on 304.
    let mut initial: Vec<ModelIssue> = (1..=105)
        .map(|n| ModelIssue {
            title: format!("issue {n}"),
            open: true,
            pull_request: n == 50,
            ..ModelIssue::default()
        })
        .collect();
    let server = EtagServer::start(initial.clone());
    let github = Github::new(&server.url, "secret");

    // Poll 1: plain requests, both pages 200.
    let first = github.open_issues(&repo).unwrap();
    assert_eq!(first.len(), 104);
    let poll1 = server.take_requests();
    assert_eq!(poll1.len(), 2);
    assert!(
        poll1
            .iter()
            .all(|req| req.if_none_match.is_none() && req.status == 200)
    );

    // Poll 2 (unchanged): both pages send If-None-Match and get 304, returning the same issues.
    let second = github.open_issues(&repo).unwrap();
    assert_eq!(second, first);
    let poll2 = server.take_requests();
    assert_eq!(poll2.len(), 2);
    assert!(
        poll2
            .iter()
            .all(|req| req.if_none_match.is_some() && req.status == 304)
    );

    // Change one issue on page 2: page 1 stays 304, page 2 refreshes with 200.
    server.state.lock().unwrap().issues[102].title = "edited on page 2".into();
    let third = github.open_issues(&repo).unwrap();
    assert_eq!(third.len(), 104);
    assert!(third.iter().any(|issue| issue.title == "edited on page 2"));
    let poll3 = server.take_requests();
    assert_eq!(poll3.len(), 2);
    assert_eq!((poll3[0].page, poll3[0].status), (1, 304));
    assert_eq!((poll3[1].page, poll3[1].status), (2, 200));
    assert!(poll3[0].if_none_match.is_some());
    assert!(poll3[1].if_none_match.is_some());

    // Shrink below one page: only page 1 is requested and no stale page 2 items remain.
    initial.truncate(3);
    server.state.lock().unwrap().issues = initial;
    let fourth = github.open_issues(&repo).unwrap();
    assert_eq!(fourth.len(), 3);
    let poll4 = server.take_requests();
    assert_eq!(poll4.len(), 1);
    assert_eq!((poll4[0].page, poll4[0].status), (1, 200));

    // Grow back past one page: page 2 was pruned on shrink, so it sends no stale If-None-Match.
    let regrown: Vec<ModelIssue> = (1..=102)
        .map(|n| ModelIssue {
            title: format!("regrown {n}"),
            open: true,
            ..ModelIssue::default()
        })
        .collect();
    server.state.lock().unwrap().issues = regrown;
    let fifth = github.open_issues(&repo).unwrap();
    assert_eq!(fifth.len(), 102);
    let poll5 = server.take_requests();
    assert_eq!(poll5.len(), 2);
    assert!(poll5[0].if_none_match.is_some());
    assert!(poll5[1].if_none_match.is_none());
}

#[test]
fn uncached_304_errors_and_failures_leave_no_stale_cache() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let server = EtagServer::start(vec![ModelIssue {
        title: "one".into(),
        open: true,
        ..ModelIssue::default()
    }]);
    let github = Github::new(&server.url, "secret");

    // 304 for a page the adapter holds nothing for is an error.
    server.state.lock().unwrap().override_reply = Some((304, String::new()));
    assert!(matches!(github.open_issues(&repo), Err(Error::Bad(_))));
    let _ = server.take_requests();

    // Good poll caches page 1.
    let good = github.open_issues(&repo).unwrap();
    assert_eq!(good.len(), 1);
    let _ = server.take_requests();

    // Error status after a good poll returns an error and clears cache (next poll sends no If-None-Match).
    server.state.lock().unwrap().override_reply = Some((500, "{}".into()));
    assert!(matches!(
        github.open_issues(&repo),
        Err(Error::Unreachable(_))
    ));
    let _ = server.take_requests();

    let recovered = github.open_issues(&repo).unwrap();
    assert_eq!(recovered, good);
    let after_error = server.take_requests();
    assert_eq!(after_error.len(), 1);
    assert!(after_error[0].if_none_match.is_none());

    // Unreadable body after a good poll returns an error and clears cache.
    server.state.lock().unwrap().override_reply = Some((200, "not valid json".into()));
    assert!(matches!(github.open_issues(&repo), Err(Error::Bad(_))));
    let _ = server.take_requests();

    let after_bad_body_issues = github.open_issues(&repo).unwrap();
    assert_eq!(after_bad_body_issues, good);
    let after_bad_body = server.take_requests();
    assert_eq!(after_bad_body.len(), 1);
    assert!(after_bad_body[0].if_none_match.is_none());
}

#[test]
fn conditional_cache_supports_etag_last_modified_and_full_sweep_fallback() {
    use jidoka_forge::http::{Client, ConditionalCache, FULL_SWEEP_EVERY};
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    let seen_headers: Arc<Mutex<Vec<(bool, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let headers_clone = Arc::clone(&seen_headers);
    let total_calls = usize::try_from(FULL_SWEEP_EVERY).unwrap() + 2;
    let handle = std::thread::spawn(move || {
        for _ in 0..total_calls {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let has_inm = req.to_ascii_lowercase().contains("if-none-match:");
            let has_ims = req.to_ascii_lowercase().contains("if-modified-since:");
            headers_clone.lock().unwrap().push((has_inm, has_ims));
            if has_inm && has_ims {
                stream
                    .write_all(b"HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
            } else {
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        }
    });

    let client = Client::new(
        &format!("http://{addr}"),
        ("Authorization", "Bearer t".into()),
    );
    let cache = ConditionalCache::default();
    for _ in 0..total_calls {
        let v = cache.get(&client, "/check").unwrap();
        assert_eq!(v["ok"], true);
    }
    handle.join().unwrap();
    let recorded = seen_headers.lock().unwrap();
    // First call is unconditional; next FULL_SWEEP_EVERY calls send both validators; final call forces a full sweep.
    assert_eq!(recorded[0], (false, false));
    assert_eq!(recorded[1], (true, true));
    assert_eq!(recorded[total_calls - 1], (false, false));
}

#[test]
fn github_check_runs_paginates_and_cache_rejects_uncached_304_and_clears_on_error() {
    use jidoka_forge::http::{Client, ConditionalCache};
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    // 1) Multi-page Github::check_runs (page 1 has 100 runs, page 2 has 1 run).
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for page in 1..=2usize {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).unwrap();
            let runs: Vec<Value> = if page == 1 {
                (0..100)
                    .map(|i| json!({"id": i + 1, "name": format!("c{i}"), "status": "completed", "conclusion": "success"}))
                    .collect()
            } else {
                vec![
                    json!({"id": 101, "name": "final", "status": "completed", "conclusion": "action_required"}),
                ]
            };
            let body = json!({"check_runs": runs}).to_string();
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"p{page}\"\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
        }
    });
    let github = Github::new(&format!("http://{addr}"), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let runs = github.check_runs(&repo, "deadbeef").unwrap();
    handle.join().unwrap();
    assert_eq!(runs.len(), 101);
    assert_eq!(runs[100].name, "final");

    // 2) ConditionalCache rejects uncached 304 and clears cached entry on HTTP 500.
    let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
    let a2 = l2.local_addr().unwrap();
    let h2 = std::thread::spawn(move || {
        let replies = [
            "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 11\r\n\r\n{\"ok\":true}",
            "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 2\r\n\r\n{}",
        ];
        for r in replies {
            let (mut s, _) = l2.accept().unwrap();
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b).unwrap();
            s.write_all(r.as_bytes()).unwrap();
        }
    });
    let client = Client::new(
        &format!("http://{a2}"),
        ("Authorization", "Bearer t".into()),
    );
    let cache = ConditionalCache::default();
    assert!(matches!(cache.get(&client, "/x"), Err(Error::Bad(_))));
    assert_eq!(cache.get(&client, "/x").unwrap()["ok"], true);
    assert!(matches!(
        cache.get(&client, "/x"),
        Err(Error::Unreachable(_))
    ));
    h2.join().unwrap();

    // 3) > GITHUB_MAX_PAGE full pages of check_runs returns Err(Error::Bad).
    let l3 = TcpListener::bind("127.0.0.1:0").unwrap();
    let a3 = l3.local_addr().unwrap();
    let h3 = std::thread::spawn(move || {
        let runs: Vec<Value> = (0..100)
            .map(|i| json!({"id": i + 1, "name": format!("c{i}"), "status": "completed", "conclusion": "success"}))
            .collect();
        let body = json!({"check_runs": runs}).to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(),
            body
        );
        for _ in 0..10 {
            let (mut s, _) = l3.accept().unwrap();
            let mut b = [0u8; 1024];
            let _ = s.read(&mut b).unwrap();
            s.write_all(resp.as_bytes()).unwrap();
        }
    });
    let gh3 = Github::new(&format!("http://{a3}"), "secret");
    assert!(matches!(
        gh3.check_runs(&repo, "cafebabe"),
        Err(Error::Bad(_))
    ));
    h3.join().unwrap();
}

#[test]
fn github_merge_request_files_lists_changed_filenames() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let stub = Stub::start(|_, req| {
        assert!(req.path.starts_with("/repos/acme/widgets/pulls/7/files?"));
        Reply {
            status: 200,
            body: json!([
                {"filename": "src/lib.rs", "previous_filename": "src/old.rs"},
                {"filename": ".jidoka/roles.toml"}
            ]),
        }
    });
    assert_eq!(
        Github::new(stub.url(), "secret")
            .merge_request_files(&repo, 7)
            .unwrap(),
        vec!["src/lib.rs", "src/old.rs", ".jidoka/roles.toml"]
    );
    let cap_stub = Stub::start(|_, _| Reply {
        status: 200,
        body: Value::Array(
            (0..100)
                .map(|i| json!({"filename": format!("f{i}.rs")}))
                .collect(),
        ),
    });
    assert!(matches!(
        Github::new(cap_stub.url(), "secret").merge_request_files(&repo, 7),
        Err(Error::Bad(_))
    ));

    let tree_stub = Stub::start(|_, req| {
        if req.path.ends_with("/branches/missing") {
            Reply {
                status: 404,
                body: json!({"message": "Not Found"}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"commit": {"tree": {"sha": "tree-gh-1"}}}}),
            }
        }
    });
    let gh = Github::new(tree_stub.url(), "secret");
    assert_eq!(
        gh.branch_head_tree(&repo, "ji/feat/15").unwrap().as_deref(),
        Some("tree-gh-1")
    );
    assert_eq!(gh.branch_head_tree(&repo, "missing").unwrap(), None);
}
