//! The GitLab adapter against a stand-in of GitLab's API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{CheckConclusion, CheckRun, Error, Forge, MergeMethod, MergeRequestState, Repo};
use jidoka_forge_conformance::{
    Model, ModelIssue, ModelMergeRequest, Reply, Request, Stub, conformance, file_at_reply,
    file_reply, percent_decode,
};
use jidoka_forge_gitlab::Gitlab;
use serde_json::{Value, json};

const PROJECT: &str = "/api/v4/projects/acme%2Fwidgets/issues";

fn issue_json(number: u64, issue: &ModelIssue) -> Value {
    json!({
        "iid": number,
        "title": issue.title,
        "description": issue.body,
        "confidential": false,
        "state": if issue.open { "opened" } else { "closed" },
        "labels": issue.labels,
    })
}

fn missing() -> Reply {
    Reply {
        status: 404,
        body: json!({"message": "404 Not found"}),
    }
}

fn mr_json(mr: &ModelMergeRequest) -> Value {
    let state = match mr.state {
        MergeRequestState::Open => "opened",
        MergeRequestState::Merged => "merged",
        MergeRequestState::Closed => "closed",
    };
    let detailed_merge_status = match mr.state {
        MergeRequestState::Open if mr.draft => "draft_status",
        MergeRequestState::Open => "mergeable",
        _ => "not_open",
    };
    json!({
        "iid": mr.number,
        "title": mr.title,
        "description": mr.body,
        "source_branch": mr.head_branch,
        "target_branch": mr.base_branch,
        "source_project_id": if mr.from_fork { 2 } else { 1 },
        "target_project_id": 1,
        "squash_on_merge": false,
        "sha": mr.head_sha,
        "draft": mr.draft,
        "detailed_merge_status": detailed_merge_status,
        "state": state,
    })
}

