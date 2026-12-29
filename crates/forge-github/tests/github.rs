//! The GitHub adapter against a stand-in of GitHub's API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{Error, Forge, MergeRequestState, Repo};
use jidoka_forge_conformance::{
    Model, ModelIssue, ModelMergeRequest, Reply, Request, Stub, conformance, file_at_reply,
    file_reply, percent_decode,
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
        "head": {"ref": mr.head_branch, "sha": mr.head_sha,
            "repo": {"full_name": if mr.from_fork { "other/widgets" } else { "acme/widgets" }}},
        "base": {"ref": mr.base_branch},
    })
}

fn handle_graphql(model: &mut Model, request: &Request) -> Option<Reply> {
    let operation = request.body.get("query").and_then(Value::as_str)?;
    if operation.contains("markPullRequestReadyForReview") {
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
    if operation.contains("mergeStateStatus") {
        let number = request
            .body
            .pointer("/variables/number")
            .and_then(Value::as_u64)?;
        let mr = model.merge_requests.get(&number)?;
        let state = match mr.state {
            MergeRequestState::Open => "OPEN",
            MergeRequestState::Merged => "MERGED",
            MergeRequestState::Closed => "CLOSED",
        };
        return Some(Reply {
            status: 200,
            body: json!({"data": {"repository": {"pullRequest": {
                "headRefOid": mr.head_sha, "mergeStateStatus": "CLEAN",
                "state": state, "isDraft": mr.draft
            }}}}),
        });
    }
    None
}

fn handle_extra(model: &mut Model, request: &Request, path: &str, query: &str) -> Option<Reply> {
    if request.method == "POST" && path == "/graphql" {
        return handle_graphql(model, request);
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
            body: json!({"required_status_checks": {"strict": true, "contexts": model.required_checks,
                "checks": model.required_checks.iter().map(|name| json!({"context": name, "app_id": null})).collect::<Vec<_>>()},
                "required_signatures": {"enabled": false}}),
        });
    }
    if request.method == "GET" && path == "/repos/acme/widgets/rules/branches/main" {
        return Some(Reply {
            status: 200,
            body: json!([]),
        });
    }
    if let Some(rest) = path.strip_prefix("/repos/acme/widgets/commits/")
        && let Some(sha) = rest.strip_suffix("/check-runs")
    {
        let page: usize = query.strip_prefix("per_page=100&page=")?.parse().ok()?;
        let checks: &[_] = model.checks.get(sha).map_or(&[], Vec::as_slice);
        let runs: Vec<Value> = checks
            .iter()
            .enumerate()
            .skip((page - 1) * 100)
            .take(100)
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
            body: json!({"total_count": checks.len(), "check_runs": runs}),
        });
    }
    if request.method == "GET" && path.ends_with("/statuses") {
        return Some(Reply {
            status: 200,
            body: json!([]),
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
    handle_merge_request_comments(model, request, path)
}

fn handle_merge_request_comments(
    model: &mut Model,
    request: &Request,
    path: &str,
) -> Option<Reply> {
    let rest = path.strip_prefix(REPO)?;
    let number = number_of(rest)?;
    if rest.trim_start_matches(&format!("/{number}")) != "/comments" {
        return None;
    }
    let mr = model.merge_requests.get(&number)?;
    match request.method.as_str() {
        "GET" => {
            let list = mr
                .comments
                .iter()
                .map(
                    |(id, author, body)| json!({"id": id, "user": {"login": author}, "body": body}),
                )
                .collect();
            Some(Reply {
                status: 200,
                body: Value::Array(list),
            })
        }
        "POST" => {
            let body = request.body["body"].as_str().unwrap_or_default();
            let id = model.add_mr_comment(number, "jidoka-bot", body)?;
            Some(Reply {
                status: 201,
                body: json!({"id": id}),
            })
        }
        _ => None,
    }
}

fn handle_pulls(model: &mut Model, request: &Request, rest: &str, query: &str) -> Reply {
    match (request.method.as_str(), rest) {
        ("POST", "") => {
            let num = model.add_mr(ModelMergeRequest {
                number: 0,
                title: request.body["title"].as_str().unwrap().to_owned(),
                body: request.body["body"].as_str().unwrap_or_default().to_owned(),
                head_branch: request.body["head"].as_str().unwrap().to_owned(),
                from_fork: false,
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
            let limit = query
                .split('&')
                .find_map(|p| p.strip_prefix("per_page="))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let page = query
                .split('&')
                .find_map(|p| p.strip_prefix("page="))
                .unwrap()
                .parse::<usize>()
                .unwrap();
            let list: Vec<Value> = model
                .merge_requests
                .values()
                .filter(|m| {
                    (query.contains("state=all") || m.state == MergeRequestState::Open)
                        && m.head_branch == branch
                })
                .skip((page - 1) * limit)
                .take(limit)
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
        return match query.strip_prefix("ref=") {
            Some(commit) => file_at_reply(model, file, commit),
            None => file_reply(model, file),
        };
    }
    if let Some(reply) = handle_extra(model, request, path, query) {
        return reply;
    }
    path.strip_prefix(REPO)
        .map_or_else(missing, |rest| handle_issues(model, request, rest, query))
}

fn handle_issues(model: &mut Model, request: &Request, rest: &str, query: &str) -> Reply {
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
                ("GET", "") => Reply {
                    status: 200,
                    body: issue_json(number, issue),
                },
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
fn github_distinguishes_pull_requests_and_denied_contents_from_missing_files() {
    let stub = Stub::start(|_, req| match req.path.as_str() {
        "/repos/acme/widgets/issues/8" => Reply {
            status: 200,
            body: json!({"pull_request": {}}),
        },
        "/repos/acme/widgets/contents/private" => Reply {
            status: 403,
            body: json!({}),
        },
        _ => missing(),
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(
        matches!(forge.issue(&repo, 8), Err(Error::NotFound(reason)) if reason.contains("pull request"))
    );
    assert!(matches!(
        forge.read_file(&repo, "private"),
        Err(Error::Denied(_))
    ));
    assert_eq!(forge.read_file(&repo, "missing").unwrap(), None);
}

#[test]
fn github_finds_a_closed_branch_request_only_after_reading_all_pages() {
    let stub = Stub::start(|model, request| {
        let Some(page) = request.path.strip_prefix(
            "/repos/acme/widgets/pulls?state=all&head=acme%3Aji%2Ffeat%2Fclosed&per_page=100&page=",
        ) else {
            return missing();
        };
        if model.next == 10 {
            model.next_comment_id += 1;
            if model.next_comment_id > 10 || page.parse::<u64>() != Ok(model.next_comment_id) {
                return missing();
            }
        }
        let body = match page {
            "1" => {
                let mut pulls = vec![json!({"head": {"ref": "different"}}); 100];
                pulls[0] = json!({
                    "number": 7, "title": "Closed", "state": "closed", "merged_at": null,
                    "head": {"ref": "ji/feat/closed", "sha": "checked",
                        "repo": {"full_name": "acme/widgets"}},
                    "base": {"ref": "main"},
                });
                Value::Array(pulls)
            }
            _ if model.next == 10 => Value::Array(vec![json!({"head": {"ref": "different"}}); 100]),
            "2" if model.reject => json!({"unexpected": "page"}),
            "2" => json!([]),
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        forge
            .find_branch_merge_request(&repo, "ji/feat/closed", None)
            .unwrap()
            .map(|mr| (mr.number, mr.state)),
        Some((7, MergeRequestState::Closed))
    );
    stub.model().reject = true;
    assert!(matches!(
        forge.find_branch_merge_request(&repo, "ji/feat/closed", None),
        Err(Error::Bad(_))
    ));
    stub.model().next = 10;
    assert!(matches!(
       forge.find_branch_merge_request(&repo, "ji/feat/closed", None),
        Err(Error::Bad(message)) if message.contains("exceeds 10 pages")
    ));
    assert_eq!(stub.model().next_comment_id, 10);
}

#[test]
fn github_reconciles_a_lost_deploy_key_registration_only_after_a_complete_listing() {
    const TITLE: &str = "jidoka-project-outpost";
    const KEY: &str = "ssh-ed25519 AAAA outpost";
    let stub = Stub::start(|model, request| {
        let body = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/repos/acme/widgets/keys?per_page=100&page=1") => json!([{
                "id": 1, "title": "other", "key": "ssh-ed25519 BBBB", "read_only": true
            }]),
            ("GET", "/repos/acme/widgets/keys?per_page=100&page=2") if model.next != 0 => {
                json!([{
                    "id": model.next, "title": TITLE, "key": "ssh-ed25519 AAAA", "read_only": false
                }])
            }
            ("GET", "/repos/acme/widgets/keys?per_page=100&page=3") if model.reject => Value::Null,
            (
                "GET",
                "/repos/acme/widgets/keys?per_page=100&page=2"
                | "/repos/acme/widgets/keys?per_page=100&page=3",
            ) => json!([]),
            ("POST", "/repos/acme/widgets/keys")
                if request.body == json!({"title": TITLE, "key": KEY, "read_only": false}) =>
            {
                model.next = 41;
                return Reply {
                    status: 503,
                    body: Value::Null,
                };
            }
            ("DELETE", "/repos/acme/widgets/keys/41") if model.next == 41 => {
                model.next = 0;
                return Reply {
                    status: 204,
                    body: Value::Null,
                };
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), None);
    assert!(matches!(
        forge.register_deploy_key(&repo, TITLE, KEY),
        Err(Error::Unreachable(_))
    ));
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), Some(41));
    stub.model().reject = true;
    assert!(matches!(
        forge.find_deploy_key(&repo, TITLE, KEY),
        Err(Error::Bad(_))
    ));
    assert!(matches!(
        forge.find_deploy_key_for_revocation(&repo, TITLE, KEY),
        Err(Error::Bad(_))
    ));
    let other = Repo {
        owner: "acme".into(),
        name: "other".into(),
    };
    assert!(matches!(
        forge.revoke_deploy_key(&other, 41),
        Err(Error::NotFound(_))
    ));
    forge.revoke_deploy_key(&repo, 41).unwrap();
    assert!(matches!(
        forge.revoke_deploy_key(&repo, 41),
        Err(Error::NotFound(_))
    ));
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), None);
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
    use std::io::{BufRead as _, BufReader, Write as _};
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
            let (mut has_inm, mut has_ims) = (false, false);
            let mut receiver = BufReader::new(&mut stream);
            let mut line = String::new();
            while receiver.read_line(&mut line).unwrap() != 0 && line != "\r\n" {
                if let Some((header, _)) = line.split_once(':') {
                    has_inm |= header.eq_ignore_ascii_case("if-none-match");
                    has_ims |= header.eq_ignore_ascii_case("if-modified-since");
                }
                line.clear();
            }
            headers_clone.lock().unwrap().push((has_inm, has_ims));
            if has_inm && has_ims {
                stream
                    .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\nContent-Length: 0\r\n\r\n")
                    .unwrap();
            } else {
                let body = r#"{"ok":true}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nETag: \"v1\"\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\nContent-Length: {}\r\n\r\n{}",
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
fn github_check_runs_paginates_and_combines_legacy_statuses() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        for page in 1..=3usize {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = stream.read(&mut buf).unwrap();
            let runs: Vec<Value> = if page == 1 {
                (0..100)
                    .map(|i| {
                        let (status, conclusion) = match i {
                            1 => ("in_progress", None),
                            3 => ("completed", None),
                            4 => ("completed", Some("unexpected")),
                            5 => ("completed", Some("failure")),
                            6 | 7 => ("completed", Some("action_required")),
                            _ => ("completed", Some("success")),
                        };
                        json!({"id": i + 1, "name": format!("c{i}"), "status": status, "conclusion": conclusion})
                    })
                    .collect()
            } else {
                vec![
                    json!({"id": 101, "name": "final", "status": "completed", "conclusion": "action_required"}),
                ]
            };
            let body = if page == 3 {
                json!([
                    {"id": 9, "context": "c0", "state": "failure"},
                    {"id": 10, "context": "c1", "state": "failure"},
                    {"id": 11, "context": "c2", "state": "pending"},
                    {"id": 12, "context": "final", "state": "failure"},
                    {"id": 13, "context": "c6", "state": "failure"},
                    {"id": 14, "context": "c6", "state": "success"},
                    {"id": 15, "context": "c7", "state": "pending"},
                ])
                .to_string()
            } else {
                json!({"total_count": 101, "check_runs": runs}).to_string()
            };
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
    assert_eq!(runs[0].conclusion, jidoka_forge::CheckConclusion::Fail);
    assert_eq!(runs[1].conclusion, jidoka_forge::CheckConclusion::Fail);
    assert_eq!(runs[2].conclusion, jidoka_forge::CheckConclusion::Pending);
    assert_eq!(runs[3].conclusion, jidoka_forge::CheckConclusion::Pending);
    assert_eq!(runs[4].conclusion, jidoka_forge::CheckConclusion::Pending);
    assert_eq!(runs[5].conclusion, jidoka_forge::CheckConclusion::Fail);
    for run in &runs[6..8] {
        assert_eq!(
            run.conclusion,
            jidoka_forge::CheckConclusion::ActionRequired
        );
    }
    assert_eq!(
        runs[100].conclusion,
        jidoka_forge::CheckConclusion::ActionRequiredWithFailure
    );
}

const CHECK_BASE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const CHECK_HEAD: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TEST_MERGE: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn check_candidate() -> Value {
    json!({
        "state": "open", "merged": false, "mergeable": true,
        "head": {"sha": CHECK_HEAD}, "base": {"sha": CHECK_BASE},
        "merge_commit_sha": TEST_MERGE,
    })
}

#[test]
fn github_effective_checks_require_a_current_test_merge() {
    let stub = Stub::start(|model, req| {
        let body = match req.path.strip_prefix("/repos/acme/widgets/") {
            Some("pulls/7") => {
                let mut pr = check_candidate();
                match model.next {
                    0 => pr["mergeable"] = Value::Null,
                    1 => pr["head"]["sha"] = json!(TEST_MERGE),
                    2 => pr["base"]["sha"] = json!(TEST_MERGE),
                    4 => pr["mergeable"] = json!(false),
                    5 => pr["merge_commit_sha"] = Value::Null,
                    6 => pr["state"] = json!("closed"),
                    7 => pr["merged"] = json!(true),
                    8 => pr["merged"] = Value::Null,
                    9 => pr["merge_commit_sha"] = json!("not-a-sha"),
                    _ => {}
                }
                pr
            }
            Some(path) if path.strip_prefix("git/commits/") == Some(TEST_MERGE) => {
                let parents = match model.next {
                    3 => json!([{"sha": CHECK_HEAD}, {"sha": CHECK_BASE}]),
                    10 => json!([{"sha": CHECK_BASE}, {"sha": TEST_MERGE}]),
                    _ => json!([{"sha": CHECK_BASE}]),
                };
                json!({"sha": TEST_MERGE, "parents": parents})
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    for (state, reason) in [
        (0, "mergeability is not available"),
        (1, "head changed"),
        (2, "base changed"),
        (3, "does not match the observed base and head"),
        (5, "merge_commit_sha"),
        (6, "open and unmerged"),
        (7, "open and unmerged"),
        (8, "open and unmerged"),
        (9, "full commit SHA"),
        (10, "does not match the observed base and head"),
        (11, "does not match the observed base and head"),
    ] {
        stub.model().next = state;
        let result = forge.merge_request_check_runs(&repo, 7, CHECK_HEAD, CHECK_BASE);
        assert!(
            matches!(&result, Err(Error::Bad(why)) if why.contains(reason)),
            "{result:?}"
        );
    }
    stub.model().next = 4;
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 7, CHECK_HEAD, CHECK_BASE),
        Err(Error::Conflict(why)) if why.contains("merge conflict") && why.contains(CHECK_HEAD)
    ));
}

#[test]
fn github_effective_checks_use_the_test_merge_unless_it_has_no_statuses() {
    use jidoka_forge::CheckConclusion;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let head_reads = Arc::new(AtomicUsize::new(0));
    let seen_head_reads = Arc::clone(&head_reads);
    let stub = Stub::start(move |model, req| {
        let body = match req.path.strip_prefix("/repos/acme/widgets/") {
            Some("pulls/7") => check_candidate(),
            Some(path) if path.strip_prefix("git/commits/") == Some(TEST_MERGE) => {
                json!({"sha": TEST_MERGE, "parents": [{"sha": CHECK_BASE}, {"sha": CHECK_HEAD}]})
            }
            Some(path) => {
                let Some((sha, endpoint)) = path
                    .strip_prefix("commits/")
                    .and_then(|path| path.split_once('/'))
                else {
                    return missing();
                };
                if sha == CHECK_HEAD {
                    seen_head_reads.fetch_add(1, Ordering::Relaxed);
                }
                match (sha, endpoint, model.next) {
                    (TEST_MERGE, "check-runs?per_page=100&page=1", 2) => {
                        json!({"total_count": 1, "check_runs": [{"id": 31, "name": "ci", "status": "completed", "conclusion": "success"}]})
                    }
                    (TEST_MERGE, "check-runs?per_page=100&page=1", 4) => {
                        json!({"total_count": 1, "check_runs": []})
                    }
                    (TEST_MERGE, "check-runs?per_page=100&page=1", _) => {
                        json!({"total_count": 0, "check_runs": []})
                    }
                    (TEST_MERGE, "statuses?per_page=100&page=1", 0) => {
                        json!([{"id": 21, "context": "ci", "state": "failure"}])
                    }
                    (TEST_MERGE, "statuses?per_page=100&page=1", 1 | 2 | 4)
                    | (CHECK_HEAD, "statuses?per_page=100&page=1", _) => json!([]),
                    (CHECK_HEAD, "check-runs?per_page=100&page=1", _) => {
                        let conclusion = if model.next == 2 {
                            "failure"
                        } else {
                            "success"
                        };
                        json!({"total_count": 1, "check_runs": [{"id": 11, "name": "ci", "status": "completed", "conclusion": conclusion}]})
                    }
                    _ => return missing(),
                }
            }
            None => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    for (state, conclusion) in [
        (0, CheckConclusion::Fail),
        (1, CheckConclusion::Pass),
        (2, CheckConclusion::Pass),
    ] {
        stub.model().next = state;
        let checks = forge
            .merge_request_check_runs(&repo, 7, CHECK_HEAD, CHECK_BASE)
            .unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].name, "ci");
        assert_eq!(checks[0].conclusion, conclusion);
    }
    // An unavailable status listing is not an empty listing.
    stub.model().next = 3;
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 7, CHECK_HEAD, CHECK_BASE),
        Err(Error::NotFound(_))
    ));
    stub.model().next = 4;
    let before = head_reads.load(Ordering::Relaxed);
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 7, CHECK_HEAD, CHECK_BASE),
        Err(Error::Bad(why)) if why.contains("page size does not match total_count")
    ));
    assert_eq!(head_reads.load(Ordering::Relaxed), before);
}

#[test]
fn conditional_cache_rejects_uncached_304_and_clears_on_error() {
    use jidoka_forge::http::{Client, ConditionalCache};
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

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
}

const CHECK_RUN_PATH: &str = "/repos/acme/widgets/commits/cafebabe/check-runs?per_page=100&page=";

fn check_page(total_count: u64, ids: std::ops::Range<usize>) -> Value {
    let runs: Vec<_> = ids
        .map(|id| {
            json!({"id": id, "name": format!("c{id}"), "status": "completed", "conclusion": "success"})
        })
        .collect();
    json!({"total_count": total_count, "check_runs": runs})
}

#[test]
fn github_check_runs_accepts_the_exact_cap_but_not_more() {
    let stub = Stub::start(|model, req| {
        let body = if let Some(page) = req.path.strip_prefix(CHECK_RUN_PATH) {
            let page: usize = page.parse().unwrap();
            if !(1..=10).contains(&page) {
                return missing();
            }
            let first = (page - 1) * 100 + 1;
            check_page(model.next, first..first + 100)
        } else if req.path == "/repos/acme/widgets/commits/cafebabe/statuses?per_page=100&page=1" {
            json!([])
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    stub.model().next = 1000;
    assert_eq!(forge.check_runs(&repo, "cafebabe").unwrap().len(), 1000);
    stub.model().next = 1001;
    assert!(matches!(
        forge.check_runs(&repo, "cafebabe"),
        Err(Error::Bad(why)) if why.contains("more than 10 GitHub check-run pages")
    ));
}

#[test]
fn github_check_runs_rejects_inconsistent_pages_without_showing_response_data() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let first = check_page(200, 1..101);
    for (reason, pages) in [
        (
            "invalid GitHub check-run total_count",
            vec![json!({"check_runs": []})],
        ),
        (
            "invalid GitHub check-run total_count",
            vec![json!({"total_count": "0", "check_runs": []})],
        ),
        (
            "check_runs array expected",
            vec![json!({"total_count": 0, "check_runs": "private output"})],
        ),
        (
            "page size does not match total_count",
            vec![check_page(101, 1..102)],
        ),
        (
            "page size does not match total_count",
            vec![first.clone(), check_page(200, 101..200)],
        ),
        (
            "total_count changed",
            vec![first.clone(), check_page(201, 101..201)],
        ),
        ("duplicate GitHub check run ID", vec![first.clone(), first]),
    ] {
        let stub = Stub::start(move |_, req| {
            let Some(page) = req.path.strip_prefix(CHECK_RUN_PATH) else {
                return missing();
            };
            pages
                .get(page.parse::<usize>().unwrap() - 1)
                .map_or_else(missing, |body| Reply {
                    status: 200,
                    body: body.clone(),
                })
        });
        let result = Github::new(stub.url(), "secret").check_runs(&repo, "cafebabe");
        assert!(
            matches!(&result, Err(Error::Bad(why)) if why.contains(reason) && !why.contains("private output")),
            "{result:?}"
        );
    }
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
                body: json!({"commit": {"sha": "head-gh-1", "commit": {"tree": {"sha": "tree-gh-1"}}}}),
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

#[test]
fn github_comparison_reports_only_complete_changed_paths() {
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let comparison = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        assert_eq!(
            req.path,
            format!("/repos/acme/widgets/compare/{base}...{head}?per_page=1&page=1")
        );
        let mut body = json!({"base_commit": {"sha": base}, "merge_base_commit": {"sha": base},
            "total_commits": 1, "commits": [{"sha": head}]});
        match model.next {
            0 => {
                body["files"] =
                    json!([{"filename": "new", "previous_filename": "old", "status": "renamed"}]);
            }
            1 => {
                body["files"] = json!([
                    {"filename": "ordinary", "status": "modified"},
                    {"filename": "new", "patch": "Private patch"}
                ]);
            }
            2 => {}
            _ => {
                body["files"] = json!([{"filename": "ordinary", "status": "modified"}]);
                body["truncated"] = json!(true);
            }
        }
        Reply { status: 200, body }
    });
    let forge = Github::new(comparison.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let files = forge.compare_for_merge(&repo, &base, &head).unwrap();
    assert!(files.up_to_date);
    assert_eq!(files.paths, Some(vec!["new".to_owned(), "old".to_owned()]));
    for case in 1..=3 {
        comparison.model().next = case;
        let observed = forge.compare_for_merge(&repo, &base, &head).unwrap();
        assert!(observed.up_to_date);
        assert_eq!(observed.paths, None, "case {case}");
    }
}

#[test]
fn github_comparison_confirms_behind_even_with_capped_changed_paths() {
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let comparison = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let merge_base = "c".repeat(40);
        let compare = format!("/repos/acme/widgets/compare/{base}...{head}?per_page=1");
        let body = if req.path == format!("{compare}&page=1") {
            let files: Vec<_> = (0..300)
                .map(|id| json!({"filename": format!("file-{id}"), "status": "added"}))
                .collect();
            let compared_base = if model.next == 1 { &head } else { &base };
            let ancestor = if model.next == 2 {
                "not a SHA"
            } else {
                &merge_base
            };
            json!({"base_commit": {"sha": compared_base}, "merge_base_commit": {"sha": ancestor},
                "total_commits": 2, "commits": [{"sha": "d".repeat(40)}], "files": files})
        } else {
            assert_eq!(req.path, format!("{compare}&page=2"));
            let ancestor = if model.next == 3 { &base } else { &merge_base };
            let compared_head = if model.next == 4 { &base } else { &head };
            json!({"base_commit": {"sha": base}, "merge_base_commit": {"sha": ancestor},
                "total_commits": 2, "commits": [{"sha": compared_head}]})
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(comparison.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let files = forge.compare_for_merge(&repo, &base, &head).unwrap();
    assert!(!files.up_to_date);
    assert_eq!(files.paths, None);
    for case in 1..=4 {
        comparison.model().next = case;
        assert!(
            matches!(
                forge.compare_for_merge(&repo, &base, &head),
                Err(Error::Bad(_))
            ),
            "case {case}"
        );
    }
}

#[test]
fn github_comparison_uses_the_merge_base_as_head_only_for_zero_commits() {
    let stub = Stub::start(|model, _| {
        let head = "b".repeat(40);
        let commits = if model.next == 0 {
            json!([])
        } else {
            json!([{"sha": head}])
        };
        Reply {
            status: 200,
            body: json!({
                "base_commit": {"sha": "a".repeat(40)}, "merge_base_commit": {"sha": head},
                "total_commits": model.next, "commits": commits, "files": []
            }),
        }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let files = forge.compare_for_merge(&repo, &base, &head).unwrap();
    assert!(!files.up_to_date);
    assert_eq!(files.paths, Some(Vec::new()));
    stub.model().next = 1;
    assert!(matches!(
        forge.compare_for_merge(&repo, &base, &head),
        Err(Error::Bad(message)) if message.contains("contradicts its ancestry")
    ));
}

#[test]
fn github_distinguishes_comment_surfaces_and_requires_code_resolution_data() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == "/graphql" {
            if model.reject {
                json!({
                    "errors": [{"message": "Untrusted error detail"}],
                    "data": {"repository": {"pullRequest": {"reviewThreads": {
                        "nodes": [{"comments": {"nodes": [{"body": "Untrusted partial data"}]}}]
                    }}}}
                })
            } else {
                json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                    "pageInfo": {"hasNextPage": false}, "nodes": [{
                        "id": "T", "isResolved": true, "resolvedBy": {"databaseId": 21}, "comments": {
                            "pageInfo": {"hasNextPage": false},
                            "nodes": [{
                                "fullDatabaseId": "14", "author": {"login": "dev", "databaseId": 20},
                                "body": "code", "state": "SUBMITTED", "pullRequestReview": {"state": "COMMENTED"}
                            }]
                        }
                    }]
                }}}}})
            }
        } else if req.path.contains("/issues/10/comments?") {
            json!([{"id": 13, "user": {"id": 20, "login": "dev"}, "body": "issue"}])
        } else if req.path.contains("/issues/11/comments?") {
            json!([{"id": 15, "user": {"id": 20, "login": "dev"}, "body": "request"}])
        } else {
            assert!(req.path.contains("/pulls/11/reviews?"));
            json!([{"id": 16, "state": "APPROVED", "body": ""},
                {"state": "PENDING", "body": {"private": "draft"}}])
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(threads[0].source, "issue");
    assert_eq!(threads[1].source, "merge_request");
    assert!(threads[2].source.starts_with("code:"));
    assert!(threads[2].resolved);
    assert_eq!(threads[2].resolver_id.as_deref(), Some("21"));
    assert_eq!(threads[2].resolved_through, None);
    assert_eq!(threads[2].author_ids[&14], "20");
    assert_eq!(threads[2].comments[0].body, "code");
    stub.model().reject = true;
    assert_eq!(forge.input_threads(&repo, 10, None).unwrap(), threads[..1]);
    assert!(matches!(
        forge.input_threads(&repo, 10, Some(11)),
        Err(Error::Bad(why)) if why.contains("GraphQL observation unavailable") && !why.contains("Untrusted")
    ));
}

#[test]
fn github_requires_string_bodies_for_issue_request_and_review_input() {
    let stub = Stub::start(|model, req| {
        let surface = if req.path.contains("/issues/10/comments?") {
            1
        } else if req.path.contains("/issues/11/comments?") {
            2
        } else {
            assert!(req.path.contains("/pulls/11/reviews?"));
            3
        };
        let mut item = json!({"id": surface, "user": {"id": 20, "login": "dev"},
            "state": "COMMENTED", "body": ""});
        if surface == model.next {
            item.as_object_mut().unwrap().remove("body");
        }
        Reply {
            status: 200,
            body: json!([item]),
        }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        forge.input_threads(&repo, 10, None).unwrap()[0].comments[0].body,
        ""
    );
    for surface in 1..=3 {
        stub.model().next = surface;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "GitHub Input body unavailable"
        ));
    }
}

#[test]
fn github_requires_published_rest_review_states() {
    let stub = Stub::start(|model, req| {
        let body = if req.path.contains("/pulls/11/reviews?") {
            match model.next {
                0 => json!([
                    {"id": 1, "state": "APPROVED", "body": "approval", "user": {"id": 17}},
                    {"id": 2, "state": "CHANGES_REQUESTED", "body": "changes", "user": {"id": 17}},
                    {"id": 3, "state": "COMMENTED", "body": "comment", "user": {"id": 17}},
                    {"id": 4, "state": "DISMISSED", "body": "dismissed review", "user": {"id": 17}},
                    {"id": 5, "state": "PENDING", "body": {"private": "draft"}}
                ]),
                1 => json!([{"id": 6, "body": "private draft"}]),
                2 => json!([{"id": 6, "body": "private draft", "state": null}]),
                3 => json!([{"id": 6, "body": "private draft", "state": true}]),
                _ => json!([{"id": 6, "body": "private draft", "state": "REQUEST_CHANGES"}]),
            }
        } else if req.path == "/graphql" {
            model.reject |= model.next != 0;
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": false}, "nodes": []
            }}}}})
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    let bodies: Vec<_> = threads
        .iter()
        .map(|thread| thread.comments[0].body.as_str())
        .collect();
    assert_eq!(
        bodies,
        ["approval", "changes", "comment", "dismissed review"]
    );
    for case in 1..=4 {
        stub.model().next = case;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "GitHub review publication unavailable"
        ));
        assert!(
            !stub.model().reject,
            "queried inline threads after unknown review state"
        );
    }
}

