//! The Forgejo adapter against a stand-in of Forgejo's (and Gitea's) API.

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
        "head": {"ref": if mr.state == MergeRequestState::Open { mr.head_branch.clone() } else { format!("refs/pull/{}/head", mr.number) },
            "label": mr.head_branch, "sha": mr.head_sha, "repo_id": if mr.from_fork { 2 } else { 1 }},
        "base": {"ref": mr.base_branch, "repo_id": 1},
    })
}

fn handle_extra(model: &mut Model, request: &Request, path: &str, query: &str) -> Option<Reply> {
    if let Some(file) = path.strip_prefix("/api/v1/repos/acme/widgets/contents/") {
        return Some(match query.strip_prefix("ref=") {
            Some(commit) => file_at_reply(model, file, commit),
            None => file_reply(model, file),
        });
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
    if request.method == "GET" && path == "/api/v1/repos/acme/widgets/branches/main" {
        return Some(Reply {
            status: 200,
            body: json!({
                "protected": true, "effective_branch_protection_name": "ma*"
            }),
        });
    }
    if request.method == "GET" && path == "/api/v1/repos/acme/widgets/branch_protections/ma%2A" {
        return Some(protection_reply(model));
    }
    if let Some(rest) = path.strip_prefix("/api/v1/repos/acme/widgets/commits/")
        && let Some(sha) = rest.strip_suffix("/statuses")
    {
        let list: Vec<Value> = model
            .checks
            .get(sha)
            .filter(|_| query.contains("page=1"))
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
        return Some(handle_pulls(model, request, rest, query));
    }
    let rest = path.strip_prefix(REPO)?;
    let number = number_of(rest)?;
    if rest.trim_start_matches(&format!("/{number}")) != "/comments" {
        return None;
    }
    match request.method.as_str() {
        "GET" => {
            let mr = model.merge_requests.get(&number)?;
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

fn protection_reply(model: &Model) -> Reply {
    Reply {
        status: 200,
        body: json!({
            "enable_status_check": !model.required_checks.is_empty(),
            "status_check_contexts": model.required_checks,
            "block_on_outdated_branch": true,
            "require_signed_commits": false,
            "required_approvals": 0,
            "block_on_rejected_reviews": false,
            "block_on_official_review_requests": false,
            "enable_merge_whitelist": false,
            "protected_file_patterns": "",
        }),
    }
}

fn handle_pulls(model: &mut Model, request: &Request, rest: &str, query: &str) -> Reply {
    match (request.method.as_str(), rest) {
        ("POST", "") => {
            let title = request.body["title"].as_str().unwrap().to_owned();
            let draft = title.starts_with("WIP:") || title.starts_with("Draft:");
            let num = model.add_mr(ModelMergeRequest {
                number: 0,
                title,
                body: request.body["body"].as_str().unwrap_or_default().to_owned(),
                head_branch: request.body["head"].as_str().unwrap().to_owned(),
                from_fork: false,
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
            let head = query
                .split('&')
                .find_map(|p| p.strip_prefix("head="))
                .map(percent_decode)
                .unwrap();
            let limit = query
                .split('&')
                .find_map(|p| p.strip_prefix("limit="))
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
                        && m.head_branch == head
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
        ("GET", "") => open_issues_reply(model, param),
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

fn open_issues_reply(model: &Model, param: impl Fn(&str) -> Option<String>) -> Reply {
    assert_eq!(param("state").as_deref(), Some("open"));
    assert_eq!(param("type").as_deref(), Some("issues"));
    let limit = param("limit").unwrap().parse::<usize>().unwrap().min(50);
    let page: usize = param("page").unwrap().parse().unwrap();
    let open = model
        .issues
        .iter()
        .filter(|(_, issue)| issue.open)
        .skip((page - 1) * limit)
        .take(limit)
        .map(|(number, issue)| issue_json(*number, issue))
        .collect();
    Reply {
        status: 200,
        body: Value::Array(open),
    }
}

#[test]
fn forgejo_conforms_to_the_port() {
    let stub = Stub::start(api);
    conformance(&stub, &Forgejo::new(stub.url(), "secret"));
}

#[test]
fn forgejo_rejects_pull_requests_as_issues_and_unpeeled_branch_trees() {
    let stub = Stub::start(|_, req| {
        let body = if req.path.ends_with("/issues/8") {
            json!({"pull_request": {}})
        } else if req.path.ends_with("/branches/main") {
            json!({"commit": {"id": "a".repeat(40)}})
        } else if req.path.contains("/git/trees/") {
            json!({"sha": "a".repeat(40)})
        } else {
            return Reply {
                status: 403,
                body: json!({}),
            };
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(
        matches!(forge.issue(&repo, 8), Err(Error::NotFound(reason)) if reason.contains("pull request"))
    );
    assert!(
        matches!(forge.branch_revision(&repo, "main"), Err(Error::Bad(reason)) if reason.contains("peeled tree"))
    );
    assert!(matches!(
        forge.branch_revision(&repo, "private"),
        Err(Error::Denied(_))
    ));
}

#[test]
fn forgejo_refuses_unknown_target_repositories_and_truncated_pull_listings() {
    let stub = Stub::start(|model, request| {
        let body = match model.next {
            1 => json!([{"head": {"ref": "topic"}, "base": {"repo_id": 0}}]),
            2 => json!([{"head": {"ref": "topic"}, "base": {"repo_id": 1}}]),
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
                json!([{"head": {"ref": "other"}}])
            }
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (case, reason) in [
        (1, "target repository id"),
        (2, "/head/repo_id"),
        (3, "exceeds page limit"),
    ] {
        stub.model().next = case;
        assert!(
            matches!(forge.find_branch_merge_request(&repo, "topic", None),
            Err(Error::Bad(message)) if message.contains(reason))
        );
    }
    assert_eq!(stub.model().next_comment_id, jidoka_forge::MAX_PAGES as u64);
}

#[test]
fn forgejo_finds_closed_requests_from_deleted_branches_even_with_short_pages() {
    let stub = Stub::start(|model, request| {
        let Some(page) = request.path.strip_prefix(
            "/api/v1/repos/acme/widgets/pulls?state=all&head=ji%2Ffeat%2Fclosed&limit=50&page=",
        ) else {
            return missing();
        };
        let request_for_page = |number| {
            json!([{
                "number": number, "title": "Closed", "state": "closed", "merged": false,
                "head": {"ref": format!("refs/pull/{number}/head"), "label": "ji/feat/closed",
                    "sha": "checked", "repo_id": 1},
                "base": {"ref": "main", "repo_id": 1},
            }])
        };
        let body = match page {
            "1" => request_for_page(7),
            "2" if model.reject => request_for_page(8),
            "2" | "3" => json!([]),
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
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
        Err(Error::Conflict(_))
    ));
}

#[test]
fn forgejo_checks_deploy_key_identity_and_write_access_on_lookup_and_creation() {
    const TITLE: &str = "jidoka-project-outpost";
    const KEY: &str = "ssh-ed25519 AAAA";
    let stub = Stub::start(|model, request| {
        let mut key = json!({"id": 17, "title": TITLE, "key": KEY, "read_only": false});
        match model.next {
            1 => key["read_only"] = json!(true),
            2 => key["read_only"] = Value::Null,
            3 => key["key"] = json!("ssh-rsa AAAA"),
            4 => key["title"] = json!("unmanaged"),
            5 => key["id"] = Value::Null,
            6 => key = json!({"id": 17, "title": TITLE, "key_type": "token"}),
            _ => {}
        }
        let (status, body) = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/v1/repos/acme/widgets/keys?limit=50&page=1") => (
                200,
                json!([key, {"id": 18, "title": "other", "key_type": "token"}]),
            ),
            ("GET", "/api/v1/repos/acme/widgets/keys?limit=50&page=2") => (200, json!([])),
            ("POST", "/api/v1/repos/acme/widgets/keys")
                if request.body == json!({"title": TITLE, "key": KEY, "read_only": false}) =>
            {
                (201, key)
            }
            _ => return missing(),
        };
        Reply { status, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(forge.find_deploy_key(&repo, TITLE, KEY).unwrap(), Some(17));
    assert_eq!(forge.register_deploy_key(&repo, TITLE, KEY).unwrap(), 17);
    for mode in [1, 3, 4, 6] {
        stub.model().next = mode;
        assert!(matches!(
            forge.find_deploy_key(&repo, TITLE, KEY),
            Err(Error::Conflict(_))
        ));
        assert!(matches!(
            forge.register_deploy_key(&repo, TITLE, KEY),
            Err(Error::Conflict(_))
        ));
    }
    for mode in [2, 5] {
        stub.model().next = mode;
        assert!(matches!(
            forge.find_deploy_key(&repo, TITLE, KEY),
            Err(Error::Bad(_))
        ));
        assert!(matches!(
            forge.register_deploy_key(&repo, TITLE, KEY),
            Err(Error::Bad(_))
        ));
    }
    for mode in [1, 2] {
        stub.model().next = mode;
        assert_eq!(
            forge
                .find_deploy_key_for_revocation(&repo, TITLE, KEY)
                .unwrap(),
            Some(17)
        );
    }
    stub.model().next = 4;
    assert!(matches!(
        forge.find_deploy_key_for_revocation(&repo, TITLE, KEY),
        Err(Error::Conflict(_))
    ));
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
        } else if req.path.contains("/git/trees/") {
            assert!(percent_decode(&req.path).contains("^{tree}"));
            Reply {
                status: 200,
                body: json!({"sha": "b".repeat(40)}),
            }
        } else {
            Reply {
                status: 200,
                body: json!({"commit": {"id": "a".repeat(40)}}),
            }
        }
    });
    let fj = Forgejo::new(tree_stub.url(), "secret");
    assert_eq!(
        fj.branch_head_tree(&repo, "ji/feat/15").unwrap().as_deref(),
        Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
    );
    assert_eq!(fj.branch_head_tree(&repo, "missing").unwrap(), None);
}

#[test]
fn forgejo_confirms_only_the_pull_ref_that_was_the_second_merge_parent() {
    let stub = Stub::start(|model, req| {
        let result = "a".repeat(40);
        let source = "b".repeat(40);
        let target = "c".repeat(40);
        let body = if req.path.ends_with("/pulls/7") {
            json!({"merged": true, "merge_commit_sha": result, "head": {"sha": target}})
        } else if req.path.ends_with(&format!(
            "/git/commits/{result}?files=false&verification=false"
        )) {
            match model.next {
                1 => json!({"parents": [{"sha": target}]}),
                3 | 4 => json!({"parents": [{"sha": target}, {}]}),
                _ => json!({"parents": [{"sha": target}, {"sha": source}]}),
            }
        } else if req
            .path
            .ends_with("/git/commits/refs%2Fpull%2F7%2Fhead?files=false&verification=false")
        {
            match model.next {
                2 => json!({"sha": target}),
                3 => json!({"sha": result}),
                _ => json!({"sha": source}),
            }
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert_eq!(
        forge.merged_source_head(&repo, 7).unwrap(),
        Some("b".repeat(40))
    );
    for case in 1..=3 {
        stub.model().next = case;
        assert_eq!(forge.merged_source_head(&repo, 7).unwrap(), None);
    }
    stub.model().next = 4;
    assert!(matches!(
        forge.merged_source_head(&repo, 7),
        Err(Error::Bad(why)) if why == "expected nonempty text at /sha"
    ));
}

#[test]
fn forgejo_distinguishes_identical_and_behind_heads_from_an_unproven_common_ancestor() {
    let stub = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let path = percent_decode(&req.path);
        let body = if path.ends_with(&format!(
            "/git/trees/{base}^{{tree}}?recursive=false&page=1&per_page=1"
        )) {
            if model.reject {
                return missing();
            }
            json!({"sha": "c".repeat(40)})
        } else if path.contains(&format!("/compare/{head}^{{commit}}...{base}^{{commit}}"))
            && !model.reject
        {
            json!({"total_commits": 1, "commits": [{"sha": base, "parents": [{"sha": head}]}]})
        } else if path.contains("/compare/") {
            json!({"total_commits": 0, "commits": []})
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let base = "a".repeat(40);
    let head = "b".repeat(40);
    let same = forge.compare_for_merge(&repo, &base, &base).unwrap();
    assert!(same.up_to_date);
    assert_eq!(same.paths, Some(Vec::new()));
    let behind = forge.compare_for_merge(&repo, &base, &head).unwrap();
    assert!(!behind.up_to_date);
    assert_eq!(behind.paths, Some(Vec::new()));
    stub.model().reject = true;
    assert!(matches!(
        forge.compare_for_merge(&repo, &base, &base),
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        forge.compare_for_merge(&repo, &base, &head),
        Err(Error::Bad(why)) if why == "Forgejo comparison cannot establish a common ancestor"
    ));
}

#[test]
fn forgejo_diffs_from_the_boundary_parent_that_descends_from_the_others() {
    let stub = Stub::start(|_, req| {
        let ancestor = "d".repeat(40);
        let merge_base = "a".repeat(40);
        let head = "b".repeat(40);
        let path = percent_decode(&req.path);
        let body = if path.contains(&format!(
            "/compare/{merge_base}^{{commit}}...{ancestor}^{{commit}}"
        )) {
            json!({"total_commits": 0, "commits": []})
        } else if path.contains(&format!("...{head}^{{commit}}")) {
            json!({"total_commits": 1, "commits": [{
                "sha": head, "parents": [{"sha": ancestor}, {"sha": merge_base}]
            }]})
        } else if path.contains(&format!("/git/trees/{merge_base}^{{tree}}")) {
            json!({"sha": "c".repeat(40), "page": 1, "total_count": 0, "tree": []})
        } else if path.contains(&format!("/git/trees/{head}^{{tree}}")) {
            json!({"sha": "e".repeat(40), "page": 1, "total_count": 1,
                "tree": [{"path": "deploy", "mode": "100755", "sha": "f".repeat(40)}]})
        } else {
            return missing();
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (base, up_to_date) in [("1", false), ("a", true)] {
        let files = forge
            .compare_for_merge(&repo, &base.repeat(40), &"b".repeat(40))
            .unwrap();
        assert_eq!(files.up_to_date, up_to_date);
        assert_eq!(files.paths.unwrap(), ["deploy"]);
    }
}

#[test]
fn forgejo_rejects_an_incomplete_or_inconsistent_commit_listing_before_diffing_trees() {
    let stub = Stub::start(|model, _| {
        let head = "b".repeat(40);
        let body = match model.next {
            0 => json!({"total_commits": 1, "commits": []}),
            1 => json!({"total_commits": 2, "commits": [{"sha": head}, {"sha": head}]}),
            2 => json!({"total_commits": 1, "commits": [{"sha": "c".repeat(40)}]}),
            _ => json!({"total_commits": 1, "commits": [{"sha": head, "parents": []}]}),
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    for (case, expected) in [
        (0, "Forgejo comparison is incomplete"),
        (1, "duplicate Forgejo comparison commit"),
        (2, "Forgejo comparison returned a different head"),
        (3, "Forgejo comparison has no merge base boundary"),
    ] {
        stub.model().next = case;
        assert!(matches!(
            forge.compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40)),
            Err(Error::Bad(why)) if why == expected
        ));
    }
}

#[test]
fn forgejo_counts_directories_but_only_reports_files_from_one_complete_tree() {
    let stub = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let path = percent_decode(&req.path);
        let body = if path.contains("/compare/") {
            json!({"total_commits": 1, "commits": [{"sha": head, "parents": [{"sha": base}]}]})
        } else if path.contains(&format!("/git/trees/{base}^{{tree}}")) {
            json!({"sha": "c".repeat(40), "page": 1, "total_count": 0, "tree": []})
        } else if path.contains("&page=1&") {
            json!({"sha": "d".repeat(40), "page": 1, "total_count": 3,
                "tree": [{"path": "src", "mode": "040000"},
                    {"path": "src/lib.rs", "mode": "100644", "sha": "e".repeat(40)}]})
        } else {
            let path = match model.next {
                2 => "src/lib.rs",
                3 => "src/\u{fffd}",
                _ => "src/main.rs",
            };
            json!({"sha": if model.next == 1 { "f".repeat(40) } else { "d".repeat(40) },
                "page": 2, "total_count": 3,
                "tree": [{"path": path, "mode": "100644", "sha": "e".repeat(40)}]})
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let compare = || {
        forge
            .compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40))
            .unwrap()
    };
    assert_eq!(compare().paths.unwrap(), ["src/lib.rs", "src/main.rs"]);
    for case in 1..=3 {
        stub.model().next = case;
        let files = compare();
        assert!(files.up_to_date);
        assert_eq!(files.paths, None);
    }
}

#[test]
fn forgejo_checks_rename_sides_from_complete_trees_not_per_commit_files() {
    let stub = Stub::start(|model, req| {
        let base = "a".repeat(40);
        let head = "b".repeat(40);
        let path = percent_decode(&req.path);
        let body = if path.contains("/compare/") {
            assert!(path.contains(&format!("{base}^{{commit}}...{head}^{{commit}}")));
            json!({"total_commits": 1, "commits": [{"sha": head, "parents": [{"sha": base}]}]})
        } else {
            let at_base = path.contains(&format!("{base}^{{tree}}"));
            let missing = model.reject && !at_base;
            let files = if path.contains("page=2&") {
                vec![]
            } else {
                vec![
                    json!({"path": if at_base {"old"} else {"new"}, "sha": "e".repeat(40), "mode": "100644"}),
                ]
            };
            json!({"sha": if at_base {"c".repeat(40)} else {"d".repeat(40)},
                "page": if path.contains("page=2&") {2} else {1},
                "total_count": if missing {2} else {1}, "tree": files})
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let files = forge
        .compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40))
        .unwrap();
    assert!(files.up_to_date);
    let paths = files.paths.unwrap();
    assert!(paths.contains(&"old".to_owned()));
    assert!(paths.contains(&"new".to_owned()));
    stub.model().reject = true;
    let incomplete = forge
        .compare_for_merge(&repo, &"a".repeat(40), &"b".repeat(40))
        .unwrap();
    assert!(incomplete.up_to_date);
    assert_eq!(incomplete.paths, None);
}

#[test]
fn forgejo_uses_effective_protection_and_never_ignores_outdated_branch_rules() {
    let stub = Stub::start(|model, req| {
        let body = match req.path.as_str() {
            "/api/v1/repos/acme/widgets" => {
                json!({"default_branch": "release/main", "allow_merge_commits": true})
            }
            "/api/v1/repos/acme/widgets/branches/release/main" => {
                if model.next == 3 {
                    json!({"protected": true})
                } else {
                    json!({"protected": true, "effective_branch_protection_name": "release/**"})
                }
            }
            "/api/v1/repos/acme/widgets/branch_protections/release%2F%2A%2A" => {
                let mut protection = json!({
                    "enable_status_check": model.next == 2,
                    "status_check_contexts": [if model.next == 2 { "ci/*" } else { "stale-setting" }],
                    "block_on_outdated_branch": true,
                    "require_signed_commits": model.next == 1,
                    "required_approvals": 0,
                    "block_on_rejected_reviews": false,
                    "block_on_official_review_requests": false,
                    "enable_merge_whitelist": false,
                    "protected_file_patterns": "",
                });
                match model.next {
                    4 => protection["required_approvals"] = json!(1),
                    5 => protection["block_on_rejected_reviews"] = json!(true),
                    6 => protection["block_on_official_review_requests"] = json!(true),
                    7 => protection["enable_merge_whitelist"] = json!(true),
                    8 => protection["protected_file_patterns"] = json!("deploy/**"),
                    9 => protection["required_approvals"] = Value::Null,
                    10 => protection["protected_file_patterns"] = Value::Null,
                    12 => protection["block_on_outdated_branch"] = json!("false"),
                    11 => {
                        protection["enable_status_check"] = json!(true);
                        protection["status_check_contexts"] = json!(["ci", ""]);
                    }
                    _ => {}
                }
                protection
            }
            _ => return missing(),
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    let rules = forge.repo_rules(&repo).unwrap();
    assert!(rules.require_up_to_date);
    assert!(!rules.require_signed_commits);
    assert_eq!(rules.required_checks, [] as [String; 0]);
    stub.model().next = 1;
    let signed = forge.repo_rules(&repo).unwrap();
    assert!(signed.require_signed_commits);
    assert_eq!(signed.allowed_merge_methods, []);
    for (state, reason) in [
        (2, "status check globs"),
        (3, "effective_branch_protection_name"),
        (4, "required_approvals"),
        (5, "block_on_rejected_reviews"),
        (6, "block_on_official_review_requests"),
        (7, "enable_merge_whitelist"),
        (8, "protected_file_patterns"),
        (9, "required_approvals"),
        (10, "protected_file_patterns"),
        (11, "lacks its context name"),
        (12, "block_on_outdated_branch"),
    ] {
        stub.model().next = state;
        assert!(matches!(
            forge.repo_rules(&repo),
            Err(Error::Bad(message)) if message.contains(reason)
        ));
    }
    assert_eq!(forge.default_branch(&repo).unwrap(), "release/main");
}

#[test]
fn forgejo_distinguishes_pending_mergeability_from_a_native_refusal() {
    let stub = Stub::start(|model, request| {
        assert_eq!(request.method, "POST");
        assert!(request.path.ends_with("/pulls/7/merge"));
        let message = if model.reject {
            "User not allowed to merge PR"
        } else {
            "Please try again later"
        };
        Reply {
            status: 405,
            body: json!({"message": message}),
        }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".to_owned(),
        name: "widgets".to_owned(),
    };
    let merge = || forge.merge(&repo, 7, "checked", jidoka_forge::MergeMethod::Merge);
    assert!(matches!(merge(), Err(Error::Pending(_))));
    stub.model().reject = true;
    assert!(matches!(merge(), Err(Error::Conflict(_))));
}

#[test]
fn forgejo_requires_published_rest_review_states() {
    let stub = Stub::start(|model, req| {
        let body = if req.path.contains("/pulls/11/reviews?") && req.path.ends_with("page=1") {
            match model.next {
                0 => json!([
                    {"id": 1, "state": "APPROVED", "body": "approval", "user": {"id": 17}},
                    {"id": 2, "state": "REQUEST_CHANGES", "body": "changes", "user": {"id": 17}},
                    {"id": 3, "state": "COMMENT", "body": "comment", "user": {"id": 17}},
                    {"id": 4, "state": "PENDING", "body": {"private": "draft"}},
                    {"id": 5, "state": "REQUEST_REVIEW"}
                ]),
                1 => json!([{"id": 6, "body": "private draft"}]),
                2 => json!([{"id": 6, "body": "private draft", "state": null}]),
                3 => json!([{"id": 6, "body": "private draft", "state": ""}]),
                _ => json!([{"id": 6, "body": "private draft", "state": "CHANGES_REQUESTED"}]),
            }
        } else {
            model.reject |= req.path.contains("/reviews/")
                && !["/reviews/1/", "/reviews/2/", "/reviews/3/"]
                    .into_iter()
                    .any(|path| req.path.contains(path));
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    let bodies: Vec<_> = threads
        .iter()
        .map(|thread| thread.comments[0].body.as_str())
        .collect();
    assert_eq!(bodies, ["approval", "changes", "comment"]);
    assert!(
        !stub.model().reject,
        "queried inline comments for an unpublished review"
    );
    for case in 1..=4 {
        stub.model().next = case;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "Forgejo review publication unavailable"
        ));
        assert!(
            !stub.model().reject,
            "queried inline comments after unknown review state"
        );
    }
}

#[test]
fn forgejo_keeps_diff_sides_separate_and_rejects_ambiguous_code_threads() {
    let stub = Stub::start(|model, req| {
        let body = if req.path.ends_with("/reviews/4/comments") {
            let mut old = json!({"id": 5, "path": "file", "original_position": 8, "position": 0,
                "user": {"id": 22}, "body": "removed", "resolver": null});
            let new = json!({"id": 6, "path": "file", "original_position": 0, "position": 8,
                "user": {"id": 26}, "body": "added", "resolver": {"id": 26}});
            match model.next {
                1 => old["position"] = json!(8),
                2 => {
                    old["original_position"] = json!(0);
                    old["position"] = json!(8);
                    old["extra_lines_count"] = json!(2);
                }
                3 => old["resolver"] = json!({"id": 0}),
                _ => {}
            }
            json!([old, new])
        } else if req.path.contains("/reviews?") && req.path.ends_with("page=1") {
            json!([{"id": 4, "state": "COMMENT", "body": ""}])
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let threads = forge.input_threads(&repo, 10, Some(11)).unwrap();
    let states: Vec<_> = threads
        .iter()
        .map(|thread| (thread.id, thread.resolved))
        .collect();
    assert_eq!(states, [(6, true), (5, false)]);
    for (case, expected) in [
        (1, "Forgejo review comment position unavailable"),
        (
            2,
            "Forgejo review comment ranges cannot be ordered reliably",
        ),
        (3, "Forgejo code conversation resolver unavailable"),
    ] {
        stub.model().next = case;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == expected
        ));
    }
}

#[test]
fn forgejo_groups_review_replies_and_distinguishes_scheduled_merge() {
    let stub = Stub::start(|model, req| {
        if req.method == "POST" {
            assert_eq!(req.body["head_commit_id"], "checked");
            assert_eq!(req.body["merge_when_checks_succeed"], false);
            return Reply {
                status: 201,
                body: json!(null),
            };
        }
        let body = if req.path.contains("/reviews/4/comments") {
            let mut first = json!({"id": 4, "path": "src/lib.rs", "position": 10, "original_position": 0,
                "user": {"id": 22, "login": "owner"}, "body": "question", "resolver": {"id": 22}});
            if model.reject {
                first.as_object_mut().unwrap().remove("resolver");
            }
            let body = if model.next == 1 {
                json!({"private": "malformed reply"})
            } else {
                json!("reply")
            };
            json!([first, {"id": 5, "path": "src/lib.rs", "position": 10, "original_position": 0,
               "user": {"id": 26, "login": "author"}, "body": body, "resolver": null}])
        } else if req.path.contains("/reviews?") && req.path.ends_with("page=1") {
            let body = if model.next == 2 {
                Value::Null
            } else {
                json!("")
            };
            json!([{"id": 4, "state": "COMMENT", "body": body}, {"state": "PENDING"}])
        } else if model.next == 3 && req.path.contains("/issues/10/comments?") {
            json!([{"id": 6, "user": {"id": 22, "login": "owner"}}])
        } else {
            json!([])
        };
        Reply { status: 200, body }
    });
    let forge = Forgejo::new(stub.url(), "secret");
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let observed = forge.input_threads(&repo, 10, Some(11)).unwrap();
    assert_eq!(observed[0].id, 4);
    assert_eq!(observed[0].comments[1].body, "reply");
    assert!(observed[0].resolved);
    assert_eq!(observed[0].resolver_id.as_deref(), Some("22"));
    assert_eq!(observed[0].resolved_through, None);
    assert_eq!(observed[0].author_ids[&5], "26");
    assert!(matches!(
        forge.merge(&repo, 11, "checked", jidoka_forge::MergeMethod::Merge),
        Err(Error::Bad(_))
    ));
    for failure in 1..=3 {
        stub.model().next = failure;
        assert!(matches!(
            forge.input_threads(&repo, 10, Some(11)),
            Err(Error::Bad(why)) if why == "Forgejo Input body unavailable"
        ));
    }
    stub.model().next = 0;
    stub.model().reject = true;
    assert_eq!(forge.input_threads(&repo, 10, None).unwrap(), []);
    assert!(matches!(
        forge.input_threads(&repo, 10, Some(11)),
        Err(Error::Bad(_))
    ));
}