fn handle_extra(model: &mut Model, request: &Request, path: &str, query: &str) -> Option<Reply> {
    if request.method == "GET" && path == "/api/v4/projects/acme%2Fwidgets" {
        return Some(Reply {
            status: 200,
            body: json!({
                "default_branch": "main",
                "merge_method": "merge",
                "squash_option": "default_off",
                "only_allow_merge_if_pipeline_succeeds": !model.required_checks.is_empty(),
            }),
        });
    }
    if request.method == "GET" && path == "/api/v4/projects/acme%2Fwidgets/push_rule" {
        return Some(Reply {
            status: 200,
            body: json!(null),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/v4/projects/acme%2Fwidgets/repository/commits/")
        && let Some(sha) = rest.strip_suffix("/statuses")
    {
        let list: Vec<Value> = model
            .checks
            .get(sha)
            .filter(|_| query.split('&').any(|pair| pair == "page=1"))
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, (name, st))| json!({"id": i + 1, "name": name, "status": st}))
            .collect();
        return Some(Reply {
            status: 200,
            body: Value::Array(list),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/v4/projects/acme%2Fwidgets/merge_requests") {
        return Some(handle_mrs(model, request, rest, query));
    }
    None
}

fn handle_mrs(model: &mut Model, request: &Request, rest: &str, query: &str) -> Reply {
    match (request.method.as_str(), rest) {
        ("POST", "") => {
            let title = request.body["title"].as_str().unwrap().to_owned();
            let draft = title.starts_with("Draft:") || title.starts_with("WIP:");
            let num = model.add_mr(ModelMergeRequest {
                number: 0,
                title,
                body: request.body["description"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                head_branch: request.body["source_branch"].as_str().unwrap().to_owned(),
                from_fork: false,
                base_branch: request.body["target_branch"].as_str().unwrap().to_owned(),
                head_sha: "abc1234".to_owned(),
                draft,
                state: MergeRequestState::Open,
                comments: Vec::new(),
            });
            Reply {
                status: 201,
                body: mr_json(&model.merge_requests[&num]),
            }
        }
        ("GET", "") => {
            let branch = query
                .split('&')
                .find_map(|p| p.strip_prefix("source_branch="))
                .map(percent_decode)
                .unwrap_or_default();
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
                    m.head_branch == branch
                        && (query.contains("state=all") || m.state == MergeRequestState::Open)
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
        (method, rest) => handle_mr_item(model, request, method, rest),
    }
}

fn handle_mr_item(model: &mut Model, request: &Request, method: &str, rest: &str) -> Reply {
    let mut parts = rest.trim_start_matches('/').split('/');
    let Some(num) = parts.next().and_then(|s| s.parse::<u64>().ok()) else {
        return missing();
    };
    match (method, parts.next(), parts.next()) {
        ("GET", None, None) => model
            .merge_requests
            .get(&num)
            .map_or_else(missing, |m| Reply {
                status: 200,
                body: mr_json(m),
            }),
        ("PUT", None, None) => {
            model.ready_mr(num);
            model
                .merge_requests
                .get(&num)
                .map_or_else(missing, |m| Reply {
                    status: 200,
                    body: mr_json(m),
                })
        }
        ("PUT", Some("merge"), None) => {
            let Some(mr) = model.merge_requests.get_mut(&num) else {
                return missing();
            };
            if request.body["sha"].as_str() != Some(mr.head_sha.as_str()) {
                return Reply {
                    status: 409,
                    body: json!({"message": "sha mismatch"}),
                };
            }
            mr.state = MergeRequestState::Merged;
            Reply {
                status: 200,
                body: mr_json(mr),
            }
        }
        ("POST", Some("notes"), None) => {
            let body = request.body["body"].as_str().unwrap_or_default();
            let Some(id) = model.add_mr_comment(num, "jidoka-bot", body) else {
                return missing();
            };
            Reply {
                status: 201,
                body: json!({"id": id}),
            }
        }
        ("GET", Some("notes"), None) => {
            let Some(mr) = model.merge_requests.get(&num) else {
                return missing();
            };
            let list: Vec<Value> = mr
                .comments
                .iter()
                .map(|(id, author, body)| {
                    json!({"id": id, "author": {"username": author}, "body": body})
                })
                .collect();
            Reply {
                status: 200,
                body: Value::Array(list),
            }
        }
        ("PUT", Some("notes"), Some(cid)) => {
            let Ok(id) = cid.parse::<u64>() else {
                return missing();
            };
            model.update_mr_comment(id, request.body["body"].as_str().unwrap_or_default());
            Reply {
                status: 200,
                body: json!({"id": id}),
            }
        }
        _ => missing(),
    }
}

fn api(model: &mut Model, request: &Request) -> Reply {
    if model.reject || request.headers.get("private-token").map(String::as_str) != Some("secret") {
        return Reply {
            status: 401,
            body: json!({"message": "401 Unauthorized"}),
        };
    }
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    if let Some(file) = path.strip_prefix("/api/v4/projects/acme%2Fwidgets/repository/files/") {
        assert!(
            !file.contains('/'),
            "GitLab takes the entire file path as one segment"
        );
        let git_ref = query.strip_prefix("ref=").unwrap();
        return if git_ref == "HEAD" {
            file_reply(model, file)
        } else {
            file_at_reply(model, file, git_ref)
        };
    }
    if let Some(reply) = handle_extra(model, request, path, query) {
        return reply;
    }
    let Some(rest) = path.strip_prefix(PROJECT) else {
        return missing();
    };
    handle_issues(model, request, rest, query)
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
            assert_eq!(param("state").as_deref(), Some("opened"));
            let limit: usize = param("per_page").unwrap().parse().unwrap();
            let page: usize = param("page").unwrap().parse().unwrap();
            // GitLab's merge requests are another resource: an issue listing never holds one.
            let open: Vec<Value> = model
                .issues
                .iter()
                .filter(|(_, issue)| issue.open && !issue.pull_request)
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
                body: request.body["description"].as_str().unwrap().to_owned(),
                open: true,
                ..ModelIssue::default()
            });
            Reply {
                status: 201,
                body: issue_json(number, &model.issues[&number]),
            }
        }
        (method, rest) => {
            let mut parts = rest.trim_start_matches('/').splitn(2, '/');
            let Some(number) = parts.next().and_then(|n| n.parse::<u64>().ok()) else {
                return missing();
            };
            let Some(issue) = model.issues.get_mut(&number) else {
                return missing();
            };
            match (method, parts.next()) {
                ("GET", None) => Reply {
                    status: 200,
                    body: issue_json(number, issue),
                },
                ("POST", Some("notes")) => {
                    issue
                        .comments
                        .push(request.body["body"].as_str().unwrap().to_owned());
                    Reply {
                        status: 201,
                        body: json!({"id": 1}),
                    }
                }
                ("PUT", None) => {
                    if let Some(labels) = request.body["labels"].as_str() {
                        issue.labels = labels
                            .split(',')
                            .filter(|label| !label.is_empty())
                            .map(str::to_owned)
                            .collect();
                    }
                    if request.body["state_event"] == "close" {
                        issue.open = false;
                    }
                    Reply {
                        status: 200,
                        body: issue_json(number, issue),
                    }
                }
                _ => missing(),
            }
        }
    }
}

#[test]
fn gitlab_conforms_to_the_port() {
    let stub = Stub::start(api);
    conformance(&stub, &Gitlab::new(stub.url(), "secret"));
}

#[test]
fn a_group_path_is_one_project_and_a_wrong_token_is_denied() {
    let stub = Stub::start(api);
    let nested = Repo {
        owner: "acme/sub".into(),
        name: "widgets".into(),
    };
    assert!(
        matches!(
            Gitlab::new(stub.url(), "secret").open_issues(&nested),
            Err(Error::NotFound(_))
        ),
        "the group path is encoded whole"
    );
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        Gitlab::new(stub.url(), "wrong").open_issues(&repo),
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        Gitlab::new("http://127.0.0.1:1", "secret").open_issues(&repo),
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
        Gitlab::new(object.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let nameless = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"title": "no iid", "confidential": false}]),
    });
    assert!(matches!(
        Gitlab::new(nameless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let untitled = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"iid": 1, "confidential": false}]),
    });
    assert!(matches!(
        Gitlab::new(untitled.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

#[test]
fn gitlab_skips_confidential_issues_and_refuses_direct_reads_and_input() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|model, req| {
        let private = || {
            // The invalid title would fail projection if the issue were not filtered first.
            json!({"iid": 2, "title": {"text": PRIVATE}, "description": PRIVATE,
                "confidential": true})
        };
        let body = match req.path.strip_prefix(PROJECT) {
            Some("/2") => private(),
            Some(query) if query.starts_with('?') => {
                if query.ends_with("&page=1") {
                    json!([
                        {"iid": 1, "title": "First public issue", "confidential": false},
                        private(),
                        {"iid": 3, "title": "Second public issue", "confidential": false}
                    ])
                } else {
                    json!([])
                }
            }
            _ => {
                model.next += 1;
                return missing();
            }
        };
        assert_eq!(req.method, "GET");
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    let issues = forge.open_issues(&repo).unwrap();
    let numbers: Vec<_> = issues.iter().map(|issue| issue.number).collect();
    assert_eq!(numbers, [1, 3]);
    for error in [
        forge.issue(&repo, 2).unwrap_err(),
        forge.input_threads(&repo, 2, Some(11)).unwrap_err(),
    ] {
        assert!(matches!(error, Error::ConfidentialIssue));
    }
    assert_eq!(stub.model().next, 0, "no discussion endpoint was requested");
}

#[test]
fn gitlab_inspects_open_and_closed_confidential_issue_numbers() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|model, req| {
        assert_eq!(req.method, "GET");
        let private = |iid, state| {
            json!({"iid": iid, "state": state, "confidential": true,
                "title": {"text": PRIVATE}, "description": PRIVATE, "labels": [PRIVATE]})
        };
        let public = |iid, title| json!({"iid": iid, "state": "opened", "confidential": false, "title": title});
        let body = match req.path.strip_prefix(PROJECT) {
            Some("?state=opened&per_page=100&page=1") => json!([
                public(1, "Shared issue"),
                private(2, "opened"),
                public(3, "Previously shared issue"),
                public(5, "Stale public row")
            ]),
            Some("?state=opened&per_page=100&page=2") => {
                json!([private(5, "opened"), public(2, "Later stale public row")])
            }
            Some("?state=closed&confidential=true&per_page=100&page=1") => {
                model.next += 1;
                json!([
                    private(2, "closed"),
                    private(3, "closed"),
                    {"iid": 1, "state": "closed", "confidential": false, "description": PRIVATE}
                ])
            }
            Some("?state=closed&confidential=true&per_page=100&page=2") => {
                model.next += 1;
                json!([private(4, "closed")])
            }
            Some("?state=closed&confidential=true&per_page=100&page=3") => {
                model.next += 1;
                json!([])
            }
            Some("?state=opened&per_page=100&page=3") => json!([]),
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    let shared = forge.open_issues(&repo).unwrap();
    let numbers: Vec<_> = shared.iter().map(|issue| issue.number).collect();
    assert_eq!(numbers, [1, 3]);
    assert_eq!(stub.model().next, 0, "Brief does not query closed issues");

    let observed = forge.inspect_open_issues(&repo);
    assert_eq!(observed.shared.unwrap().as_slice(), &shared[..1]);
    assert_eq!(observed.confidential, [2, 3, 4, 5]);
    assert!(observed.confidential_incomplete.is_none());
    assert_eq!(stub.model().next, 3, "all closed pages were queried");
}

#[test]
fn gitlab_manages_write_capable_deploy_keys_only_on_the_named_project() {
    const PATH: &str = "/api/v4/projects/acme%2Fgroup%2Fwidgets/deploy_keys";
    const TITLE: &str = "jidoka-project-outpost";
    const KEY: &str = "ssh-ed25519 AAAA";
    let stub = Stub::start(|model, request| {
        let Some(suffix) = request.path.strip_prefix(PATH) else {
            return missing();
        };
        let key = json!({"id": 29, "title": TITLE, "key": KEY, "can_push": model.next != 30});
        let (status, body) = match (request.method.as_str(), suffix) {
            _ if model.reject => (403, Value::Null),
            ("GET", "?per_page=100&page=1") if matches!(model.next, 29 | 30) => (200, json!([key])),
            ("GET", "?per_page=100&page=1" | "?per_page=100&page=2") => (200, json!([])),
            ("POST", "") if model.next == 99 => (405, Value::Null),
            ("POST", "")
                if request.body == json!({"title": TITLE, "key": KEY, "can_push": true}) =>
            {
                model.next = 29;
                (201, key)
            }
            ("DELETE", "/29") if matches!(model.next, 29 | 30) => {
                model.next = 0;
                (204, Value::Null)
            }
            _ => return missing(),
        };
        Reply { status, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme/group".into(),
        name: "widgets".into(),
    };
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), None);
    stub.model().reject = true;
    assert!(matches!(
        forge.find_deploy_key(&repo, TITLE, KEY),
        Err(Error::Denied(message)) if message.contains("api scope")
    ));
    assert!(matches!(
        forge.register_deploy_key(&repo, TITLE, KEY),
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        forge.revoke_deploy_key(&repo, 29),
        Err(Error::Denied(_))
    ));
    stub.model().reject = false;
    stub.model().next = 99;
    assert!(matches!(
        forge.register_deploy_key(&repo, TITLE, KEY),
        Err(Error::Bad(message)) if message.contains("HTTP 405")
    ));
    stub.model().next = 0;
    assert_eq!(forge.register_deploy_key(&repo, TITLE, KEY).unwrap(), 29);
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), Some(29));
    stub.model().next = 30;
    assert!(matches!(
        forge.find_deploy_key(&repo, TITLE, KEY),
        Err(Error::Conflict(_))
    ));
    let id = forge
        .find_deploy_key_for_revocation(&repo, TITLE, KEY)
        .unwrap()
        .unwrap();
    forge.revoke_deploy_key(&repo, id).unwrap();
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), None);
}

