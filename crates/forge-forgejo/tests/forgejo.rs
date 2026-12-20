//! The Forgejo adapter against a stand-in of Forgejo's (and Gitea's) API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{Error, Forge, MergeRequestState, Repo};
use jidoka_forge_conformance::{
    Model, ModelIssue, ModelMergeRequest, Reply, Request, Stub, conformance, file_reply,
};
use jidoka_forge_forgejo::Forgejo;
use serde_json::{Value, json};

const REPO: &str = "/api/v1/repos/acme/widgets/issues";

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
    if let Some(file) = path.strip_prefix("/api/v1/repos/acme/widgets/contents/") {
        return Some(file_reply(model, file));
    }
    if path == "/api/v1/repos/acme/widgets/labels" {
        return Some(labels(model, request, query));
    }
    if request.method == "GET" && path == "/api/v1/repos/acme/widgets" {
        return Some(Reply {
            status: 200,
            body: json!({
                "default_branch": "main",
                "allow_merge_commits": true,
                "allow_squash_merge": true,
                "allow_rebase": true,
                "allow_fast_forward_only_merge": true,
            }),
        });
    }
    if request.method == "GET" && path.starts_with("/api/v1/repos/acme/widgets/branch_protections/")
    {
        return Some(Reply {
            status: 200,
            body: json!({"status_check_contexts": model.required_checks, "require_signed_commits": false}),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/v1/repos/acme/widgets/commits/")
        && let Some(sha) = rest.strip_suffix("/statuses")
    {
        let list: Vec<Value> = model
            .checks
            .get(sha)
            .into_iter()
            .flatten()
            .enumerate()
            .map(|(i, (name, st))| json!({"id": i + 1, "context": name, "status": st}))
            .collect();
        return Some(Reply {
            status: 200,
            body: Value::Array(list),
        });
    }
    if let Some(cid) = path.strip_prefix("/api/v1/repos/acme/widgets/issues/comments/")
        && request.method == "PATCH"
    {
        let id: u64 = cid.parse().ok()?;
        model.update_mr_comment(id, request.body["body"].as_str().unwrap_or_default());
        return Some(Reply {
            status: 200,
            body: json!({"id": id}),
        });
    }
    if let Some(rest) = path.strip_prefix("/api/v1/repos/acme/widgets/pulls") {
        return Some(handle_pulls(model, request, rest));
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

fn handle_pulls(model: &mut Model, request: &Request, rest: &str) -> Reply {
    match (request.method.as_str(), rest) {
        ("POST", "") => {
            let title = request.body["title"].as_str().unwrap().to_owned();
            let draft = title.starts_with("WIP:") || title.starts_with("Draft:");
            let num = model.add_mr(ModelMergeRequest {
                number: 0,
                title,
                body: request.body["body"].as_str().unwrap_or_default().to_owned(),
                head_branch: request.body["head"].as_str().unwrap().to_owned(),
                base_branch: request.body["base"].as_str().unwrap().to_owned(),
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
            let list: Vec<Value> = model
                .merge_requests
                .values()
                .filter(|m| m.state == MergeRequestState::Open)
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
                ("PATCH", "") => {
                    model.ready_mr(num);
                    model
                        .merge_requests
                        .get(&num)
                        .map_or_else(missing, |m| Reply {
                            status: 200,
                            body: mr_json(m),
                        })
                }
                ("POST", "/merge") => {
                    let Some(mr) = model.merge_requests.get_mut(&num) else {
                        return missing();
                    };
                    if request.body["head_commit_id"].as_str() != Some(mr.head_sha.as_str()) {
                        return Reply {
                            status: 409,
                            body: json!({"message": "head mismatch"}),
                        };
                    }
                    mr.state = MergeRequestState::Merged;
                    Reply {
                        status: 200,
                        body: json!({}),
                    }
                }
                _ => missing(),
            }
        }
    }
}

fn api(model: &mut Model, request: &Request) -> Reply {
    if model.reject
        || request.headers.get("authorization").map(String::as_str) != Some("token secret")
    {
        return Reply {
            status: 401,
            body: json!({"message": "bad token"}),
        };
    }
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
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
            assert_eq!(param("type").as_deref(), Some("issues"));
            // As Forgejo does, a page is never longer than 50, whatever limit was asked.
            let limit = param("limit").unwrap().parse::<usize>().unwrap().min(50);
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
                    // As Forgejo does: a name the repository does not have is dropped, with no error.
                    let known = model.known_labels.clone();
                    issue.labels = request.body["labels"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|name| name.as_str().unwrap().to_owned())
                        .filter(|name| known.contains(name))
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
fn forgejo_conforms_to_the_port() {
    let stub = Stub::start(api);
    conformance(&stub, &Forgejo::new(stub.url(), "secret"));
}

#[test]
fn a_wrong_token_is_denied_and_a_closed_port_is_unreachable() {
    let stub = Stub::start(api);
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        Forgejo::new(stub.url(), "wrong").open_issues(&repo),
        Err(Error::Denied(_))
    ));
    assert!(matches!(
        Forgejo::new("http://127.0.0.1:1", "secret").open_issues(&repo),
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
        Forgejo::new(object.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let nameless = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"title": "no number"}]),
    });
    assert!(matches!(
        Forgejo::new(nameless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let untitled = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"number": 1}]),
    });
    assert!(matches!(
        Forgejo::new(untitled.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
    let broken = Stub::start(|_, _| Reply {
        status: 500,
        body: json!({}),
    });
    assert!(matches!(
        Forgejo::new(broken.url(), "secret").open_issues(&repo),
        Err(Error::Unreachable(_))
    ));
    let empty = Stub::start(|_, _| Reply {
        status: 204,
        body: Value::Null,
    });
    assert!(matches!(
        Forgejo::new(empty.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

/// The labels of the repository: listed by page, and made.
fn labels(model: &mut Model, request: &Request, query: &str) -> Reply {
    let param = |name: &str| {
        query
            .split('&')
            .find_map(|pair| pair.strip_prefix(&format!("{name}=")))
            .map(str::to_owned)
    };
    match request.method.as_str() {
        "GET" => {
            // As Forgejo does, a page is never longer than 50, whatever limit was asked.
            let limit = param("limit").unwrap().parse::<usize>().unwrap().min(50);
            let page: usize = param("page").unwrap().parse().unwrap();
            let names: Vec<Value> = model
                .known_labels
                .iter()
                .skip((page - 1) * limit)
                .take(limit)
                .map(|name| json!({"id": 1, "name": name}))
                .collect();
            Reply {
                status: 200,
                body: Value::Array(names),
            }
        }
        "POST" => {
            let name = request.body["name"].as_str().unwrap().to_owned();
            if model.known_labels.contains(&name) {
                return Reply {
                    status: 409,
                    body: json!({"message": "label already exists"}),
                };
            }
            model.known_labels.insert(name);
            assert!(
                request.body["color"]
                    .as_str()
                    .is_some_and(|color| color.starts_with('#'))
            );
            Reply {
                status: 201,
                body: json!({"id": 1}),
            }
        }
        _ => missing(),
    }
}

#[test]
fn a_redirect_is_not_followed_so_a_write_never_turns_into_a_read() {
    let repo = Repo {
        owner: "acme".into(),
        name: "old".into(),
    };
    let moved = Stub::start(|_, _| Reply {
        status: 301,
        body: Value::Null,
    });
    let forgejo = Forgejo::new(moved.url(), "secret");
    assert!(matches!(
        forgejo.comment(&repo, 1, "hi"),
        Err(Error::Bad(_))
    ));
    assert!(matches!(forgejo.close(&repo, 1), Err(Error::Bad(_))));
    assert!(matches!(forgejo.open_issues(&repo), Err(Error::Bad(_))));
}

#[test]
fn a_label_the_repository_has_is_found_on_any_page_and_not_made_again() {
    let stub = Stub::start(api);
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let forgejo = Forgejo::new(stub.url(), "secret");
    let number = {
        let mut model = stub.model();
        // Three pages of 50 labels: the one asked for is on the last, and the stand-in refuses to make a label twice.
        model.known_labels = (0..120)
            .map(|number| format!("label-{number:03}"))
            .collect();
        model.add(ModelIssue::default())
    };
    forgejo
        .set_labels(&repo, number, &["label-115".to_owned(), "fresh".to_owned()])
        .unwrap();
    let model = stub.model();
    assert_eq!(model.issues[&number].labels, ["label-115", "fresh"]);
    assert_eq!(model.known_labels.len(), 121);
}

#[test]
fn a_token_that_may_not_is_denied_whether_the_forge_says_401_or_403() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for status in [401, 403] {
        let stub = Stub::start(move |_, _| Reply {
            status,
            body: json!({}),
        });
        assert!(matches!(
            Forgejo::new(stub.url(), "secret").open_issues(&repo),
            Err(Error::Denied(_))
        ));
    }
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
        Forgejo::new(endless.url(), "secret").open_issues(&repo),
        Err(Error::Bad(_))
    ));
}

#[test]
fn a_label_listing_that_never_ends_is_an_error_too() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let endless = Stub::start(|_, _| Reply {
        status: 200,
        body: json!([{"id": 1, "name": "again"}]),
    });
    assert!(matches!(
        Forgejo::new(endless.url(), "secret").set_labels(&repo, 1, &["x".to_owned()]),
        Err(Error::Bad(_))
    ));
}

#[test]
fn forgejo_merge_request_files_lists_changed_filenames() {
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let stub = Stub::start(|_, req| {
        assert_eq!(
            req.path,
            "/api/v1/repos/acme/widgets/pulls/4/files?limit=50&page=1"
        );
        Reply {
            status: 200,
            body: json!([{
                "filename": ".forgejo/workflows/ci.yml",
                "previous_filename": "old/ci.yml"
            }]),
        }
    });
    assert_eq!(
        Forgejo::new(stub.url(), "secret")
            .merge_request_files(&repo, 4)
            .unwrap(),
        vec![".forgejo/workflows/ci.yml", "old/ci.yml"]
    );
    let cap_stub = Stub::start(|_, _| Reply {
        status: 200,
        body: serde_json::Value::Array(
            (0..50)
                .map(|i| json!({"filename": format!("f{i}.rs")}))
                .collect(),
        ),
    });
    assert!(matches!(
        Forgejo::new(cap_stub.url(), "secret").merge_request_files(&repo, 4),
        Err(Error::Bad(_))
    ));

    let tree_stub = Stub::start(|_, req| {
        if req.path.ends_with("/branches/missing") {
            Reply {
                status: 404,
                body: json!({"message": "not found"}),
            }
        } else if req.path.contains("/git/commits/") {
            Reply {
                status: 200,
                body: json!({"tree": {"sha": "tree-fj-1"}}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "c123"}}),
            }
        }
    });
    let fj = Forgejo::new(tree_stub.url(), "secret");
    assert_eq!(
        fj.branch_head_tree(&repo, "ji/feat/15").unwrap().as_deref(),
        Some("tree-fj-1")
    );
    assert_eq!(fj.branch_head_tree(&repo, "missing").unwrap(), None);
}
