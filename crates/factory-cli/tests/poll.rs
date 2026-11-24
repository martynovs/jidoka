//! Tracking a Forge: issues the Factory has no record of go to Triage, once, whatever the Forge does next.

#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::panic_in_result_fn,
    clippy::unreachable,
    reason = "the helpers of a test: a failed step is a failed test, and a Forge that panics is the case"
)]

use std::path::PathBuf;
use std::sync::Arc;

use jidoka_factory_cli::poll::{Poller, projects};
use jidoka_factory_store::Store;
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge_conformance::{Model, ModelIssue, Reply, Request, Stub};
use serde_json::{Value, json};

/// A stand-in Forgejo that lists the open issues of `acme/widgets` and nothing else.
fn forgejo(model: &mut Model, request: &Request) -> Reply {
    // The token in the file, trimmed, is what the Forge is shown.
    if model.reject
        || request.headers.get("authorization").map(String::as_str) != Some("token secret")
    {
        return Reply {
            status: 401,
            body: json!({}),
        };
    }
    assert!(
        request
            .path
            .starts_with("/api/v1/repos/acme/widgets/issues?state=open"),
        "{}",
        request.path
    );
    let page: usize = request.path.split("page=").nth(1).unwrap().parse().unwrap();
    let open: Vec<Value> = model
        .issues
        .iter()
        .filter(|(_, issue)| issue.open)
        .map(|(number, issue)| json!({"number": number, "title": issue.title, "body": "", "state": "open", "labels": []}))
        .skip((page - 1) * 50)
        .take(50)
        .collect();
    Reply {
        status: 200,
        body: Value::Array(open),
    }
}

fn issue(title: &str, open: bool) -> ModelIssue {
    ModelIssue {
        title: title.to_owned(),
        open,
        ..ModelIssue::default()
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("jidoka-poll-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("token"), "secret\n").unwrap();
        Self(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn config(dir: &Dir, forge: &str, url: &str, repo: &str, id: &str) -> Value {
    json!({"id": id, "forge": forge, "url": url, "repo": repo, "token_file": dir.0.join("token")})
}

#[test]
fn an_issue_with_no_record_goes_to_triage_once() {
    let dir = Dir::new("once");
    let stub = Stub::start(forgejo);
    {
        let mut model = stub.model();
        model.add(issue("first", true));
        model.add(issue("closed", false));
        model.add(issue("second", true));
    }
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());

    let (registered, troubles) = poller.poll();
    assert_eq!(troubles.len(), 0);
    assert_eq!(
        registered
            .iter()
            .map(|r| (r.project.as_str(), r.number, r.command))
            .collect::<Vec<_>>(),
        [("widgets", 1, 1), ("widgets", 3, 2)]
    );
    let commands = store.commands_after(0, 10).unwrap();
    assert_eq!(commands[0].key.issue, "widgets#1");
    assert_eq!(commands[0].key.role, "triage");
    assert_eq!(commands[0].worker.0, "triage-widgets-1");

    let again = poller.poll();
    assert_eq!(
        (again.0.len(), again.1.len()),
        (0, 0),
        "an issue the Factory has a record of is not registered again"
    );

    stub.model().add(issue("third", true));
    let later = poller.poll();
    assert_eq!(later.0.len(), 1);
    assert_eq!(later.0[0].number, 4);
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 3);
    let kinds: Vec<String> = store
        .events(0, 20)
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| kind.as_str() == "issue_registered")
            .count(),
        3
    );
}