#[test]
fn gitlab_preserves_confidential_ids_when_later_open_page_fails() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|_, req| {
        let body = match req.path.strip_prefix(PROJECT) {
            Some("?state=opened&per_page=100&page=1") => json!([
                {"iid": 1, "state": "opened", "confidential": false, "title": "Shared issue"},
                {"iid": 2, "state": "opened", "confidential": true, "description": PRIVATE}
            ]),
            Some("?state=opened&per_page=100&page=2") => {
                return Reply {
                    status: 503,
                    body: json!({"message": PRIVATE}),
                };
            }
            Some("?state=closed&confidential=true&per_page=100&page=1") => {
                json!([{"iid": 3, "state": "closed", "confidential": true, "description": PRIVATE}])
            }
            Some("?state=closed&confidential=true&per_page=100&page=2") => json!([]),
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    let observed = forge.inspect_open_issues(&repo);
    assert!(matches!(
        observed.shared,
        Err(Error::Unreachable(message)) if message.contains("HTTP 503") && !message.contains(PRIVATE)
    ));
    assert_eq!(observed.confidential, [2, 3]);
    assert!(observed.confidential_incomplete.is_none());
}

#[test]
fn gitlab_keeps_public_open_issues_when_later_closed_page_fails() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|_, req| {
        let body = match req.path.strip_prefix(PROJECT) {
            Some("?state=opened&per_page=100&page=1") => json!([
                {"iid": 1, "state": "opened", "confidential": false, "title": "Shared issue"},
                {"iid": 2, "state": "opened", "confidential": false, "title": "Stale public row"},
                {"iid": 3, "state": "opened", "confidential": true, "description": PRIVATE}
            ]),
            Some("?state=opened&per_page=100&page=2") => json!([]),
            Some("?state=closed&confidential=true&per_page=100&page=1") => json!([
                {"iid": 2, "state": "closed", "confidential": true, "description": PRIVATE},
                {"iid": 4, "state": "closed", "confidential": true, "description": PRIVATE}
            ]),
            Some("?state=closed&confidential=true&per_page=100&page=2") => {
                return Reply {
                    status: 503,
                    body: json!({"message": PRIVATE}),
                };
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    let observed = forge.inspect_open_issues(&repo);
    let shared = observed.shared.unwrap();
    let numbers: Vec<_> = shared.iter().map(|issue| issue.number).collect();
    assert_eq!(numbers, [1]);
    assert_eq!(observed.confidential, [2, 3, 4]);
    assert!(matches!(
        observed.confidential_incomplete,
        Some(Error::Unreachable(message)) if message.contains("HTTP 503") && !message.contains(PRIVATE)
    ));
}

#[test]
fn gitlab_does_not_infer_closed_issue_visibility_from_the_filter() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|model, req| match req.path.strip_prefix(PROJECT) {
        Some("?state=opened&per_page=100&page=1") => Reply {
            status: 200,
            body: json!([]),
        },
        Some("?state=closed&confidential=true&per_page=100&page=1") => match model.next {
            0 => Reply {
                status: 200,
                body: json!([{"iid": 2, "state": "closed", "confidential": "true",
                    "description": PRIVATE}]),
            },
            1 => Reply {
                status: 200,
                body: json!([{"iid": 0, "state": "closed", "confidential": true,
                    "description": PRIVATE}]),
            },
            _ => Reply {
                status: 403,
                body: json!({"message": PRIVATE}),
            },
        },
        _ => missing(),
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    for case in 0..=2 {
        stub.model().next = case;
        let observed = forge.inspect_open_issues(&repo);
        assert_eq!(observed.shared.unwrap(), Vec::<jidoka_forge::Issue>::new());
        assert_eq!(observed.confidential, Vec::<u64>::new());
        match (case, observed.confidential_incomplete.unwrap()) {
            (0 | 1, Error::Bad(message)) | (2, Error::Denied(message)) => {
                assert!(!message.contains(PRIVATE));
            }
            (_, error) => panic!("unexpected inspection error: {error}"),
        }
    }
}

#[test]
fn gitlab_discards_input_when_the_issue_becomes_confidential() {
    const PRIVATE: &str = "private issue and discussion payload";
    let stub = Stub::start(|model, req| {
        assert_eq!(req.method, "GET");
        let body = match (
            model.next,
            req.path.strip_prefix("/api/v4/projects/acme%2Fwidgets"),
        ) {
            (0, Some("/issues/10")) => json!({"iid": 10, "confidential": false}),
            (1, Some("/issues/10/discussions?per_page=100&page=1")) => json!([{
                "id": "issue-thread",
                "notes": [{
                    "id": 1, "type": null, "system": false, "internal": false,
                    "resolvable": false, "author": {"id": 17, "username": "writer"}, "body": PRIVATE
                }]
            }]),
            (2, Some("/issues/10/discussions?per_page=100&page=2"))
            | (3, Some("/merge_requests/11/discussions?per_page=100&page=1")) => json!([]),
            (4, Some("/issues/10")) => {
                json!({"iid": 10, "confidential": true, "description": PRIVATE})
            }
            _ => return missing(),
        };
        model.next += 1;
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    let error = forge.input_threads(&repo, 10, Some(11)).unwrap_err();
    assert!(matches!(error, Error::ConfidentialIssue));
    assert_eq!(stub.model().next, 5);
}

#[test]
fn gitlab_rejects_unproven_issue_visibility_without_exposing_payloads() {
    const PRIVATE: &str = "private issue payload";
    let stub = Stub::start(|model, req| {
        let mut issue = json!({"iid": 1, "title": PRIVATE, "description": PRIVATE});
        match model.next {
            0 => {}
            1 => issue["confidential"] = Value::Null,
            2 => issue["confidential"] = json!("false"),
            _ => issue["confidential"] = json!({"text": PRIVATE}),
        }
        let body = match req.path.strip_prefix(PROJECT) {
            Some("/1") => issue,
            Some(query) if query.starts_with('?') => {
                if query.ends_with("&page=1") {
                    json!([issue])
                } else {
                    json!([])
                }
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };

    for case in 0..=3 {
        stub.model().next = case;
        for error in [
            forge.open_issues(&repo).unwrap_err(),
            forge.issue(&repo, 1).unwrap_err(),
            forge.input_threads(&repo, 1, Some(11)).unwrap_err(),
        ] {
            assert!(
                matches!(error, Error::Bad(why) if !why.contains(PRIVATE)),
                "visibility case {case}"
            );
        }
    }
}

#[test]
fn a_group_path_with_slashes_is_one_encoded_segment() {
    let stub = Stub::start(|_, request| {
        if request
            .path
            .starts_with("/api/v4/projects/acme%2Fsub%2Fwidgets/issues?")
        {
            Reply {
                status: 200,
                body: json!([]),
            }
        } else {
            Reply {
                status: 404,
                body: json!({"message": request.path}),
            }
        }
    });
    let nested = Repo {
        owner: "acme/sub".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        Gitlab::new(stub.url(), "secret")
            .open_issues(&nested)
            .unwrap(),
        vec![]
    );
}

#[test]
fn a_listing_that_never_ends_is_an_error_and_not_a_poll_that_never_returns() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    // A Forge, or a proxy in front of one, that ignores the page and always answers with the same issue.
    let endless = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"number": 1, "title": "again", "body": "", "description": "", "state": "open", "labels": [], "iid": 1, "confidential": false}]),
    });
    assert!(matches!(
        Gitlab::new(endless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

#[test]
fn gitlab_merge_request_files_collects_new_and_old_paths() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let stub = Stub::start(|_, req| {
        assert_eq!(
            req.path,
            "/api/v4/projects/acme%2Fwidgets/merge_requests/3/changes"
        );
        Reply {
            status: 200,
            body: json!({
                "changes": [
                    {"new_path": "src/new.rs", "old_path": "src/old.rs"},
                    {"new_path": ".gitlab-ci.yml", "old_path": ".gitlab-ci.yml"}
                ]
            }),
        }
    });
    assert_eq!(
        Gitlab::new(stub.url(), "secret")
            .merge_request_files(&repo, 3)
            .unwrap(),
        vec!["src/new.rs", "src/old.rs", ".gitlab-ci.yml"]
    );
    let overflow_stub = Stub::start(|_, _| Reply {
        status: 200,
        body: json!({"overflow": true, "changes": []}),
    });
    assert!(matches!(
        Gitlab::new(overflow_stub.url(), "secret").merge_request_files(&repo, 3),
        Err(Error::Bad(_))
    ));

    let tree_stub = Stub::start(|_, req| {
        if req.path.ends_with("/branches/missing") {
            Reply {
                status: 404,
                body: json!({"message": "404 Branch Not Found"}),
            }
        } else if req.path.contains("/repository/tree?") {
            assert!(req.path.contains(&format!("ref={}", "a".repeat(40))));
            Reply {
                status: 200,
                body: json!([]),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "a".repeat(40)}}),
            }
        }
    });
    let gl = Gitlab::new(tree_stub.url(), "secret");
    assert_eq!(
        gl.branch_head_tree(&repo, "ji/feat/15").unwrap().as_deref(),
        Some("4b825dc642cb6eb9a060e54bf8d69288fbee4904")
    );
    assert_eq!(gl.branch_head_tree(&repo, "missing").unwrap(), None);

    let no_tree_stub = Stub::start(|_, req| {
        if req.path.contains("/repository/tree?") {
            Reply {
                status: 200,
                body: json!({"truncated": true}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "a".repeat(40)}}),
            }
        }
    });
    assert!(matches!(
        Gitlab::new(no_tree_stub.url(), "secret").branch_head_tree(&repo, "main"),
        Err(Error::Bad(_))
    ));
}