#[test]
fn github_validates_published_inline_bodies_across_pages() {
    let stub = Stub::start(|model, req| {
        let mut root = json!({"fullDatabaseId": "14", "author": {"login": "dev", "databaseId": 20},
            "body": "published thread", "state": "SUBMITTED", "pullRequestReview": {"state": "APPROVED"}});
        let mut reply = json!({"fullDatabaseId": "17", "author": {"login": "dev", "databaseId": 22},
            "body": "published reply", "state": "SUBMITTED", "pullRequestReview": null});
        if model.next == 1 {
            root["body"] = Value::Null;
        } else if model.next == 2 {
            reply["body"] = json!({"private": "malformed reply"});
        }
        let variables = &req.body["variables"];
        if req.path == "/graphql" {
            let query = req.body["query"].as_str().unwrap();
            assert!(query.contains("pullRequestReview { state }"));
        }
        let body = if req.path != "/graphql" {
            json!([])
        } else if variables["id"] == "mixed" {
            assert_eq!(variables["after"], "reply-page");
            json!({"data": {"node": {"comments": {
                "pageInfo": {"hasNextPage": false}, "nodes": [
                    {"fullDatabaseId": "16", "author": {"login": "dev", "databaseId": 21},
                        "state": "PENDING", "pullRequestReview": {"state": "PENDING"}},
                    reply
                ]
            }}}})
        } else if variables["after"] == "thread-page" {
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": false}, "nodes": [{
                    "id": "pending-only", "isResolved": false, "comments": {
                        "pageInfo": {"hasNextPage": false}, "nodes": [
                            {"fullDatabaseId": "18", "author": {"login": "dev", "databaseId": 20},
                                "body": null, "state": "PENDING", "pullRequestReview": {"state": "PENDING"}}
                        ]
                    }
                }]
            }}}}})
        } else {
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": true, "endCursor": "thread-page"}, "nodes": [{
                    "id": "mixed", "isResolved": true, "resolvedBy": {"databaseId": 21}, "comments": {
                        "pageInfo": {"hasNextPage": true, "endCursor": "reply-page"}, "nodes": [
                            root,
                            {"fullDatabaseId": "15", "author": {"login": "dev", "databaseId": 21},
                                "body": {"private": "draft"}, "state": "PENDING", "pullRequestReview": {"state": "PENDING"}}
                        ]
                    }
                }]
            }}}}})
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    let code: Vec<_> = threads
        .iter()
        .filter(|thread| thread.source.starts_with("code:"))
        .collect();
    assert_eq!(code.len(), 1);
    assert_eq!(code[0].source, "code:mixed");
    let comments: Vec<_> = code[0]
        .comments
        .iter()
        .map(|comment| (comment.id, comment.body.as_str()))
        .collect();
    assert_eq!(
        comments,
        [(14, "published thread"), (17, "published reply")]
    );
    assert_eq!(
        code[0].author_ids,
        std::collections::BTreeMap::from([(14, "20".to_owned()), (17, "22".to_owned())])
    );
    assert_eq!(code[0].resolved_through, None);
    for failure in 1..=2 {
        stub.model().next = failure;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "GitHub Input body unavailable"
        ));
    }
}