#[test]
fn a_forge_that_cannot_be_reached_is_trouble_and_the_others_are_still_polled() {
    let dir = Dir::new("trouble");
    let up = Stub::start(forgejo);
    up.model().add(issue("only", true));
    let down = Stub::start(forgejo);
    down.model().reject = true;
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([
        config(&dir, "forgejo", down.url(), "acme/widgets", "denied"),
        config(&dir, "gitea", "http://127.0.0.1:1", "acme/widgets", "gone"),
        config(&dir, "forgejo", up.url(), "acme/widgets", "fine"),
    ])
    .to_string();
    let (registered, troubles) = Poller::new(Arc::clone(&store), projects(&list).unwrap()).poll();
    assert_eq!(registered.len(), 1);
    assert_eq!(registered[0].project, "fine");
    let named: Vec<&str> = troubles.iter().map(|t| t.project.as_str()).collect();
    assert_eq!(named, ["denied", "gone"]);
    assert!(
        troubles[0].what.contains("not allowed"),
        "{}",
        troubles[0].what
    );
    assert!(
        troubles[1].what.contains("cannot reach"),
        "{}",
        troubles[1].what
    );
}

#[test]
fn a_project_whose_worker_id_is_taken_is_trouble_not_a_panic() {
    let dir = Dir::new("taken");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    // The Worker id of this issue's Triage is already another record's.
    store
        .place(
            &jidoka_factory_store::Key {
                issue: "elsewhere".into(),
                role: "developer".into(),
            },
            jidoka_factory_store::WorkerId("triage-widgets-1".into()),
            1,
        )
        .unwrap();
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let (registered, troubles) = Poller::new(store, projects(&list).unwrap()).poll();
    assert_eq!(registered.len(), 0);
    assert_eq!(troubles.len(), 1);
    assert!(
        troubles[0].what.starts_with("issue 1:"),
        "{}",
        troubles[0].what
    );
}

#[test]
fn the_configuration_names_each_kind_of_forge_and_refuses_what_it_cannot_use() {
    let dir = Dir::new("config");
    let good = json!([
        config(&dir, "forgejo", "https://f.example", "a/b", "p1"),
        config(&dir, "gitea", "https://g.example", "a/b", "p2"),
        config(&dir, "github", "https://api.github.com", "a/b", "p3"),
        config(&dir, "gitlab", "https://gl.example", "group/sub/b", "p4"),
    ])
    .to_string();
    assert_eq!(projects(&good).unwrap().len(), 4);
    projects("not json").unwrap_err();
    let unknown = json!([config(&dir, "sourcehut", "https://s.example", "a/b", "p")]).to_string();
    assert!(
        projects(&unknown)
            .unwrap_err()
            .to_string()
            .contains("sourcehut")
    );
    let flat = json!([config(&dir, "forgejo", "https://f.example", "nowhere", "p")]).to_string();
    assert!(
        projects(&flat)
            .unwrap_err()
            .to_string()
            .contains("owner/name")
    );
    let tokenless = json!([{"id": "p", "forge": "forgejo", "url": "u", "repo": "a/b", "token_file": "/nonexistent/token"}]).to_string();
    assert!(
        projects(&tokenless)
            .unwrap_err()
            .to_string()
            .contains("/nonexistent/token")
    );
}