fn widgets() -> Repo {
    Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    }
}

#[test]
fn gitlab_reconstructs_root_trees_in_git_order_for_both_object_formats() {
    // The blob a.c precedes the directory a/ even though "a" sorts before "a.c".
    for (width, expected) in [
        (40, "16b94d4decc5f08bf3910e25408fbe4f129969e5"),
        (
            64,
            "ba876292403151f2284af70e17c720b539e122d6c69ee6b9d0797c03d9626a96",
        ),
    ] {
        let stub = Stub::start(move |_, req| {
            let body = if req.path.ends_with("/branches/main") {
                json!({"commit": {"id": "a".repeat(width)}})
            } else if req.path.ends_with("&page=1") {
                json!([{"path": "a", "mode": "040000", "type": "tree", "id": "2".repeat(width)}])
            } else if req.path.ends_with("&page=2") {
                json!([{"path": "a.c", "mode": "100644", "type": "blob", "id": "1".repeat(width)}])
            } else {
                json!([])
            };
            Reply { status: 200, body }
        });
        let forge = Gitlab::new(stub.url(), "secret");
        assert_eq!(
            forge
                .branch_head_tree(&widgets(), "main")
                .unwrap()
                .as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn gitlab_rejects_ambiguous_root_tree_entries() {
    for (path, width, duplicate, reason) in [
        ("dir/file", 40, false, "lossless Git path"),
        ("file", 40, true, "duplicate GitLab tree entry"),
        ("file", 64, false, "different object formats"),
    ] {
        let stub = Stub::start(move |_, req| {
            let body = if req.path.ends_with("/branches/main") {
                json!({"commit": {"id": "a".repeat(40)}})
            } else if req.path.ends_with("&page=1") || duplicate {
                json!([{"path": path, "mode": "100755", "type": "blob", "id": "b".repeat(width)}])
            } else {
                json!([])
            };
            Reply { status: 200, body }
        });
        assert!(matches!(
            Gitlab::new(stub.url(), "secret").branch_revision(&widgets(), "main"),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
}

#[test]
fn gitlab_rejects_a_file_from_another_commit_and_malformed_changes() {
    let stub = Stub::start(|_, req| {
        let body = if req.path.contains("/repository/files/") {
            json!({"commit_id": "b".repeat(40), "encoding": "base64", "content": "YQ=="})
        } else if req.path.ends_with("/changes") {
            json!({"changes": null})
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = widgets();
    assert!(matches!(
        forge.read_file_at(&repo, &"a".repeat(40), "README"),
        Err(Error::Bad(message)) if message.contains("different commit")
    ));
    assert!(matches!(
        forge.merge_request_files(&repo, 11),
        Err(Error::Bad(message)) if message.contains("changes array")
    ));
    assert!(matches!(
        forge.merged_source_head(&repo, 11),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn gitlab_requires_project_ids_only_for_matching_branches_and_bounds_the_search() {
    let stub = Stub::start(|model, request| {
        let body = match model.next {
            1 => json!([{"source_branch": "topic", "target_project_id": 0}]),
            2 => {
                json!([{"source_branch": "topic", "target_project_id": 1, "source_project_id": "1"}])
            }
            _ => {
                model.next_comment_id += 1;
                let page = model.next_comment_id;
                if page > jidoka_forge::MAX_PAGES as u64
                    || request
                        .path
                        .rsplit_once("&page=")
                        .and_then(|(_, n)| n.parse().ok())
                        != Some(page)
                {
                    return missing();
                }
                json!([{"source_branch": "other"}])
            }
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    for (case, reason) in [
        (1, "target Project id"),
        (2, "source Project id"),
        (3, "page limit"),
    ] {
        stub.model().next = case;
        assert!(matches!(
            forge.find_merge_request(&widgets(), "topic"),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
    assert_eq!(stub.model().next_comment_id, jidoka_forge::MAX_PAGES as u64);
}

#[test]
fn gitlab_rejects_unknown_merge_and_squash_rules() {
    for (method, squash, reason) in [
        ("custom", "never", "merge method"),
        ("merge", "custom", "squash option"),
        ("merge", "never", "pipeline requirement"),
    ] {
        let stub = Stub::start(move |_, _| Reply {
            status: 200,
            body: json!({"default_branch": "main", "merge_method": method, "squash_option": squash}),
        });
        assert!(matches!(
            Gitlab::new(stub.url(), "secret").repo_rules(&widgets()),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
}

#[test]
fn gitlab_requires_a_bound_head_and_confirmation_of_the_exact_merge() {
    let stub = Stub::start(|model, req| {
        if req.method == "GET" {
            return Reply {
                status: 200,
                body: json!({"sha": "live", "detailed_merge_status": "mergeable"}),
            };
        }
        model.reject = true;
        match model.next {
            1 => Reply {
                status: 422,
                body: json!({}),
            },
            2 => Reply {
                status: 200,
                body: json!({"state": "merged", "sha": "other"}),
            },
            _ => Reply {
                status: 200,
                body: json!({"state": "opened", "sha": "live"}),
            },
        }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = widgets();
    assert!(matches!(
        forge.merge(&repo, 11, "", MergeMethod::Squash),
        Err(Error::Conflict(message)) if message.contains("requires an expected source head")
    ));
    assert!(matches!(
        forge.merge(&repo, 11, "live", MergeMethod::Merge),
        Err(Error::Bad(message)) if message.contains("will not squash")
    ));
    assert!(matches!(
        forge.merge_if(&repo, 11, "live", MergeMethod::Squash, &mut || Err(Error::Conflict("cancelled".into()))),
        Err(Error::Conflict(message)) if message == "cancelled"
    ));
    assert!(!stub.model().reject);
    for (case, reason) in [(1, "HTTP 422"), (2, "different source")] {
        stub.model().next = case;
        assert!(matches!(
            forge.merge(&repo, 11, "live", MergeMethod::Squash),
            Err(Error::Conflict(message)) if message.contains(reason)
        ));
    }
    stub.model().next = 3;
    assert!(matches!(
        forge.merge(&repo, 11, "live", MergeMethod::Squash),
        Err(Error::Bad(message)) if message.contains("not confirmed")
    ));
}

#[test]
fn gitlab_distinguishes_open_legacy_notes_from_unknown_resolution() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == format!("{PROJECT}/10") {
            json!({"iid": 10, "confidential": false})
        } else if req.path.ends_with("&page=1") {
            let mut item = json!({"id": "thread", "notes": [{
                "id": 1, "type": null, "system": false, "confidential": false,
                "author": {"id": 17, "username": "writer"}, "body": "open",
                "resolvable": true, "resolved": false
            }]});
            match model.next {
                1 => item["notes"][0]["resolvable"] = json!(false),
                2 => item["notes"][0]["resolved"] = Value::Null,
                3 => item["resolvable"] = json!("true"),
                4 => item["resolvable"] = json!(true),
                _ => {}
            }
            json!([item])
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    for case in 0..=1 {
        stub.model().next = case;
        let threads = forge.input_threads(&widgets(), 10, None).unwrap();
        assert!(!threads[0].resolved);
    }
    for case in 2..=4 {
        stub.model().next = case;
        assert!(matches!(
            forge.input_threads(&widgets(), 10, None),
            Err(Error::Bad(message)) if message.contains("resolution unavailable")
        ));
    }
}

#[test]
fn gitlab_tree_keeps_private_entry_data_out_of_errors() {
    const PRIVATE: &str = "private-tree-entry-sentinel";
    let stub = Stub::start(|model, req| {
        if req.path.contains("/repository/tree?") {
            Reply {
                status: if model.reject { 422 } else { 200 },
                body: json!([{"path": PRIVATE, "mode": PRIVATE, "type": "blob", "id": "d".repeat(40)}]),
            }
        } else {
            assert!(req.path.ends_with("/repository/branches/main"));
            Reply {
                status: 200,
                body: json!({"commit": {"id": "a".repeat(40)}}),
            }
        }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        forge.branch_revision(&repo, "main"),
        Err(Error::Bad(message)) if message.contains("GitLab repository tree")
            && message.contains("mode") && !message.contains(PRIVATE)
    ));
    stub.model().reject = true;
    assert!(matches!(
        forge.branch_revision(&repo, "main"),
        Err(Error::Bad(message)) if message.contains("HTTP 422") && !message.contains(PRIVATE)
    ));
}

#[test]
fn gitlab_uses_the_merge_base_and_full_tree_paths_even_for_a_stale_head() {
    let stub = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let common = "c".repeat(40);
        let body = if req.path.contains("/merge_base?") {
            let query = percent_decode(&req.path);
            assert!(query.ends_with(&format!("refs[]={base}&refs[]={head}")));
            json!({"id": common})
        } else if req.path.contains("/tree?") && req.path.ends_with("&page=1") {
            assert!(!req.path.contains(&format!("ref={base}")));
            let old = req.path.contains(&format!("ref={common}"));
            json!([{"path": if old {"old"} else {"new"}, "mode": "100644", "type": "blob", "id": "d".repeat(40)}])
        } else if model.reject {
            return missing();
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let files = forge
        .compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40))
        .unwrap();
    assert!(!files.up_to_date);
    let paths = files.paths.unwrap();
    assert!(paths.contains(&"old".to_owned()));
    assert!(paths.contains(&"new".to_owned()));
    stub.model().reject = true;
    let incomplete = forge
        .compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40))
        .unwrap();
    assert!(!incomplete.up_to_date);
    assert_eq!(incomplete.paths, None);
}

#[test]
fn gitlab_native_history_and_squash_policy_are_independent() {
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    for (merge_method, native_method, require_up_to_date) in [
        ("merge", MergeMethod::Merge, false),
        ("rebase_merge", MergeMethod::Merge, true),
        ("ff", MergeMethod::FastForward, true),
    ] {
        for (squash_option, expected) in [
            ("never", [native_method].as_slice()),
            ("always", [MergeMethod::Squash].as_slice()),
            (
                "default_on",
                [native_method, MergeMethod::Squash].as_slice(),
            ),
            (
                "default_off",
                [native_method, MergeMethod::Squash].as_slice(),
            ),
        ] {
            let must_squash = squash_option == "always";
            let stub = Stub::start(move |_, req| {
                let body = match (req.method.as_str(), req.path.as_str()) {
                    ("GET", "/api/v4/projects/acme%2Fwidgets") => json!({
                        "default_branch": "main",
                        "merge_method": merge_method,
                        "squash_option": squash_option,
                        "only_allow_merge_if_pipeline_succeeds": false,
                    }),
                    ("GET", "/api/v4/projects/acme%2Fwidgets/push_rule") => Value::Null,
                    ("GET", "/api/v4/projects/acme%2Fwidgets/merge_requests/11") => json!({
                        "sha": "live",
                        "detailed_merge_status": "mergeable",
                        "squash_on_merge": must_squash,
                    }),
                    ("PUT", "/api/v4/projects/acme%2Fwidgets/merge_requests/11/merge") => {
                        assert_eq!(
                            req.body,
                            json!({"sha": "live", "squash": must_squash, "auto_merge": false})
                        );
                        json!({"sha": "live", "state": "merged"})
                    }
                    _ => return missing(),
                };
                Reply { status: 200, body }
            });
            let forge = Gitlab::new(stub.url(), "secret");
            let rules = forge.repo_rules(&repo).unwrap();
            assert_eq!(rules.allowed_merge_methods.as_slice(), expected);
            assert_eq!(rules.require_up_to_date, require_up_to_date);
            if must_squash {
                assert!(matches!(
                    forge.merge(&repo, 11, "live", native_method),
                    Err(Error::Bad(message)) if message.contains("will not squash")
                ));
            }
            forge.merge(&repo, 11, "live", expected[0]).unwrap();
        }
    }
}

#[test]
fn gitlab_distinguishes_disabled_unsigned_rule_from_unavailable_push_rules() {
    let stub = Stub::start(|model, req| {
        let body = match req.path.as_str() {
            "/api/v4/projects/acme%2Fwidgets" => {
                json!({"default_branch": "main", "merge_method": "ff",
                "squash_option": "never", "only_allow_merge_if_pipeline_succeeds": true})
            }
            "/api/v4/projects/acme%2Fwidgets/push_rule" => match model.next {
                0 => json!({"reject_unsigned_commits": null}),
                1 => json!({"reject_unsigned_commits": true}),
                2 => return missing(),
                3 => json!({"id": 3}),
                _ => json!(null),
            },
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    let rules = forge.repo_rules(&repo).unwrap();
    assert!(rules.require_up_to_date);
    assert!(!rules.require_signed_commits);
    assert_eq!(rules.required_checks, ["pipeline"]);
    assert_eq!(rules.allowed_merge_methods, [MergeMethod::FastForward]);
    stub.model().next = 1;
    let signed = forge.repo_rules(&repo).unwrap();
    assert!(signed.require_signed_commits);
    assert_eq!(signed.allowed_merge_methods, [] as [MergeMethod; 0]);
    for state in [2, 3] {
        stub.model().next = state;
        assert!(matches!(forge.repo_rules(&repo), Err(Error::Bad(_))));
    }
    assert_eq!(forge.default_branch(&repo).unwrap(), "main");
    stub.model().next = 4;
    assert!(!forge.repo_rules(&repo).unwrap().require_signed_commits);
}

#[test]
fn gitlab_discussion_replies_or_edits_cannot_fake_resolution() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == format!("{PROJECT}/10") {
            json!({"iid": 10, "title": "Public issue", "confidential": false})
        } else if req.path.contains("/discussions?") && req.path.ends_with("&page=1") {
            let (kind, root_id, reply_id) = if req.path.contains("/merge_requests/") {
                ("DiffNote", 1, 2)
            } else {
                ("DiscussionNote", 3, 4)
            };
            let root_resolved_at = "2026-04-15T10:12:30.124Z";
            let root_resolver = json!({"id": 23, "username": "resolver"});
            let (reply_created, reply_resolved_at) = match model.next {
                4 => ("2026-04-15T10:12:30.126Z", "2026-04-15T10:12:30.125Z"),
                5 => (root_resolved_at, root_resolved_at),
                6 => ("2026-04-15T10:12:30.123+01:60", root_resolved_at),
                7 => ("2026-04-15T10:12:30.123", root_resolved_at),
                9 => ("2026-04-15X10:12:30.123Z", root_resolved_at),
                10 => ("2026-04-15T10:12:30.123-00:00", root_resolved_at),
                11 => ("2026-04-15T11:12:30.123+01:00", root_resolved_at),
                _ => ("2026-04-15T10:12:30.123Z", root_resolved_at),
            };
            let mut notes = json!([
                {"id": root_id, "type": kind, "system": false, "internal": false, "confidential": false,
                    "author": {"id": 17, "username": "writer"}, "body": "thread",
                    "created_at": "2026-04-15T10:12:30.122Z", "updated_at": root_resolved_at, "resolvable": true,
                    "resolved": model.next > 0,
                    "resolved_by": if model.next > 0 {root_resolver.clone()} else {Value::Null},
                    "resolved_at": (model.next > 0).then_some(root_resolved_at)},
                {"id": reply_id, "type": kind, "system": false, "internal": false, "confidential": false,
                    "author": {"id": 23, "username": "resolver"},
                    "body": if model.next == 12 { "edited after resolution" } else { "reply" },
                    "created_at": reply_created,
                    "updated_at": if model.next == 12 { "2026-04-15T10:12:31.001Z" } else { reply_resolved_at },
                    "resolvable": true, "resolved": model.next >= 2,
                    "resolved_by": match model.next {
                        0 | 1 => Value::Null,
                        3 => json!({"id": 24, "username": "other-resolver"}),
                        _ => root_resolver,
                    },
                    "resolved_at": (model.next >= 2).then_some(reply_resolved_at)}
            ]);
            if model.next == 8 {
                for note in notes.as_array_mut().unwrap() {
                    note.as_object_mut().unwrap().remove("resolved_at");
                }
                json!([{"id": "abc789", "individual_note": false, "notes": notes}])
            } else {
                json!([{"id": "abc789", "individual_note": false, "resolvable": true,
                    "resolved": model.next >= 2, "notes": notes}])
            }
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let open = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(forge.input_threads(&repo, 10, None).unwrap(), open[..1]);
    assert!(open[0].source.starts_with("issue:"));
    assert!(open[1].source.starts_with("code:"));
    assert_eq!(open[1].author_ids[&2], "23");
    assert!(!open[1].resolved);
    stub.model().next = 1;
    let newer_reply = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert!(!newer_reply[1].resolved);
    assert_eq!(newer_reply[1].resolved_through, None);
    stub.model().next = 2;
    let resolved = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(open[1].id, resolved[1].id);
    assert!(resolved[1].resolved);
    assert_eq!(resolved[1].resolver_id.as_deref(), Some("23"));
    assert_eq!(resolved[1].resolved_through, Some(2));
    for state in 3..=10 {
        stub.model().next = state;
        let unproven = forge.input_threads(&repo, 10, Some(11)).unwrap();
        assert!(unproven[1].resolved, "GitLab marks case {state} resolved");
        assert_eq!(unproven[1].resolved_through, None, "case {state}");
        assert_eq!(unproven[1].comments[1].body, "reply");
    }
    stub.model().next = 11;
    let offset = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(offset[1].resolved_through, Some(2));
    stub.model().next = 12;
    let edited = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(edited[1].comments[1].body, "edited after resolution");
    assert_eq!(edited[1].resolved_through, None);
}

#[test]
fn gitlab_input_excludes_private_notes_and_requires_public_note_data() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == format!("{PROJECT}/10") {
            json!({"iid": 10, "title": "Public issue", "confidential": false})
        } else if req.path.contains("/discussions?") && req.path.ends_with("&page=1") {
            let mut public = json!({"id": 1, "type": null, "system": false, "confidential": false,
                "resolvable": false, "author": {"id": 17, "username": "writer"}, "body": "visible"});
            match model.next {
                1 => {
                    public.as_object_mut().unwrap().remove("confidential");
                    public["internal"] = json!("false");
                }
                2 => {
                    public.as_object_mut().unwrap().remove("body");
                }
                3 => {
                    public["author"].as_object_mut().unwrap().remove("id");
                }
                5 => {
                    public.as_object_mut().unwrap().remove("system");
                }
                6 => public["body"] = Value::Null,
                7 => public["body"] = json!({"private": "malformed note"}),
                _ => {}
            }
            let private = json!({"id": 2, "type": "DiscussionNote", "system": false,
                "internal": true, "confidential": true, "resolvable": true, "resolved": true,
                "author": {"id": 23, "username": "resolver"}, "body": null,
                "created_at": "2026-04-15T10:12:30.122Z", "resolved_at": "2026-04-15T10:12:30.124Z",
                "resolved_by": {"id": 23, "username": "resolver"}});
            let legacy = json!({"id": 3, "type": null, "system": false, "confidential": true,
                "resolvable": false, "author": {"id": 24, "username": "author"}});
            // Modern GitLab copies the root's visibility to replies. A mixed payload
            // still must neither disclose private notes nor close the visible Input.
            let mut mixed_public = private.clone();
            mixed_public["id"] = json!(4);
            mixed_public["internal"] = json!(false);
            mixed_public["confidential"] = json!(false);
            mixed_public["body"] = json!("visible reply");
            mixed_public["created_at"] = json!("2026-04-15T10:12:30.123Z");
            let system = json!({"id": 5, "type": null, "system": true, "resolvable": false,
                "internal": false, "confidential": false, "body": {"private": "system payload"},
                "author": {"id": 17, "username": "writer"}});
            let mut private_only = private.clone();
            private_only["id"] = json!(6);
            let public_notes = if model.next == 4 {
                json!([])
            } else {
                json!([public])
            };
            json!([
                {"id": "private", "individual_note": false, "resolvable": true,
                    "resolved": true, "notes": [private_only]},
                {"id": "legacy", "individual_note": true, "notes": [legacy]},
                {"id": "mixed", "individual_note": false, "resolvable": true,
                    "resolved": true, "notes": [private, mixed_public]},
                {"id": "system", "individual_note": true, "resolvable": false, "notes": [system]},
                {"id": "public", "individual_note": true, "resolvable": false, "notes": public_notes}
            ])
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let observed = forge.input_threads(&repo, 10, None).unwrap();
    assert_eq!(observed.len(), 2);
    assert_eq!(observed[0].comments.len(), 1);
    assert_eq!(observed[0].comments[0].body, "visible reply");
    assert_eq!(observed[0].resolver_id, None);
    assert_eq!(observed[0].resolved_through, None);
    assert_eq!(observed[1].comments.len(), 1);
    assert_eq!(observed[1].comments[0].body, "visible");
    for state in [1, 3, 4, 5] {
        stub.model().next = state;
        assert!(matches!(
            forge.input_threads(&repo, 10, None),
            Err(Error::Bad(_))
        ));
    }
    for state in [2, 6, 7] {
        stub.model().next = state;
        assert!(matches!(
            forge.input_threads(&repo, 10, None),
            Err(Error::Bad(why)) if why == "expected nonempty text at /body"
        ));
    }
}

#[test]
fn gitlab_rejects_repeated_note_ids_across_the_input_snapshot() {
    let stub = Stub::start(|model, req| {
        let body = if req.path == format!("{PROJECT}/10") {
            json!({"iid": 10, "title": "Public issue", "confidential": false})
        } else if req.path.contains("/issues/10/discussions?") && req.path.ends_with("&page=1") {
            let note = json!({"id": 1, "type": null, "system": false, "internal": false,
                "resolvable": false, "author": {"id": 17, "username": "writer"}, "body": "visible"});
            let notes = if model.next == 1 {
                let mut private = note.clone();
                private["internal"] = json!(true);
                private["body"] = json!("private copy");
                vec![note, private]
            } else {
                vec![note]
            };
            json!([{"id": "issue-thread", "notes": notes}])
        } else if req.path.contains("/merge_requests/11/discussions?")
            && req.path.ends_with("&page=1")
        {
            let note = json!({"id": if model.next <= 1 { 2 } else { 1 }, "type": null,
                "system": model.next == 3, "internal": false, "resolvable": false,
                "author": {"id": 17, "username": "writer"}, "body": "another copy"});
            json!([{"id": "mr-thread", "notes": [note]}])
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(threads[0].comments[0].id, 1);
    assert_eq!(threads[1].comments[0].id, 2);
    for state in 1..=3 {
        stub.model().next = state;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(message)) if message == "duplicate GitLab note id"
        ));
    }
}

fn native_merge_status(case: u64) -> &'static str {
    match case {
        0 => "not_approved",
        1 | 13 => "discussions_not_resolved",
        2 => "requested_changes",
        3 => "approvals_syncing",
        4 => "unchecked",
        5 => "ci_must_pass",
        6 => "ci_still_running",
        7 => "need_rebase",
        10 | 11 | 14 | 15 => "conflict",
        12 => "merge_conflict",
        _ => "mergeable",
    }
}

fn answer_native_gate_fixture(model: &mut Model, req: &Request) -> Reply {
    let body = if req.path.ends_with("/merge_requests/11") {
        let pipeline_status = match model.next {
            1 | 14 => "manual",
            5 | 13 | 15 => "failed",
            6 => "running",
            _ => "success",
        };
        let mut mr = json!({
            "sha": if model.next == 11 { "different" } else { "live" },
            "merge_status": "can_be_merged",
            "head_pipeline": {"sha": "live", "status": pipeline_status}
        });
        if model.next != 8 {
            mr["detailed_merge_status"] = json!(native_merge_status(model.next));
        }
        mr
    } else if req.method == "GET" && req.path.contains("/statuses?") {
        model.reject = true;
        return Reply {
            status: 503,
            body: json!({"message": "commit statuses unavailable"}),
        };
    } else if req.method == "PUT" && req.path.ends_with("/merge_requests/11/merge") {
        if model.next != 9 {
            model.reject = true;
            return missing();
        }
        assert_eq!(req.body["sha"], "live");
        assert_eq!(req.body["squash"], true);
        model.next_comment_id += 1;
        json!({"sha": "live", "state": "merged"})
    } else {
        return missing();
    };
    Reply { status: 200, body }
}

#[test]
fn gitlab_observes_ci_under_native_holds_without_allowing_merge_writes() {
    let stub = Stub::start(answer_native_gate_fixture);
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    for (state, reason) in [
        (3, "approvals_syncing"),
        (4, "unchecked"),
        (8, "detailed_merge_status"),
        (12, "merge_conflict"),
    ] {
        stub.model().next = state;
        assert!(matches!(
            forge.merge_request_check_runs(&repo, 11, "live", "base"),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
        assert!(matches!(
            forge.merge(&repo, 11, "live", MergeMethod::Squash),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
    for (state, reason, conclusion) in [
        (0, "not_approved", CheckConclusion::Pass),
        (
            1,
            "discussions_not_resolved",
            CheckConclusion::ActionRequired,
        ),
        (2, "requested_changes", CheckConclusion::Pass),
        (5, "ci_must_pass", CheckConclusion::Fail),
        (6, "ci_still_running", CheckConclusion::Pending),
        (7, "need_rebase", CheckConclusion::Pass),
        (13, "discussions_not_resolved", CheckConclusion::Fail),
    ] {
        stub.model().next = state;
        let checks = forge
            .merge_request_check_runs(&repo, 11, "live", "base")
            .unwrap();
        assert_eq!(checks[0].name, "pipeline");
        assert_eq!(checks[0].conclusion, conclusion);
        assert!(matches!(
            forge.merge(&repo, 11, "live", MergeMethod::Squash),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
    stub.model().next = 10;
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 11, "live", "base"),
        Err(Error::Conflict(message)) if message.contains("acme/widgets!11")
            && message.contains("live") && message.contains("merge conflict")
    ));
    stub.model().next = 11;
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 11, "live", "base"),
        Err(Error::Conflict(message)) if message.contains("head changed")
    ));
    stub.model().next = 9;
    let checks = forge
        .merge_request_check_runs(&repo, 11, "live", "base")
        .unwrap();
    assert_eq!(checks[0].conclusion, CheckConclusion::Pass);
    assert!(matches!(
        forge.merge_if(&repo, 11, "live", MergeMethod::Squash, &mut || {
            Err(Error::Pending("an Input arrived during preflight".to_owned()))
        }),
        Err(Error::Pending(reason)) if reason.contains("Input arrived")
    ));
    assert_eq!(stub.model().next_comment_id, 0);
    forge.merge(&repo, 11, "live", MergeMethod::Squash).unwrap();
    assert_eq!(stub.model().next_comment_id, 1);
    assert!(
        !stub.model().reject,
        "MR observation must not GET commit statuses"
    );
    assert!(matches!(
        forge.check_runs(&repo, "live"),
        Err(Error::Unreachable(_))
    ));
    assert!(stub.model().reject);
}

#[test]
fn gitlab_observes_conflict_with_manual_or_failed_ci_without_allowing_merge_writes() {
    let stub = Stub::start(answer_native_gate_fixture);
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    for (state, conclusion) in [
        (14, CheckConclusion::ActionRequired),
        (15, CheckConclusion::Fail),
    ] {
        stub.model().next = state;
        let observed = forge.observe_merge_request_checks(&repo, 11, "live", "base");
        assert!(matches!(
            observed.conflict.as_deref(),
            Some(message) if message.contains("acme/widgets!11")
                && message.contains("live") && message.contains("merge conflict")
        ));
        assert_eq!(
            observed.runs.unwrap(),
            [CheckRun {
                name: "pipeline".to_owned(),
                conclusion,
                completed_at_ms: 0,
            }]
        );
        assert!(matches!(
            forge.merge(&repo, 11, "live", MergeMethod::Squash),
            Err(Error::Bad(message)) if message.contains("blocked: conflict")
        ));
    }
    assert!(
        !stub.model().reject,
        "unexpected merge write or commit status read"
    );
}

fn merged_source_request(case: u64, head: &str, base: &str, result: &str) -> Value {
    let mut mr = json!({"state": "merged", "merge_commit_sha": result,
        "squash_commit_sha": null, "diff_refs": {"head_sha": head}});
    match case {
        1 => mr["state"] = json!("opened"),
        2 => mr["squash_commit_sha"] = json!(base),
        3 => mr["merge_commit_sha"] = Value::Null,
        4 => mr["diff_refs"] = Value::Null,
        5 => mr["merge_commit_sha"] = json!(head),
        8 => mr["merge_commit_sha"] = json!("../main"),
        _ => {}
    }
    mr
}

#[test]
fn gitlab_confirms_only_an_unsquashed_source_proven_by_the_merge_parents() {
    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "2222222222222222222222222222222222222222";
    const RESULT: &str = "3333333333333333333333333333333333333333";
    let stub = Stub::start(|model, req| {
        let body = if req.path.ends_with("/merge_requests/11") {
            merged_source_request(model.next, HEAD, BASE, RESULT)
        } else if req.path.ends_with(&format!("/repository/commits/{RESULT}")) {
            match model.next {
                6 => json!({"parent_ids": [HEAD, BASE]}),
                7 => json!({"parent_ids": [HEAD]}),
                9 => json!({}),
                10 => return missing(),
                _ => json!({"parent_ids": [BASE, HEAD]}),
            }
        } else if req.path.ends_with(&format!("/repository/commits/{HEAD}")) {
            json!({"parent_ids": [BASE, HEAD]})
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        forge.merged_source_head(&repo, 11).unwrap().as_deref(),
        Some(HEAD)
    );
    for case in 1..=7 {
        stub.model().next = case;
        assert_eq!(
            forge.merged_source_head(&repo, 11).unwrap(),
            None,
            "case {case}"
        );
    }
    for case in [8, 9] {
        stub.model().next = case;
        assert!(matches!(
            forge.merged_source_head(&repo, 11),
            Err(Error::Bad(_))
        ));
    }
    stub.model().next = 10;
    assert!(matches!(
        forge.merged_source_head(&repo, 11),
        Err(Error::NotFound(_))
    ));
}

fn merged_result_request(case: u64, head: &str, result: &str) -> Value {
    let (merge_status, pipeline_status) = match case {
        1 => ("discussions_not_resolved", "failed"),
        10 => ("discussions_not_resolved", "success"),
        14..=16 => ("conflict", "failed"),
        _ => ("mergeable", "success"),
    };
    let pipeline = match case {
        9 => json!(null),
        10 => json!({"status": pipeline_status}),
        11 => json!({"sha": "../main", "status": pipeline_status}),
        _ => json!({"sha": result, "status": pipeline_status}),
    };
    json!({"sha": head, "detailed_merge_status": merge_status, "head_pipeline": pipeline})
}

#[test]
fn gitlab_merged_result_pipeline_must_match_the_observed_base_and_head() {
    const HEAD: &str = "1111111111111111111111111111111111111111";
    const BASE: &str = "2222222222222222222222222222222222222222";
    const RESULT: &str = "3333333333333333333333333333333333333333";
    const OTHER: &str = "4444444444444444444444444444444444444444";

    let stub = Stub::start(|model, req| {
        let body = if req.path.ends_with("/merge_requests/11") {
            merged_result_request(model.next, HEAD, RESULT)
        } else if req.path.contains("/statuses?") {
            assert!(req.path.contains(&format!("/commits/{HEAD}/statuses?")));
            if req.path.ends_with("&page=1") {
                json!([{"id": 9, "name": "pipeline", "status": "success"},
                    {"id": 10, "name": "lint", "status": "success"}])
            } else {
                json!([])
            }
        } else if req.path.ends_with(&format!("/repository/commits/{RESULT}")) {
            match model.next {
                2 | 15 => json!({"id": RESULT, "parent_ids": [OTHER, HEAD]}),
                3 => json!({"id": RESULT, "parent_ids": [HEAD, BASE]}),
                4 => json!({"id": RESULT, "parent_ids": [BASE, HEAD, OTHER]}),
                5 => json!({"id": OTHER, "parent_ids": [BASE, HEAD]}),
                6 => return missing(),
                7 => json!({"id": RESULT}),
                8 => json!({"id": RESULT, "parent_ids": [BASE, false]}),
                12 => json!({"parent_ids": [BASE, HEAD]}),
                13 | 16 => {
                    return Reply {
                        status: 500,
                        body: json!({"message": "unavailable"}),
                    };
                }
                _ => json!({"id": RESULT, "parent_ids": [BASE, HEAD]}),
            }
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Gitlab::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    let statuses = forge.check_runs(&repo, HEAD).unwrap();
    assert_eq!(
        statuses,
        [
            CheckRun {
                name: "pipeline".to_owned(),
                conclusion: CheckConclusion::Pass,
                completed_at_ms: 9,
            },
            CheckRun {
                name: "lint".to_owned(),
                conclusion: CheckConclusion::Pass,
                completed_at_ms: 10,
            },
        ]
    );
    for (state, conclusion) in [(0, CheckConclusion::Pass), (1, CheckConclusion::Fail)] {
        stub.model().next = state;
        let checks = forge
            .merge_request_check_runs(&repo, 11, HEAD, BASE)
            .unwrap();
        assert_eq!(
            checks,
            [CheckRun {
                name: "pipeline".to_owned(),
                conclusion,
                completed_at_ms: 0,
            }]
        );
    }
    for state in [2, 3, 4, 5, 6, 9] {
        stub.model().next = state;
        let checks = forge
            .merge_request_check_runs(&repo, 11, HEAD, BASE)
            .unwrap();
        assert!(checks.is_empty(), "case {state}");
    }
    for state in [7, 8, 10, 11, 12] {
        stub.model().next = state;
        assert!(
            matches!(
                forge.merge_request_check_runs(&repo, 11, HEAD, BASE),
                Err(Error::Bad(_))
            ),
            "case {state}"
        );
    }
    stub.model().next = 13;
    assert!(matches!(
        forge.merge_request_check_runs(&repo, 11, HEAD, BASE),
        Err(Error::Unreachable(_))
    ));
    assert_bound_pipeline_survives_conflict(&stub, &forge, &repo, HEAD, BASE);
}

fn assert_bound_pipeline_survives_conflict(
    stub: &Stub,
    forge: &Gitlab,
    repo: &Repo,
    head: &str,
    base: &str,
) {
    for state in 14..=16 {
        stub.model().next = state;
        let observed = forge.observe_merge_request_checks(repo, 11, head, base);
        assert!(observed.conflict.is_some(), "case {state}");
        match state {
            14 => assert_eq!(
                observed.runs.unwrap(),
                [CheckRun {
                    name: "pipeline".to_owned(),
                    conclusion: CheckConclusion::Fail,
                    completed_at_ms: 0,
                }]
            ),
            15 => assert_eq!(observed.runs.unwrap(), Vec::<CheckRun>::new()),
            _ => assert!(matches!(observed.runs, Err(Error::Unreachable(_)))),
        }
    }
}
