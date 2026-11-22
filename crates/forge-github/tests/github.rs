//! The GitHub adapter against a stand-in of GitHub's API.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use jidoka_forge::{Error, Forge, Repo};
use jidoka_forge_conformance::{Model, ModelIssue, Reply, Request, Stub, conformance, file_reply};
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
