//! The GitLab adapter against a stand-in of GitLab's API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{Error, Forge, Repo};
use jidoka_forge_conformance::{Model, ModelIssue, Reply, Request, Stub, conformance, file_reply};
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
fn checks_are_not_read_and_are_not_an_empty_list() {
    let stub = Stub::start(api);
    let repo = Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    assert!(matches!(
        Gitlab::new(stub.url(), "secret").check_runs(&repo, "abc123"),
        Err(Error::Bad(_))
    ));
}
