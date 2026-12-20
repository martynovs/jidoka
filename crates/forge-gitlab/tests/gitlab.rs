//! The GitLab adapter against a stand-in of GitLab's API.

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
use jidoka_forge_gitlab::Gitlab;
use serde_json::{Value, json};

const PROJECT: &str = "/api/v4/projects/acme%2Fwidgets/issues";

fn issue_json(number: u64, issue: &ModelIssue) -> Value {
    json!({
        "iid": number,
        "title": issue.title,
        "description": issue.body,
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
    json!({
        "iid": mr.number,
        "title": mr.title,
        "description": mr.body,
        "source_branch": mr.head_branch,
        "target_branch": mr.base_branch,
        "sha": mr.head_sha,
        "draft": mr.draft,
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
                "only_allow_merge_if_pipeline_succeeds": !model.required_checks.is_empty(),
            }),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/v4/projects/acme%2Fwidgets/repository/commits/")
        && let Some(sha) = rest.strip_suffix("/statuses")
    {
        let list: Vec<Value> = model
            .checks
            .get(sha)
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
        assert_eq!(query, "ref=HEAD");
        return file_reply(model, file);
    }
    if let Some(reply) = handle_extra(model, request, path, query) {
        return reply;
    }
    let Some(rest) = path.strip_prefix(PROJECT) else {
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
        body: json!([{"title": "no iid"}]),
    });
    assert!(matches!(
        Gitlab::new(nameless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let untitled = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"iid": 1}]),
    });
    assert!(matches!(
        Gitlab::new(untitled.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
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
        body: json!([{"number": 1, "title": "again", "body": "", "description": "", "state": "open", "labels": [], "iid": 1}]),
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
        } else if req.path.contains("/repository/commits/") {
            Reply {
                status: 200,
                body: json!({"tree_id": "tree-gl-1"}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "c456"}}),
            }
        }
    });
    let gl = Gitlab::new(tree_stub.url(), "secret");
    assert_eq!(
        gl.branch_head_tree(&repo, "ji/feat/15").unwrap().as_deref(),
        Some("tree-gl-1")
    );
    assert_eq!(gl.branch_head_tree(&repo, "missing").unwrap(), None);

    let no_tree_stub = Stub::start(|_, req| {
        if req.path.contains("/repository/commits/") {
            Reply {
                status: 200,
                body: json!({"id": "c456"}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "c456"}}),
            }
        }
    });
    assert!(matches!(
        Gitlab::new(no_tree_stub.url(), "secret").branch_head_tree(&repo, "main"),
        Err(Error::Bad(_))
    ));
}