#[test]
fn github_refuses_incomplete_code_threads() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == "/graphql" {
            let comments = match model.next {
                1 => json!({"nodes": [], "pageInfo": {"hasNextPage": false}}),
                2 => json!({"nodes": [], "pageInfo": {"hasNextPage": null}}),
                _ => json!({"nodes": [{"state": "SUBMITTED", "pullRequestReview": null,
                     "fullDatabaseId": "invalid", "author": {"login": "dev", "databaseId": 20},
                     "body": "Review comment"}], "pageInfo": {"hasNextPage": false}}),
            };
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": false}, "nodes": [{
                    "id": "T", "isResolved": false, "comments": comments
                }]
            }}}}})
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (case, reason) in [
        (1, "no visible comments"),
        (2, "pagination unavailable"),
        (3, "comment id unavailable"),
    ] {
        stub.model().next = case;
        assert!(matches!(forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(message)) if message.contains(reason)));
    }
}

#[test]
fn github_rejects_unverified_inline_comment_publication_without_showing_text() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == "/graphql" {
            let mut comment = json!({
                "fullDatabaseId": "14", "author": {"login": "dev", "databaseId": 20},
                "state": "SUBMITTED", "body": "private payload"
            });
            match model.next {
                1 => comment["pullRequestReview"] = json!({"state": "private payload"}),
                2 => {
                    comment["pullRequestReview"] = Value::Null;
                    comment["state"] = Value::Null;
                }
                _ => {}
            }
            json!({"data": {"repository": {"pullRequest": {"reviewThreads": {
                "pageInfo": {"hasNextPage": false}, "nodes": [{
                    "id": "T", "isResolved": false, "comments": {
                        "pageInfo": {"hasNextPage": false}, "nodes": [comment]
                    }
                }]
            }}}}})
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for case in 0..=2 {
        stub.model().next = case;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "GitHub code comment publication unavailable"
        ));
    }
}