#[tokio::test]
async fn serve_polls_the_forges_it_is_given_and_a_bad_list_stops_it() {
    use clap::Parser as _;
    use jidoka_factory_cli::app::{Cli, run};

    let dir = Dir::new("serve");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let refusing = Stub::start(forgejo);
    refusing.model().reject = true;
    let list = json!([
        config(&dir, "forgejo", refusing.url(), "acme/widgets", "denied"),
        config(&dir, "forgejo", stub.url(), "acme/widgets", "widgets"),
    ]);
    std::fs::write(dir.0.join("projects.json"), list.to_string()).unwrap();
    let database = dir.0.join("factory.db");
    let arguments = |projects: &str| {
        vec![
            "jidoka-factory".to_owned(),
            "--db".to_owned(),
            database.display().to_string(),
            "--key-file".to_owned(),
            dir.0.join("key").display().to_string(),
            "--bind".to_owned(),
            "127.0.0.1:0".to_owned(),
            "--projects".to_owned(),
            projects.to_owned(),
            "--poll-secs".to_owned(),
            "1".to_owned(),
        ]
    };

    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn({
        let arguments = arguments(&dir.0.join("projects.json").display().to_string());
        async move {
            run(Cli::parse_from(arguments), async {
                drop(stopped.await);
            })
            .await
            .unwrap();
        }
    });
    let store = Sqlite::open(&database).unwrap();
    let mut found = false;
    for _ in 0..20_000 {
        if store.commands_after(0, 10).unwrap().len() == 1 {
            found = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(found, "the first poll registered the issue");
    stop.send(()).unwrap();
    serving.await.unwrap();

    let bad = run(
        Cli::parse_from(arguments(&dir.0.join("missing.json").display().to_string())),
        std::future::pending(),
    )
    .await;
    assert!(bad.unwrap_err().to_string().contains("missing.json"));
}

/// A Forge whose adapter has a bug: it panics.
struct Panicking;

impl jidoka_forge::Forge for Panicking {
    fn open_issues(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<Vec<jidoka_forge::Issue>, jidoka_forge::Error> {
        panic!("a bug in an adapter");
    }
    fn create_issue(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
    ) -> Result<jidoka_forge::Issue, jidoka_forge::Error> {
        unreachable!()
    }
    fn comment(&self, _: &jidoka_forge::Repo, _: u64, _: &str) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn set_labels(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &[String],
    ) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn close(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn read_file(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<String>, jidoka_forge::Error> {
        panic!("read_file")
    }
}

#[tokio::test]
async fn a_poll_that_panics_is_logged_and_the_next_one_still_runs() {
    use jidoka_factory_cli::app::poll_once;
    use jidoka_factory_cli::poll::Project;

    let repo = jidoka_forge::Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let project = Project::new("widgets", repo, Box::new(Panicking));
    assert!(format!("{project:?}").contains("acme/widgets"));
    let store = Arc::new(jidoka_factory_store::Dynamic::new(
        Sqlite::memory().unwrap(),
    ));
    let poller = Arc::new(Poller::new(store, vec![project]));
    // A poll that panics is logged, not carried: the next one runs.
    poll_once(&poller).await;
    poll_once(&poller).await;
}

#[tokio::test]
async fn a_poll_logs_what_it_registered_and_what_went_wrong() {
    use jidoka_factory_cli::app::poll_once;

    let dir = Dir::new("logged");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let refusing = Stub::start(forgejo);
    refusing.model().reject = true;
    let list = json!([
        config(&dir, "forgejo", refusing.url(), "acme/widgets", "denied"),
        config(&dir, "forgejo", stub.url(), "acme/widgets", "widgets"),
    ])
    .to_string();
    let store = Arc::new(jidoka_factory_store::Dynamic::new(
        Sqlite::memory().unwrap(),
    ));
    let poller = Arc::new(Poller::new(Arc::clone(&store), projects(&list).unwrap()));
    poll_once(&poller).await;
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 1);
}

#[test]
fn two_projects_cannot_share_an_id_or_a_repository() {
    let dir = Dir::new("shared");
    let same_id = json!([
        config(&dir, "forgejo", "https://f.example", "a/b", "p"),
        config(&dir, "forgejo", "https://f.example", "a/c", "p"),
    ])
    .to_string();
    assert!(projects(&same_id).unwrap_err().to_string().contains("id"));
    let same_repo = json!([
        config(&dir, "forgejo", "https://f.example", "a/b", "p"),
        config(&dir, "forgejo", "https://f.example/", "a/b", "q"),
    ])
    .to_string();
    assert!(
        projects(&same_repo)
            .unwrap_err()
            .to_string()
            .contains("repository")
    );
}

#[test]
fn the_repository_of_a_project_is_read_through_its_forge_and_what_cannot_be_read_is_not_there() {
    use jidoka_factory_cli::layers::Files;

    let dir = Dir::new("files");
    let stub = Stub::start(|model, request| {
        if model.reject {
            return Reply {
                status: 401,
                body: json!({}),
            };
        }
        if request
            .path
            .starts_with("/api/v1/repos/acme/widgets/contents/")
        {
            return jidoka_forge_conformance::file_reply(
                model,
                request
                    .path
                    .trim_start_matches("/api/v1/repos/acme/widgets/contents/"),
            );
        }
        forgejo(model, request)
    });
    stub.model()
        .files
        .insert(".jidoka/roles.toml".to_owned(), "{}".to_owned());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(
        Arc::new(Sqlite::memory().unwrap()),
        projects(&list).unwrap(),
    );
    let files = poller.projects();
    assert_eq!(
        files.read("widgets", ".jidoka/roles.toml"),
        Ok(Some("{}".to_owned()))
    );
    assert_eq!(
        files.read("widgets", "other.json"),
        Ok(None),
        "no such file"
    );
    assert_eq!(
        files.read("gadgets", ".jidoka/roles.toml"),
        Ok(None),
        "no such Project"
    );
    // A Forge that refuses the token has answered: no file, said so in the log.
    stub.model().reject = true;
    assert_eq!(files.read("widgets", ".jidoka/roles.toml"), Ok(None));
    // One that cannot be reached has not: what the file says is not known.
    let down = json!([config(
        &dir,
        "forgejo",
        "http://127.0.0.1:1",
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let unreachable = Poller::new(
        Arc::new(Sqlite::memory().unwrap()),
        projects(&down).unwrap(),
    );
    let unknown = unreachable.projects().read("widgets", ".jidoka/roles.toml");
    assert_ne!(unknown.unwrap_err(), "");
}

#[test]
fn a_file_the_forge_answers_with_what_cannot_be_decoded_is_no_file() {
    use jidoka_factory_cli::layers::Files;

    let dir = Dir::new("garbled");
    let stub = Stub::start(|_, _| Reply {
        status: 200,
        body: json!({"encoding": "base64", "content": "!!not base64!!"}),
    });
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(
        Arc::new(Sqlite::memory().unwrap()),
        projects(&list).unwrap(),
    );
    assert_eq!(
        poller.projects().read("widgets", ".jidoka/roles.toml"),
        Ok(None)
    );
}

#[test]
fn a_forge_that_fails_for_now_has_not_said_what_the_file_is() {
    use jidoka_factory_cli::layers::Files;

    let dir = Dir::new("failing");
    for status in [429, 500, 502, 503] {
        let stub = Stub::start(move |_, _| Reply {
            status,
            body: json!({"message": "try later"}),
        });
        let list = json!([config(
            &dir,
            "forgejo",
            stub.url(),
            "acme/widgets",
            "widgets"
        )])
        .to_string();
        let poller = Poller::new(
            Arc::new(Sqlite::memory().unwrap()),
            projects(&list).unwrap(),
        );
        let unknown = poller.projects().read("widgets", ".jidoka/roles.toml");
        assert!(
            unknown.is_err(),
            "HTTP {status} is not an answer about the file"
        );
    }
}

#[test]
fn a_file_too_large_to_be_read_is_no_file_and_no_reason_to_wait() {
    use jidoka_factory_cli::layers::Files;

    let dir = Dir::new("huge");
    // More than the 10 MiB a body may be: no wait will make it smaller.
    let huge = "A".repeat(11 * 1024 * 1024);
    let stub = Stub::start(move |_, _| Reply {
        status: 200,
        body: json!({"encoding": "base64", "content": huge}),
    });
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(
        Arc::new(Sqlite::memory().unwrap()),
        projects(&list).unwrap(),
    );
    assert_eq!(
        poller.projects().read("widgets", ".jidoka/roles.toml"),
        Ok(None)
    );
}

#[test]
fn an_issue_is_registered_once_an_outpost_says_it_can_run_the_kind_of_triage() {
    use jidoka_factory_store::{RoleSetting, project_scope};

    let dir = Dir::new("gated");
    let stub = Stub::start(|model, request| {
        match request
            .path
            .strip_prefix("/api/v1/repos/acme/widgets/contents/")
        {
            Some(path) => jidoka_forge_conformance::file_reply(model, path),
            None => forgejo(model, request),
        }
    });
    stub.model().add(issue("first", true));
    stub.model().add(issue("second", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o1".to_owned()]);

    // An Outpost that has said nothing is not up yet.
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert_eq!(
        troubles.len(),
        1,
        "one for the Project, not one for each issue"
    );
    assert!(troubles[0].what.contains("claude-code"), "{troubles:?}");
    assert!(troubles[0].what.contains("[1, 2]"), "{troubles:?}");
    assert!(!troubles[0].again);
    assert!(poller.poll().1[0].again, "the same again is not news");
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 0);

    // One that runs only Codex does not run Triage's Claude Code, which is what the Project's layers say until they say otherwise.
    store.set_kinds("o1", &["codex".to_owned()]).unwrap();
    assert_eq!(poller.poll().0.len(), 0);
    store
        .set_role_setting(
            &project_scope("widgets"),
            "triage",
            &RoleSetting {
                section: None,
                kind: Some("codex".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
    let (registered, troubles) = poller.poll();
    assert_eq!((registered.len(), troubles.len()), (2, 0));
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 2);
}

#[test]
fn an_issue_waits_when_what_the_layers_say_of_triage_cannot_be_read() {
    let dir = Dir::new("unreadable");
    let stub = Stub::start(|model, request| {
        if request.path.contains("/contents/") {
            return Reply {
                status: 503,
                body: json!({}),
            };
        }
        forgejo(model, request)
    });
    stub.model().add(issue("first", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o1".to_owned()]);
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert!(
        troubles[0].what.contains("could not be read"),
        "{troubles:?}"
    );
}

/// A stand-in Forgejo for the issues of `acme/widgets`: their listing with their labels, and what closes and labels one.
fn forgejo_that_writes(model: &mut Model, request: &Request) -> Reply {
    let ok = |body: Value| Reply { status: 200, body };
    let path = request.path.split('?').next().unwrap();
    let base = "/api/v1/repos/acme/widgets";
    match (request.method.as_str(), path.strip_prefix(base).unwrap()) {
        ("GET", "/issues") => {
            let open: Vec<Value> = model
                .issues
                .iter()
                .filter(|(_, issue)| issue.open)
                .map(|(number, issue)| json!({"number": number, "title": issue.title, "body": "", "state": "open", "labels": issue.labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()}))
                .collect();
            let page: usize = request.path.split("page=").nth(1).unwrap().parse().unwrap();
            ok(Value::Array(if page == 1 { open } else { vec![] }))
        }
        ("GET", "/labels") => ok(json!([])),
        ("POST", "/labels") => ok(json!({})),
        ("PUT", labels) => {
            let number: u64 = labels.split('/').nth(2).unwrap().parse().unwrap();
            model.issues.get_mut(&number).unwrap().labels = request
                .body
                .get("labels")
                .and_then(Value::as_array)
                .unwrap()
                .iter()
                .map(|name| name.as_str().unwrap().to_owned())
                .collect();
            ok(json!([]))
        }
        ("PATCH", issue) => {
            let number: u64 = issue.rsplit('/').next().unwrap().parse().unwrap();
            model.issues.get_mut(&number).unwrap().open = false;
            ok(json!({}))
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_issue_whose_pipeline_completed_is_labelled_and_closed_on_the_forge() {
    use jidoka_domain::pipeline::{State, StepName, dev};
    use jidoka_factory_store::{Advance, CourseRow};

    let dir = Dir::new("completed");
    let stub = Stub::start(forgejo_that_writes);
    {
        let mut model = stub.model();
        model.add(issue("running", true));
        model.add(issue("done", true));
    }
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());
    assert_eq!(poller.poll().0.len(), 2);
    let course = |issue: &str, state: State| Advance {
        issue: issue.to_owned(),
        course: CourseRow {
            pipeline: "dev".to_owned(),
            definition: dev(),
            state,
            visits: Vec::new(),
        },
        next: None,
        close: false,
        decision: None,
    };
    store
        .advance(
            "o1",
            0,
            Some(&course("widgets#1", State::At(StepName("plan".to_owned())))),
            1,
        )
        .unwrap();
    store
        .advance("o1", 0, Some(&course("widgets#2", State::Completed)), 2)
        .unwrap();

    let (registered, troubles) = poller.poll();
    assert_eq!((registered.len(), troubles.len()), (0, 0), "{troubles:?}");
    let model = stub.model();
    assert!(model.issues[&1].open, "a Course under way leaves its issue");
    assert_eq!(model.issues[&1].labels, Vec::<String>::new());
    assert!(!model.issues[&2].open);
    assert_eq!(model.issues[&2].labels, ["completed"]);
}

#[test]
fn what_could_not_be_written_to_the_forge_is_written_at_the_next_poll() {
    use jidoka_domain::pipeline::{State, dev};
    use jidoka_factory_store::{Advance, CourseRow};

    let dir = Dir::new("closing");
    // The Forge answers writes with a failure while it is told to, and closing alone while it is told that.
    let closing_fails = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let fails = Arc::clone(&closing_fails);
    let stub = Stub::start(move |model, request| {
        let close_fails =
            request.method == "PATCH" && fails.load(std::sync::atomic::Ordering::SeqCst);
        if (model.reject && request.method != "GET") || close_fails {
            return Reply {
                status: 500,
                body: json!({}),
            };
        }
        forgejo_that_writes(model, request)
    });
    stub.model().add(issue("done", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());
    poller.poll();
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "widgets#1".to_owned(),
                course: CourseRow {
                    pipeline: "dev".to_owned(),
                    definition: dev(),
                    state: State::Completed,
                    visits: Vec::new(),
                },
                next: None,
                close: false,
                decision: None,
            }),
            1,
        )
        .unwrap();
    stub.model().reject = true;
    let (_, troubles) = poller.poll();
    assert_eq!(troubles.len(), 1);
    assert!(
        troubles[0].what.contains("cannot be labelled"),
        "{troubles:?}"
    );
    assert!(stub.model().issues[&1].open);

    // The label is written, and the close is what fails.
    stub.model().reject = false;
    closing_fails.store(true, std::sync::atomic::Ordering::SeqCst);
    let (_, troubles) = poller.poll();
    assert!(
        troubles[0].what.contains("cannot be closed"),
        "{troubles:?}"
    );
    assert_eq!(stub.model().issues[&1].labels, ["completed"]);

    closing_fails.store(false, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(poller.poll().1.len(), 0);
    assert!(!stub.model().issues[&1].open);
}

#[test]
fn a_project_that_closes_no_issue_has_its_completed_issues_labelled_and_left_open() {
    use jidoka_domain::pipeline::{State, dev};
    use jidoka_factory_store::{Advance, CourseRow};

    let dir = Dir::new("keeps-open");
    let writes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = Arc::clone(&writes);
    let stub = Stub::start(move |model, request| {
        if request.method != "GET" {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        forgejo_that_writes(model, request)
    });
    stub.model().add(issue("done", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    let mut configured = config(&dir, "forgejo", stub.url(), "acme/widgets", "widgets");
    configured["close_on_completion"] = json!(false);
    let poller = Poller::new(
        Arc::clone(&store),
        projects(&json!([configured]).to_string()).unwrap(),
    );
    poller.poll();
    store
        .advance(
            "o1",
            0,
            Some(&Advance {
                issue: "widgets#1".to_owned(),
                course: CourseRow {
                    pipeline: "dev".to_owned(),
                    definition: dev(),
                    state: State::Completed,
                    visits: Vec::new(),
                },
                next: None,
                close: false,
                decision: None,
            }),
            1,
        )
        .unwrap();
    assert_eq!(poller.poll().1.len(), 0);
    assert_eq!(stub.model().issues[&1].labels, ["completed"]);
    assert!(stub.model().issues[&1].open, "the Project closes it itself");
    let written = writes.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(poller.poll().1.len(), 0);
    assert_eq!(
        writes.load(std::sync::atomic::Ordering::SeqCst),
        written,
        "labelled once, not at every poll"
    );
}

#[test]
fn a_forge_that_cannot_be_polled_is_a_failure_told_to_the_projects_on_it_until_it_answers() {
    use jidoka_factory_store::{
        FailureId, Failures, Inbox, MessageId, Messages, Resolution, Standing, Thing,
    };

    let dir = Dir::new("forge-failure");
    let stub = Stub::start(|model, _| {
        if model.reject {
            Reply {
                status: 401,
                body: json!({}),
            }
        } else {
            Reply {
                status: 200,
                body: json!([]),
            }
        }
    });
    stub.model().reject = true;
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([
        config(&dir, "forgejo", stub.url(), "acme/widgets", "widgets"),
        config(&dir, "forgejo", stub.url(), "acme/gadgets", "gadgets"),
        config(&dir, "forgejo", "http://127.0.0.1:1", "acme/other", "other"),
    ])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());
    poller.poll();
    let open = store.failures(None, true, FailureId(0), 10).unwrap();
    let kinds: Vec<(&str, Thing)> = open
        .iter()
        .map(|(_, failure)| (failure.kind.as_str(), failure.subject.thing))
        .collect();
    // Each Project that a Forge refused has a Failure of its own, and a Forge that cannot be reached has one for all that are on it.
    assert_eq!(
        kinds,
        [
            ("refused", Thing::Forge),
            ("refused", Thing::Forge),
            ("unreachable", Thing::Forge)
        ]
    );
    let told = |project: &str, inbox: &Inbox| {
        store
            .inbox(Some(project), inbox, false, MessageId(0), 100)
            .unwrap()
            .len()
    };
    for project in ["widgets", "gadgets"] {
        assert_eq!(told(project, &Inbox::Human), 1, "{project}");
        assert_eq!(told(project, &Inbox::Coordinator), 1, "{project}");
    }
    assert_eq!(told("other", &Inbox::Human), 1);

    // Polling again joins the same Failures.
    poller.poll();
    assert_eq!(
        store.failures(None, true, FailureId(0), 10).unwrap().len(),
        3
    );
    assert_eq!(told("widgets", &Inbox::Human), 1);

    // The Forge answers: its Failures are over and their Alerts hidden; the other Forge's stays.
    stub.model().reject = false;
    poller.poll();
    let still = store.failures(None, true, FailureId(0), 10).unwrap();
    assert_eq!(still.len(), 1);
    assert_eq!(still[0].1.kind, "unreachable");
    assert_eq!(told("widgets", &Inbox::Human), 0);
    assert_eq!(told("gadgets", &Inbox::Human), 0);
    assert_eq!(told("other", &Inbox::Human), 1);
    assert_eq!(
        store.failure(FailureId(1)).unwrap().unwrap().standing,
        Standing::Resolved(Resolution::Cleared)
    );
}

/// A Forge that is down, or answers well, as the test says.
struct Switch(std::sync::atomic::AtomicBool);

impl jidoka_forge::Forge for Switch {
    fn open_issues(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<Vec<jidoka_forge::Issue>, jidoka_forge::Error> {
        if self.0.load(std::sync::atomic::Ordering::SeqCst) {
            Err(jidoka_forge::Error::Unreachable("down".to_owned()))
        } else {
            Ok(vec![])
        }
    }
    fn create_issue(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
    ) -> Result<jidoka_forge::Issue, jidoka_forge::Error> {
        unreachable!()
    }
    fn comment(&self, _: &jidoka_forge::Repo, _: u64, _: &str) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn set_labels(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &[String],
    ) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn close(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn read_file(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<String>, jidoka_forge::Error> {
        unreachable!()
    }
}

#[test]
fn a_failure_that_cannot_be_kept_or_resolved_is_trouble_and_a_project_is_named_by_its_address_or_its_id()
 {
    use jidoka_factory_cli::poll::Project;
    use jidoka_factory_store::{FailureId, Failures};

    let repo = || jidoka_forge::Repo {
        owner: "acme".into(),
        name: "widgets".into(),
    };
    let dir = std::env::temp_dir().join(format!("jidoka-poll-broken-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("factory.db");
    let store = Arc::new(Sqlite::open(&file).unwrap());
    let forge = || Box::new(Switch(std::sync::atomic::AtomicBool::new(true)));
    // Two Projects, one with an address and one without: they are on two Forges, and so there are two Failures.
    let poller = Poller::new(
        Arc::clone(&store),
        vec![
            Project::new("widgets", repo(), forge()).at("https://forge.example"),
            Project::new("gadgets", repo(), forge()),
        ],
    );
    poller.poll();
    let names: Vec<String> = store
        .failures(None, true, FailureId(0), 10)
        .unwrap()
        .into_iter()
        .map(|(_, failure)| failure.subject.name)
        .collect();
    assert_eq!(names, ["https://forge.example", "gadgets"]);

    // The Forge at that address answers, from another Project on it: what cannot be reached there is reachable.
    let answers = Poller::new(
        Arc::clone(&store),
        vec![
            Project::new(
                "gadgets-too",
                repo(),
                Box::new(Switch(std::sync::atomic::AtomicBool::new(false))),
            )
            .at("https://forge.example"),
        ],
    );
    assert_eq!(answers.poll().1.len(), 0);
    let open: Vec<String> = store
        .failures(None, true, FailureId(0), 10)
        .unwrap()
        .into_iter()
        .map(|(_, failure)| failure.subject.name)
        .collect();
    assert_eq!(open, ["gadgets"]);

    // A store that has lost its table cannot keep a Failure, and the poll says so.
    rusqlite::Connection::open(&file)
        .unwrap()
        .execute_batch("DROP TABLE failures")
        .unwrap();
    let (_, troubles) = poller.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("could not be kept")),
        "{troubles:?}"
    );
    let up = Poller::new(
        Arc::clone(&store),
        vec![Project::new(
            "widgets",
            repo(),
            Box::new(Switch(std::sync::atomic::AtomicBool::new(false))),
        )],
    );
    let (_, troubles) = up.poll();
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("could not be resolved")),
        "{troubles:?}"
    );
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_project_the_forge_refuses_does_not_make_the_failure_flap_for_the_others_on_it() {
    use jidoka_factory_store::{FailureId, Failures, Inbox, MessageId, Messages};

    let dir = Dir::new("flap");
    let stub = Stub::start(|_, request| {
        // One Project's repository is refused, and the other's is well.
        if request.path.contains("acme/bad") {
            Reply {
                status: 401,
                body: json!({}),
            }
        } else {
            Reply {
                status: 200,
                body: json!([]),
            }
        }
    });
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([
        config(&dir, "forgejo", stub.url(), "acme/good", "good"),
        config(&dir, "forgejo", stub.url(), "acme/bad", "bad"),
    ])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());
    for _ in 0..3 {
        poller.poll();
    }
    let open = store.failures(None, true, FailureId(0), 10).unwrap();
    assert_eq!(
        open.len(),
        1,
        "one Failure, kept open, not one for each poll"
    );
    assert_eq!(open[0].1.subject.seen_by.as_deref(), Some("bad"));
    let told = |project: &str, inbox: &Inbox| {
        store
            .inbox(Some(project), inbox, false, MessageId(0), 100)
            .unwrap()
            .len()
    };
    assert_eq!(told("bad", &Inbox::Human), 1);
    assert_eq!(
        told("good", &Inbox::Human),
        0,
        "it concerns the Project that was refused"
    );
}

#[test]
fn an_issue_numbered_zero_is_no_issue_of_the_project_whose_own_number_it_is() {
    let dir = Dir::new("zero");
    let stub = Stub::start(forgejo);
    {
        let mut model = stub.model();
        model.issues.insert(0, issue("zero", true));
        model.add(issue("one", true));
    }
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap());
    let (registered, _) = poller.poll();
    assert_eq!(
        registered.iter().map(|r| r.number).collect::<Vec<_>>(),
        [1],
        "number 0 is the Coordinator's"
    );
}