#[test]
fn github_requires_a_source_for_every_classic_check_context() {
    let stub = Stub::start(|model, req| {
        let body = match req.path.as_str() {
            "/repos/acme/widgets" => json!({"default_branch": "main",
                "allow_merge_commit": true, "allow_squash_merge": true, "allow_rebase_merge": true}),
            "/repos/acme/widgets/branches/main/protection" => {
                let mut checks = json!({"strict": true, "contexts": ["ci"],
                    "checks": [{"context": "ci", "app_id": null}]});
                match model.next {
                    1 => checks["checks"][0] = json!({"context": "ci"}),
                    2 => checks["contexts"] = json!([""]),
                    _ => checks["contexts"] = json!(["ci", "deploy"]),
                }
                json!({"restrictions": null, "required_status_checks": checks})
            }
            "/repos/acme/widgets/branches/main/protection/required_signatures" => {
                json!({"enabled": false})
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (case, reason) in [
        (1, "required status check lacks its source"),
        (2, "lacks its context name"),
        (3, "`deploy` lacks its source"),
    ] {
        stub.model().next = case;
        assert!(
            matches!(forge.repo_rules(&repo), Err(Error::Bad(message)) if message.contains(reason))
        );
    }
}

#[test]
fn github_reads_classic_protection_and_effective_rulesets() {
    let stub = Stub::start(|model, req| {
        let path = req.path.split('?').next().unwrap();
        let body = match path {
            "/repos/acme/widgets" => json!({"default_branch": "release/main",
                "allow_merge_commit": true, "allow_squash_merge": true, "allow_rebase_merge": true}),
            "/repos/acme/widgets/branches/release%2Fmain/protection" => {
                let restrictions = match model.next {
                    6 => json!({"users": [{"login": "dev"}], "teams": [], "apps": []}),
                    7 => json!({"users": [], "teams": [{"slug": "release"}], "apps": []}),
                    8 => json!({"users": [], "teams": [], "apps": [{"slug": "factory"}]}),
                    9 => json!({"users": [], "teams": [], "apps": []}),
                    _ => json!(null),
                };
                json!({"restrictions": restrictions,
                    "required_status_checks": {"strict": false, "contexts": ["classic"],
                        "checks": [{"context": "classic", "app_id": null}]}})
            }
            "/repos/acme/widgets/branches/release%2Fmain/protection/required_signatures" => {
                json!({"enabled": model.next == 1})
            }
            "/repos/acme/widgets/rules/branches/release%2Fmain" => match model.next {
                2 => json!([{"type": "required_signatures"}]),
                3 => return missing(),
                4 => json!([{"type": "merge_queue"}]),
                5 => json!([{"type": "required_status_checks", "parameters": {
                    "strict_required_status_checks_policy": true,
                    "required_status_checks": [{"context": "bound", "integration_id": 88}]
                }}]),
                _ => json!([{"type": "required_linear_history"},
                {"type": "required_status_checks", "parameters": {
                    "strict_required_status_checks_policy": true,
                    "required_status_checks": [{"context": "ruleset"}]
                }}]),
            },
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    let rules = forge.repo_rules(&repo).unwrap();
    assert_eq!(rules.required_checks, ["classic", "ruleset"]);
    assert!(rules.require_up_to_date);
    assert!(!rules.require_signed_commits);
    assert_eq!(
        rules.allowed_merge_methods,
        [
            jidoka_forge::MergeMethod::Squash,
            jidoka_forge::MergeMethod::Rebase
        ]
    );
    for source in [1, 2] {
        stub.model().next = source;
        let rules = forge.repo_rules(&repo).unwrap();
        assert!(rules.require_signed_commits);
        assert_eq!(rules.allowed_merge_methods, []);
    }
    stub.model().next = 3;
    assert!(matches!(forge.repo_rules(&repo), Err(Error::NotFound(_))));
    assert_eq!(forge.default_branch(&repo).unwrap(), "release/main");
    for source in [4, 5] {
        stub.model().next = source;
        assert!(matches!(forge.repo_rules(&repo), Err(Error::Bad(_))));
    }
    for source in 6..=9 {
        stub.model().next = source;
        assert!(matches!(
            forge.repo_rules(&repo),
            Err(Error::Bad(message)) if message.contains("restricts who can update the branch")
        ));
    }
}

#[test]
fn github_intersects_pull_request_rules_with_classic_merge_restrictions() {
    let stub = Stub::start(|model, req| {
        let body = match req.path.split('?').next().unwrap() {
            "/repos/acme/widgets" => json!({"default_branch": "main",
                "allow_merge_commit": true, "allow_squash_merge": true, "allow_rebase_merge": true}),
            "/repos/acme/widgets/branches/main/protection" => json!({
                "required_signatures": {"enabled": false},
                "required_linear_history": {"enabled": true},
                "lock_branch": {"enabled": model.next == 1}
            }),
            "/repos/acme/widgets/rules/branches/main" => {
                let parameters = match model.next {
                    2 => json!({"require_code_owner_review": true}),
                    3 => json!({"require_last_push_approval": true}),
                    4 => json!({"required_approving_review_count": 1}),
                    5 => json!({"required_review_thread_resolution": true}),
                    6 => json!({"required_reviewers": [{"id": 1}]}),
                    7 => json!({"allowed_merge_methods": "merge"}),
                    _ => {
                        json!({"allowed_merge_methods": ["merge", "squash"], "required_reviewers": []})
                    }
                };
                json!([{"type": "non_fast_forward"}, {"type": "pull_request", "parameters": parameters}])
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        forge.repo_rules(&repo).unwrap().allowed_merge_methods,
        [jidoka_forge::MergeMethod::Squash]
    );
    stub.model().next = 1;
    assert_eq!(
        forge.repo_rules(&repo).unwrap().allowed_merge_methods,
        Vec::<jidoka_forge::MergeMethod>::new()
    );
    for case in 2..=7 {
        stub.model().next = case;
        assert!(
            matches!(forge.repo_rules(&repo), Err(Error::Bad(_))),
            "case {case}"
        );
    }
}

fn classic_protection_reply(model: &mut Model, req: &Request) -> Reply {
    let body = match req.path.split('?').next().unwrap() {
        "/repos/acme/widgets" => json!({"default_branch": "main", "allow_merge_commit": true}),
        "/repos/acme/widgets/branches/main/protection" => match model.next {
            0..=2 => return missing(),
            3 => json!([]),
            4 => json!({"required_pull_request_reviews": {"require_code_owner_reviews": true}}),
            5 => json!({"required_conversation_resolution": {"enabled": true}}),
            6 => json!({"required_signatures": {"enabled": true}}),
            _ => json!({}),
        },
        "/repos/acme/widgets/branches/main" => match model.next {
            0 => json!({"protected": false}),
            1 => json!({"protection": {"enabled": false}}),
            _ => json!({"protected": true}),
        },
        "/repos/acme/widgets/rules/branches/main" => json!([]),
        _ => return missing(),
    };
    Reply { status: 200, body }
}

#[test]
fn github_requires_proof_that_missing_classic_protection_is_disabled() {
    let stub = Stub::start(classic_protection_reply);
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for case in [0, 1, 7] {
        stub.model().next = case;
        let rules = forge.repo_rules(&repo).unwrap();
        assert!(!rules.require_signed_commits);
        assert_eq!(
            rules.allowed_merge_methods,
            [jidoka_forge::MergeMethod::Merge]
        );
    }
    for (case, reason) in [
        (2, "not visible"),
        (3, "invalid GitHub branch protection"),
        (4, "native review requirements"),
        (5, "native conversation requirements"),
    ] {
        stub.model().next = case;
        assert!(
            matches!(
                forge.repo_rules(&repo),
                Err(Error::Bad(message)) if message.contains(reason)
            ),
            "case {case}"
        );
    }
    stub.model().next = 6;
    let rules = forge.repo_rules(&repo).unwrap();
    assert!(rules.require_signed_commits);
    assert_eq!(
        rules.allowed_merge_methods,
        Vec::<jidoka_forge::MergeMethod>::new()
    );
}

#[test]
fn github_requires_native_merge_acceptance_even_with_passing_checks() {
    let stub = Stub::start(|model, req| {
        let head = "b".repeat(40);
        let body = match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/graphql") => {
                assert_eq!(
                    req.body["variables"],
                    json!({"owner": "acme", "name": "widgets", "number": 1})
                );
                let query = req.body["query"].as_str().unwrap();
                for field in ["mergeStateStatus", "headRefOid", "state", "isDraft"] {
                    assert!(query.contains(field));
                }
                let mut pull = json!({
                    "headRefOid": head, "mergeStateStatus": "CLEAN", "state": "OPEN",
                    "isDraft": false
                });
                match model.next {
                    0 => pull["mergeStateStatus"] = json!("BLOCKED"),
                    1 => pull["mergeStateStatus"] = json!("UNSTABLE"),
                    2 => pull["mergeStateStatus"] = json!("BEHIND"),
                    3 => pull["mergeStateStatus"] = json!("HAS_HOOKS"),
                    4 => pull["mergeStateStatus"] = json!("private payload"),
                    5 => pull["mergeStateStatus"] = json!("DIRTY"),
                    6 => pull["headRefOid"] = json!("c".repeat(40)),
                    7 => pull["state"] = json!("CLOSED"),
                    8 => pull["isDraft"] = json!(true),
                    9 => pull["headRefOid"] = Value::Null,
                    10 => pull = Value::Null,
                    _ => {}
                }
                json!({"data": {"repository": {"pullRequest": pull}}})
            }
            ("PUT", "/repos/acme/widgets/pulls/1/merge") => {
                model.next_comment_id += 1;
                assert_eq!(req.body, json!({"sha": head, "merge_method": "squash"}));
                json!({"merged": true})
            }
            _ => return api(model, req),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let head = "b".repeat(40);
    {
        let mut model = stub.model();
        model.required_checks.push("suite".into());
        model
            .checks
            .insert(head.clone(), vec![("suite".into(), "success".into())]);
    }
    assert_eq!(forge.repo_rules(&repo).unwrap().required_checks, ["suite"]);
    let checks = forge.check_runs(&repo, &head).unwrap();
    assert_eq!(checks[0].name, "suite");
    assert_eq!(checks[0].conclusion, jidoka_forge::CheckConclusion::Pass);
    let merge = || forge.merge(&repo, 1, &head, jidoka_forge::MergeMethod::Squash);
    for (state, reason) in [
        (0, "BLOCKED"),
        (1, "UNSTABLE"),
        (2, "BEHIND"),
        (3, "HAS_HOOKS"),
        (4, "merge state is unknown"),
        (7, "not confirmed open and ready"),
        (8, "not confirmed open and ready"),
        (9, "head is unavailable"),
        (10, "merge state is unavailable"),
    ] {
        stub.model().next = state;
        assert!(matches!(
            merge(),
            Err(Error::Bad(message)) if message.contains(reason) && !message.contains("private payload")
        ));
        assert_eq!(stub.model().next_comment_id, 0);
    }
    for (state, reason) in [(5, "DIRTY"), (6, "source head moved")] {
        stub.model().next = state;
        assert!(matches!(
            merge(),
            Err(Error::Conflict(message)) if message.contains(reason)
        ));
        assert_eq!(stub.model().next_comment_id, 0);
    }
    stub.model().next = 11;
    assert!(matches!(
        forge.merge_if(&repo, 1, &head, jidoka_forge::MergeMethod::Squash, &mut || {
            Err(Error::Pending("an Input arrived during preflight".to_owned()))
        }),
        Err(Error::Pending(reason)) if reason.contains("Input arrived")
    ));
    assert_eq!(stub.model().next_comment_id, 0);
    merge().unwrap();
    assert_eq!(stub.model().next_comment_id, 1);
}

#[test]
fn github_requires_confirmation_that_a_pull_request_left_draft() {
    let stub = Stub::start(|_, req| {
        let body = if req.path == "/graphql" {
            assert_eq!(req.body["variables"]["id"], "PR1");
            json!({"data": {"markPullRequestReadyForReview": {"pullRequest": {"isDraft": true}}}})
        } else {
            json!({"node_id": "PR1"})
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(forge.mark_ready(&repo, 1),
        Err(Error::Bad(message)) if message.contains("isDraft was not confirmed false")));
}

#[test]
fn github_mark_ready_keeps_private_pull_request_data_out_of_errors() {
    const PRIVATE: &str = "private-pull-request-sentinel";
    let stub = Stub::start(|model, req| {
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/repos/acme/widgets/pulls/1");
        Reply {
            status: if model.reject { 422 } else { 200 },
            body: json!({"node_id": {"value": PRIVATE}, "body": PRIVATE}),
        }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        forge.mark_ready(&repo, 1),
        Err(Error::Bad(message)) if message.contains("mark pull request ready")
            && message.contains("node_id") && !message.contains(PRIVATE)
    ));
    stub.model().reject = true;
    assert!(matches!(
        forge.mark_ready(&repo, 1),
        Err(Error::Bad(message)) if message.contains("HTTP 422") && !message.contains(PRIVATE)
    ));
}

#[test]
fn github_requires_a_successful_merge_answer_and_recovers_a_proven_source() {
    let stub = Stub::start(|model, req| {
        let head = "b".repeat(40);
        let result = "c".repeat(40);
        let body = match req.method.as_str() {
            "POST" if req.path == "/graphql" => {
                json!({"data": {"repository": {"pullRequest": {
                    "headRefOid": head, "mergeStateStatus": "CLEAN", "state": "OPEN", "isDraft": false
                }}}})
            }
            "PUT" => {
                model.next += 1;
                assert_eq!(req.body["sha"], head);
                json!({"merged": false, "message": "not merged"})
            }
            _ if req.path.contains("/git/commits/") => {
                assert!(req.path.ends_with(&result));
                let source = if model.reject { "d".repeat(40) } else { head };
                json!({"parents": [{"sha": "a".repeat(40)}, {"sha": source}]})
            }
            _ => json!({"merged": true, "head": {"sha": head}, "merge_commit_sha": result}),
        };
        Reply { status: 200, body }
    });
    let forge = Github::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        forge.merge(&repo, 1, &"b".repeat(40), jidoka_forge::MergeMethod::Merge),
        Err(Error::Bad(message)) if message.contains("did not confirm the merge")
    ));
    assert_eq!(stub.model().next, 1);
    assert!(matches!(
        forge.merge(&repo, 1, "", jidoka_forge::MergeMethod::Merge),
        Err(Error::Conflict(message)) if message.contains("expected source head")
    ));
    assert_eq!(stub.model().next, 1);
    assert!(matches!(
        forge.merge(&repo, 1, CHECK_HEAD, jidoka_forge::MergeMethod::FastForward),
        Err(Error::Bad(message)) if message.contains("fast-forward")
    ));
    assert_eq!(stub.model().next, 1);
    assert_eq!(
        forge.merged_source_head(&repo, 1).unwrap(),
        Some("b".repeat(40))
    );
    stub.model().reject = true;
    assert_eq!(forge.merged_source_head(&repo, 1).unwrap(), None);
}
