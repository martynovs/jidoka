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

use jidoka_factory_cli::poll::{Poller, Project, connect};
use jidoka_factory_store::{ProjectRow, Store};
use jidoka_factory_store_sqlite::Sqlite;
use jidoka_forge_conformance::{Model, ModelIssue, Reply, Request, Stub};
use serde_json::{Value, json};

/// A stand-in Forgejo with open issues and no repository overlays.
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
    if request
        .path
        .starts_with("/api/v1/repos/acme/widgets/contents/.jidoka/")
    {
        return Reply {
            status: 404,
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
        .map(|(number, issue)| json!({"number": number, "title": issue.title, "body": issue.body, "state": "open", "labels": []}))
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

/// The Projects of a JSON list, `{"id", "forge", "url", "repo", "token_file"}` each, reached as the Factory reaches the ones its store holds.
fn projects(config: &str) -> Result<Vec<Project>, String> {
    let list: Vec<Value> = serde_json::from_str(config).map_err(|error| error.to_string())?;
    list.iter()
        .map(|entry| {
            let text = |key: &str| entry[key].as_str().unwrap_or_default().to_owned();
            let file = text("token_file");
            let token = std::fs::read_to_string(&file).map_err(|e| format!("{file}: {e}"))?;
            let row = ProjectRow {
                id: text("id"),
                forge: text("forge"),
                url: text("url"),
                repo: text("repo"),
                close_on_completion: entry["close_on_completion"].as_bool().unwrap_or(true),
                token_last_four: String::new(),
            };
            connect(&row, token.trim())
        })
        .collect()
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
fn each_kind_of_forge_is_reached_and_what_cannot_be_is_refused() {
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
    assert!(projects(&unknown).unwrap_err().contains("sourcehut"));
    let flat = json!([config(&dir, "forgejo", "https://f.example", "nowhere", "p")]).to_string();
    assert!(projects(&flat).unwrap_err().contains("owner/name"));
    let tokenless = json!([{"id": "p", "forge": "forgejo", "url": "u", "repo": "a/b", "token_file": "/nonexistent/token"}]).to_string();
    assert!(
        projects(&tokenless)
            .unwrap_err()
            .contains("/nonexistent/token")
    );
}

// r[verify adr-0008]
#[tokio::test]
async fn serve_polls_the_projects_its_store_holds_and_a_project_it_cannot_reach_stops_no_other() {
    use clap::Parser as _;
    use jidoka_auth::{Access, Account, ProjectId};
    use jidoka_factory_cli::app::{Cli, run};
    use jidoka_factory_store::{People as _, Registry as _};
    use jidoka_secrets::{Secret, Seed, Vault};

    const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";
    let dir = Dir::new("serve");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let refusing = Stub::start(forgejo);
    refusing.model().reject = true;
    let database = dir.0.join("factory.db");
    {
        let store = Sqlite::open(&database).unwrap();
        let vault = Vault::new(Arc::new(Seed::new(&[Secret::new(SEED)]).unwrap()));
        let project = |id: &str, url: &str| ProjectRow {
            id: id.to_owned(),
            forge: "forgejo".to_owned(),
            url: url.to_owned(),
            repo: "acme/widgets".to_owned(),
            close_on_completion: true,
            token_last_four: String::new(),
        };
        for (id, url) in [("denied", refusing.url()), ("widgets", stub.url())] {
            let token = vault
                .seal(&format!("project/{id}/token"), &Secret::new("secret"))
                .unwrap();
            store.set_project(&project(id, url), Some(&token)).unwrap();
        }
        // A Project that has no token cannot be polled, and the others are.
        store
            .set_project(&project("tokenless", "https://t.example"), None)
            .unwrap();
        let now = jidoka_factory_cli::clock::now_ms();
        store
            .change_directory(
                &[("forgejo".to_owned(), "root".to_owned())],
                now,
                "enrol a writer's Outpost",
                &mut |directory| {
                    let account = |name: &str| Account {
                        forge: "forgejo".to_owned(),
                        id: name.to_owned(),
                        username: name.to_owned(),
                    };
                    let root = directory.forge_sign_in(&account("root"), now)?;
                    directory.invite(root, "forgejo", "writer", now.saturating_add(1000))?;
                    let writer = directory.forge_sign_in(&account("writer"), now)?;
                    let project = ProjectId("widgets".to_owned());
                    directory.adopt(root, &project)?;
                    directory.grant(root, &project, writer, Access::Write)?;
                    directory.register_outpost(writer, "o1")
                },
            )
            .unwrap();
        advertise_triage(&store, "host");
        store
            .touch_outpost("o1", now, jidoka_factory_cli::silence::LINK)
            .unwrap();
    }
    let arguments = vec![
        "jidoka-factory".to_owned(),
        "--db".to_owned(),
        database.display().to_string(),
        "--bind".to_owned(),
        "127.0.0.1:0".to_owned(),
        "--secret-seed".to_owned(),
        SEED.to_owned(),
        "--admin".to_owned(),
        "forgejo:root".to_owned(),
    ];
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        run(Cli::parse_from(arguments), async {
            drop(stopped.await);
        })
        .await
        .unwrap();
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
}

#[test]
fn a_key_lookup_failure_does_not_mask_the_missing_project_token() {
    use jidoka_factory_store::Registry as _;

    let dir = Dir::new("unreachable-keys");
    let file = dir.0.join("factory.db");
    let store = Arc::new(Sqlite::open(&file).unwrap());
    store
        .set_project(
            &ProjectRow {
                id: "widgets".to_owned(),
                forge: "forgejo".to_owned(),
                url: "https://forge.example".to_owned(),
                repo: "acme/widgets".to_owned(),
                close_on_completion: true,
                token_last_four: String::new(),
            },
            None,
        )
        .unwrap();
    rusqlite::Connection::open(file)
        .unwrap()
        .execute_batch("DROP TABLE forge_keys")
        .unwrap();
    let (registered, troubles) = Poller::from_store(store, None).poll();
    assert_eq!(registered, []);
    for why in ["forge_keys", "no token"] {
        assert!(
            troubles
                .iter()
                .any(|trouble| trouble.project == "widgets" && trouble.what.contains(why)),
            "{troubles:?}"
        );
    }
}

#[test]
fn a_project_with_no_token_or_no_seed_or_a_token_that_does_not_open_is_a_trouble_and_the_others_are_polled()
 {
    use jidoka_factory_cli::layers::Files as _;
    use jidoka_factory_store::Registry as _;
    use jidoka_secrets::{Secret, Seed, Vault};

    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let vault_of = |seed: &str| {
        Arc::new(Vault::new(Arc::new(
            Seed::new(&[Secret::new(seed)]).unwrap(),
        )))
    };
    let sealing = vault_of("q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4");
    let store = Arc::new(Sqlite::memory().unwrap());
    let project = |id: &str, url: &str, forge: &str, repo: &str| ProjectRow {
        id: id.to_owned(),
        forge: forge.to_owned(),
        url: url.to_owned(),
        repo: repo.to_owned(),
        close_on_completion: true,
        token_last_four: String::new(),
    };
    let seal = |vault: &Vault, id: &str| {
        vault
            .seal(&format!("project/{id}/token"), &Secret::new("secret"))
            .unwrap()
    };
    store
        .set_project(
            &project("widgets", stub.url(), "forgejo", "acme/widgets"),
            Some(&seal(&sealing, "widgets")),
        )
        .unwrap();
    store
        .set_project(
            &project("tokenless", "https://t.example", "forgejo", "a/b"),
            None,
        )
        .unwrap();
    store
        .set_project(
            &project("strange", "https://s.example", "svn", "a/c"),
            Some(&seal(&sealing, "strange")),
        )
        .unwrap();
    store
        .set_project(
            &project("lost", "https://l.example", "forgejo", "a/d"),
            Some(&seal(&vault_of("T6vN0oXb2RiW9hQe3ZkMp7DyAcF5uLj8"), "lost")),
        )
        .unwrap();

    let poller = Poller::from_store(Arc::clone(&store), Some(Arc::clone(&sealing)));
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 1);
    let mut said: Vec<(String, String)> = troubles
        .into_iter()
        .map(|trouble| (trouble.project, trouble.what))
        .collect();
    said.sort();
    assert_eq!(said.len(), 3, "{said:?}");
    assert!(said[0].1.contains("does not open"), "{said:?}");
    assert!(said[1].1.contains("not a Forge kind"), "{said:?}");
    assert!(said[2].1.contains("no token"), "{said:?}");

    // With no seed no token can be opened; and the repository of a Project that is not reached, or not tracked, is no file.
    let blind = Poller::from_store(Arc::clone(&store), None);
    let (registered, troubles) = blind.poll();
    assert_eq!(registered.len(), 0);
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("no secret seed"))
    );
    assert_eq!(poller.projects().read("lost", "x"), Ok(None));
    assert_eq!(poller.projects().read("tokenless", "x"), Ok(None));
    assert_eq!(poller.projects().read("nobody", "x"), Ok(None));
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
    fn open_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        panic!("open_merge_request")
    }
    fn find_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<jidoka_forge::MergeRequest>, jidoka_forge::Error> {
        panic!("find_merge_request")
    }
    fn merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        panic!("merge_request")
    }
    fn mark_ready(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        panic!("mark_ready")
    }
    fn merge(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &str,
        _: jidoka_forge::MergeMethod,
    ) -> Result<(), jidoka_forge::Error> {
        panic!("merge")
    }
    fn list_comments(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<jidoka_forge::Comment>, jidoka_forge::Error> {
        panic!("list_comments")
    }
    fn update_comment(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: u64,
        _: &str,
    ) -> Result<(), jidoka_forge::Error> {
        panic!("update_comment")
    }
    fn repo_rules(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<jidoka_forge::RepoRules, jidoka_forge::Error> {
        panic!("repo_rules")
    }
    fn check_runs(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Vec<jidoka_forge::CheckRun>, jidoka_forge::Error> {
        panic!("check_runs")
    }
    fn merge_request_files(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<String>, jidoka_forge::Error> {
        panic!("merge_request_files")
    }
    fn branch_head_tree(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<String>, jidoka_forge::Error> {
        panic!("branch_head_tree")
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
    let project = Project::new("widgets", "forgejo", repo, Box::new(Panicking));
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
fn projects_issue_body_returns_open_issue_body_or_none_on_missing_or_error() {
    use jidoka_factory_cli::layers::Files;

    let dir = Dir::new("issue-body");
    let stub = Stub::start(forgejo);
    let mut with_body = issue("has body", true);
    with_body.body = "Full specification text.".to_owned();
    stub.model().add(with_body);
    stub.model().add(issue("empty body", true));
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
        files.issue_body("widgets", 1).as_deref(),
        Some("Full specification text.")
    );
    assert_eq!(files.issue_body("widgets", 2), None);
    assert_eq!(files.issue_body("unknown", 1), None);
    stub.model().reject = true;
    assert_eq!(files.issue_body("widgets", 1), None);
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

fn advertise_triage(store: &Sqlite, host: &str) {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, SubscriptionId};
    use jidoka_factory_store::{Advertisement, AgentPin};
    let kind = AgentKind::ClaudeCode;
    store
        .set_agent_pins(
            &[AgentPin {
                agent: kind.name().to_owned(),
                tool: kind.mise_tool().to_owned(),
                version: "2.1.358".to_owned(),
            }],
            1,
        )
        .unwrap();
    let ad = Advertisement {
        revision: Some(1),
        kinds: vec![kind.name().to_owned()],
        hosts: Some(vec![("0".to_owned(), 1, None), (host.to_owned(), 1, None)]),
        capabilities: Some(vec![Capability {
            outpost: "o1".to_owned(),
            host: host.to_owned(),
            kind,
            model: "sonnet".to_owned(),
            subscription: SubscriptionId::new("one"),
        }]),
        ..Advertisement::default()
    };
    assert!(store.advertise("o1", &ad).unwrap());
}

#[test]
fn triage_waits_for_subscription_quota_without_registering_the_issue() {
    use jidoka_domain::strategy::{QuotaReport, SubscriptionId};
    use jidoka_factory_store::{Quotas, RoleCandidate, RoleSetting};

    let dir = Dir::new("triage-quota");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    advertise_triage(&store, "a");
    store
        .set_role_setting(
            "global",
            "triage",
            &RoleSetting {
                candidates: Some(vec![RoleCandidate {
                    kind: "claude-code".to_owned(),
                    model: "sonnet".to_owned(),
                    effort: None,
                    subscription: None,
                    max_utilization_pct: Some(85),
                }]),
                ..RoleSetting::default()
            },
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
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o1".to_owned()]);
    let quota = |utilization_pct, reported_at_ms| QuotaReport {
        subscription: SubscriptionId::new("one"),
        utilization_pct,
        window: "5h".to_owned(),
        resets_at_ms: Some(i64::MAX),
        cooldown_until_ms: None,
        reported_at_ms,
    };
    store.upsert_quotas(&[quota(100, 1)]).unwrap();
    let (registered, troubles) = poller.poll();
    assert_eq!(registered, []);
    assert!(store.issue("widgets#1").unwrap().is_none());
    assert!(
        troubles.iter().any(|trouble| trouble.what.contains("quota")
            && trouble.what.contains(&i64::MAX.to_string())),
        "{troubles:?}"
    );

    store.upsert_quotas(&[quota(1, 2)]).unwrap();
    let (registered, troubles) = poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert_eq!(registered.first().unwrap().number, 1);
}

#[test]
fn the_triage_worker_goes_on_a_host_that_takes_it_and_its_issue_waits_when_none_does() {
    use jidoka_factory_store::Fleet;
    let dir = Dir::new("triage-host");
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
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    // o0 has no Hosts. Of o1's Hosts only the second has the required capability.
    advertise_triage(&store, "a");
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o0".to_owned(), "o1".to_owned()]);
    let (registered, troubles) = poller.poll();
    assert_eq!((registered.len(), troubles.len()), (1, 0));
    let bound = store.bound().unwrap();
    assert_eq!(
        bound
            .iter()
            .map(|bound| (bound.outpost.as_str(), bound.host.as_deref()))
            .collect::<Vec<_>>(),
        [("o1", Some("a"))]
    );
    assert_eq!(
        store.routed_to(jidoka_factory_store::CommandId(1)).unwrap(),
        None
    );

    // The Host holds the first Worker, so the next issue waits rather than using the other Host.
    stub.model().add(issue("second", true));
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert!(troubles[0].what.contains("takes new work"), "{troubles:?}");
    store.set_agent_pins(&[], 3).unwrap();
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert!(troubles[0].what.contains("claude-code"), "{troubles:?}");
    assert_eq!(store.bound().unwrap(), bound);
}

#[test]
fn triage_uses_the_first_candidate_with_room_across_outposts() {
    use jidoka_domain::agent::AgentKind;
    use jidoka_domain::strategy::{Capability, SubscriptionId};
    use jidoka_factory_store::{Advertisement, AgentPin, Fleet, RoleCandidate, RoleSetting};

    let dir = Dir::new("triage-candidates");
    let stub = Stub::start(forgejo);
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
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o1".to_owned(), "o2".to_owned()]);
    let kinds = [AgentKind::ClaudeCode, AgentKind::Codex];
    store
        .set_agent_pins(
            &kinds.map(|kind| AgentPin {
                agent: kind.name().to_owned(),
                tool: kind.mise_tool().to_owned(),
                version: "1.2.3".to_owned(),
            }),
            1,
        )
        .unwrap();
    store
        .set_role_setting(
            "global",
            "triage",
            &RoleSetting {
                candidates: Some(
                    kinds
                        .map(|kind| RoleCandidate {
                            kind: kind.name().to_owned(),
                            model: "model".to_owned(),
                            effort: None,
                            subscription: None,
                            max_utilization_pct: None,
                        })
                        .into(),
                ),
                ..RoleSetting::default()
            },
        )
        .unwrap();
    for (outpost, kind) in [("o1", AgentKind::Codex), ("o2", AgentKind::ClaudeCode)] {
        assert!(
            store
                .advertise(
                    outpost,
                    &Advertisement {
                        revision: Some(1),
                        kinds: vec![kind.name().to_owned()],
                        hosts: Some(vec![("a".to_owned(), 1, None)]),
                        capabilities: Some(vec![Capability {
                            outpost: outpost.to_owned(),
                            host: "a".to_owned(),
                            kind,
                            model: "model".to_owned(),
                            subscription: SubscriptionId::new("sub"),
                        }]),
                        ..Advertisement::default()
                    }
                )
                .unwrap()
        );
    }
    for (number, outpost, kind) in [
        (1, "o2", AgentKind::ClaudeCode),
        (2, "o1", AgentKind::Codex),
    ] {
        let (registered, troubles) = poller.poll();
        assert_eq!(registered.len(), 1, "{troubles:?}");
        let worker = jidoka_factory_store::WorkerId(format!("triage-widgets-{number}"));
        let target = store
            .bound()
            .unwrap()
            .into_iter()
            .find(|bound| bound.worker == worker)
            .unwrap();
        assert_eq!(target.outpost, outpost);
        let brief = jidoka_factory_cli::brief::build(
            &*store,
            &jidoka_factory_cli::layers::NoFiles,
            &worker,
        )
        .unwrap()
        .unwrap();
        assert_eq!(brief.kind, kind);
        if number == 1 {
            stub.model().add(issue("second", true));
        }
    }
}

#[test]
fn a_triage_wait_names_the_failure_that_withheld_its_kind() {
    use jidoka_factory_store::{Event, Failures};

    let dir = Dir::new("triage-cli");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("first", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    advertise_triage(&store, "a");
    store
        .accept_events(
            "o1",
            &[Event {
                seq: 1,
                at: 2,
                kind: "provisioned".to_owned(),
                body: json!({
                    "kind": "provisioned", "host": "a", "agent": "claude-code", "revision": 1,
                    "tool": "claude", "version": "2.1.358", "outcome": "cli_failed",
                    "duration_ms": 400, "flag": "--permission-mode"
                })
                .to_string(),
            }],
        )
        .unwrap();
    let id = store
        .provisioning_failure("o1", "claude-code")
        .unwrap()
        .unwrap();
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
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains(&format!("Failure {}", id.0))),
        "{troubles:?}"
    );
}

fn triage_done(
    seq: i64,
    outcome: &str,
) -> jidoka_protocol::client::jidoka_link::report_events::Request {
    use jidoka_protocol::client::jidoka_link::report_events;
    use jidoka_protocol::types as wire;

    report_events::Request {
        body: wire::EventBatch {
            events: vec![wire::Event {
                seq: wire::Cursor(seq),
                at: "2026-11-22T00:00:00Z".to_owned(),
                body: wire::EventBody::AgentDone(
                    serde_json::from_value(json!({
                        "kind": "agent_done",
                        "worker": "triage-widgets-1",
                        "outcome": outcome
                    }))
                    .unwrap(),
                ),
            }],
        },
    }
}

fn stale_triage_placement_is_refused(store: &Sqlite) {
    use jidoka_factory_store::{Error, Fleet, HostPlacement, Issue, WorkerId};

    assert!(matches!(
        store.adopt_placed_issue(
            &Issue {
                project: "widgets".to_owned(),
                number: 2,
                title: "second".to_owned(),
            },
            "triage",
            &WorkerId("triage-widgets-2".to_owned()),
            HostPlacement {
                outpost: "o1",
                host: "a",
                kind: jidoka_domain::agent::AgentKind::ClaudeCode,
                fast_after: 0,
            },
            0,
        ),
        Err(Error::NoHost)
    ));
    assert!(store.issue("widgets#2").unwrap().is_none());
}

#[tokio::test]
async fn pending_and_refused_done_keep_the_slot_and_acceptance_transfers_it() {
    use jidoka_domain::pipeline::{Next, Outcome, Pipeline, Step, StepName};
    use jidoka_factory_cli::{drive::Driver, service::Service};
    use jidoka_factory_store::{Fleet, HostVitals, project_scope};
    use jidoka_protocol::client::jidoka_link::Api;

    let dir = Dir::new("one-slot-done");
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
    let store = Arc::new(Sqlite::memory().unwrap());
    let pipeline = Pipeline::new(vec![Step {
        name: StepName("plan".to_owned()),
        role: "planner".to_owned(),
        optional: false,
        factory_merge: false,
        routes: [(Outcome("done".to_owned()), Next::End)].into(),
    }])
    .unwrap();
    store
        .set_pipeline(&project_scope("widgets"), "plan-only", Some(&pipeline))
        .unwrap();
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    let advertise = |vitals| {
        store
            .set_hosts_with_vitals("o1", &[("a".to_owned(), 1, vitals)])
            .unwrap();
    };
    advertise(None);
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let outposts = vec!["o1".to_owned()];
    let poller =
        Poller::new(Arc::clone(&store), projects(&list).unwrap()).with_outposts(outposts.clone());
    let service = Service::new(Arc::clone(&store), "o1".to_owned());
    let driver = || Driver::new(Arc::clone(&store), outposts.clone());
    assert_eq!(poller.poll().0.len(), 1);
    stub.model().add(issue("second", true));
    let cannot_register = || {
        let (registered, troubles) = poller.poll();
        assert_eq!(registered, Vec::new());
        assert!(troubles[0].what.contains("takes new work"), "{troubles:?}");
        assert!(store.issue("widgets#2").unwrap().is_none());
    };

    service
        .report_events(triage_done(1, "not-a-pipeline"))
        .await
        .unwrap();
    assert_eq!(store.done_decision("o1", 1).unwrap(), None);
    cannot_register();
    let driver_before_restart = driver();
    assert!(driver_before_restart.pass().1.is_none());
    assert_eq!(store.done_decision("o1", 1).unwrap(), Some(false));
    cannot_register();

    service
        .report_events(triage_done(2, "plan-only"))
        .await
        .unwrap();
    cannot_register();
    advertise(Some(HostVitals {
        avail_ram_mb: Some(1),
        ..HostVitals::default()
    }));
    let (skipped, error) = driver_before_restart.pass();
    assert!(error.is_none(), "{error:?}");
    assert!(skipped[0].why.contains("host_pressured:"), "{skipped:?}");
    assert_eq!(store.done_decision("o1", 2).unwrap(), None);
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 1);
    assert_eq!(store.bound().unwrap().len(), 1);

    advertise(None);
    cannot_register();
    let (skipped, error) = driver().pass();
    assert!(
        error.is_none() && skipped.is_empty(),
        "{error:?} {skipped:?}"
    );
    assert_eq!(store.done_decision("o1", 2).unwrap(), Some(true));
    let planner = store.commands_after(1, 10).unwrap().remove(0);
    assert_eq!(planner.key.role, "planner");
    assert!(
        store
            .bound()
            .unwrap()
            .iter()
            .any(|bound| bound.worker == planner.worker && bound.host.as_deref() == Some("a"))
    );
    cannot_register();

    stale_triage_placement_is_refused(&store);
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
    let issue_json = |number: u64, issue: &ModelIssue| {
        json!({
            "number": number,
            "title": issue.title,
            "body": issue.body,
            "state": if issue.open { "open" } else { "closed" },
            "labels": issue.labels.iter().map(|name| json!({"name": name})).collect::<Vec<_>>(),
        })
    };
    let path = request.path.split('?').next().unwrap();
    let base = "/api/v1/repos/acme/widgets";
    match (request.method.as_str(), path.strip_prefix(base).unwrap()) {
        ("GET", "/issues") => {
            let open: Vec<Value> = model
                .issues
                .iter()
                .filter(|(_, issue)| issue.open)
                .map(|(&number, issue)| issue_json(number, issue))
                .collect();
            let page: usize = request.path.split("page=").nth(1).unwrap().parse().unwrap();
            ok(Value::Array(if page == 1 { open } else { vec![] }))
        }
        ("GET", path) if path.starts_with("/issues/") => {
            let number = path.strip_prefix("/issues/").unwrap().parse().unwrap();
            model.issues.get(&number).map_or_else(
                || Reply {
                    status: 404,
                    body: json!({"message": "not found"}),
                },
                |issue| ok(issue_json(number, issue)),
            )
        }
        ("GET", "") => ok(json!({"default_branch": "main", "allow_merge_commits": true})),
        ("GET", "/labels" | "/pulls") => ok(json!([])),
        ("GET", p) if p.starts_with("/branches/") || p.starts_with("/branch_protections/") => {
            Reply {
                status: 404,
                body: json!({"message": "not found"}),
            }
        }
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

fn non_merge_pipeline() -> jidoka_domain::pipeline::Pipeline {
    jidoka_factory_cli::pipelines::parse(
        "[[steps]]\nname = 'plan'\nrole = 'planner'\nends = ['planned']",
    )
    .unwrap()
}

// r[verify adr-0003]
#[test]
fn an_issue_whose_pipeline_completed_is_labelled_and_closed_on_the_forge() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use jidoka_domain::pipeline::{State, StepName};
    use jidoka_factory_store::{Advance, CourseRow, Merges};

    let dir = Dir::new("completed");
    let merge_writes = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&merge_writes);
    let stub = Stub::start(move |model, request| {
        if request.method == "POST" && request.path.ends_with("/merge") {
            counted.fetch_add(1, Ordering::SeqCst);
            return Reply {
                status: 500,
                body: json!({}),
            };
        }
        forgejo_that_writes(model, request)
    });
    {
        let mut model = stub.model();
        model.add(issue("running", true));
        model.add(issue("done", true));
        model.add(issue("done and closed by a User", true));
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
    assert_eq!(poller.poll().0.len(), 3);
    let course = |issue: &str, state: State| Advance {
        issue: issue.to_owned(),
        course: CourseRow {
            legacy: false,
            pipeline: "planning".to_owned(),
            definition: non_merge_pipeline(),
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
    let closed = course("widgets#3", State::Completed);
    store.advance("o1", 0, Some(&closed), 3).unwrap();
    stub.model().issues.get_mut(&3).unwrap().open = false;

    let (registered, troubles) = poller.poll();
    assert_eq!((registered.len(), troubles.len()), (0, 0), "{troubles:?}");
    {
        let model = stub.model();
        assert!(model.issues[&1].open, "a Course under way leaves its issue");
        assert_eq!(model.issues[&1].labels, Vec::<String>::new());
        assert!(!model.issues[&2].open);
        assert_eq!(model.issues[&2].labels, ["completed"]);
        assert_eq!(model.issues[&3].labels, ["completed"]);
    }
    assert_eq!(merge_writes.load(Ordering::SeqCst), 0);

    let finalized = store.merge_progress(&closed.issue).unwrap();
    assert!(finalized.finalized);
    store.advance("o1", 0, Some(&closed), 4).unwrap();
    assert_eq!(store.merge_progress(&closed.issue).unwrap(), finalized);
}

#[test]
fn what_could_not_be_written_to_the_forge_is_written_at_the_next_poll() {
    use jidoka_domain::pipeline::State;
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
                    legacy: false,
                    pipeline: "planning".to_owned(),
                    definition: non_merge_pipeline(),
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
    use jidoka_domain::pipeline::State;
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
                    legacy: false,
                    pipeline: "planning".to_owned(),
                    definition: non_merge_pipeline(),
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

    configured["close_on_completion"] = json!(true);
    let closing = Poller::new(store, projects(&json!([configured]).to_string()).unwrap());
    assert_eq!(closing.poll().1.len(), 0);
    assert!(!stub.model().issues[&1].open);
    assert_eq!(stub.model().issues[&1].labels, ["completed"]);
    assert_eq!(
        writes.load(std::sync::atomic::Ordering::SeqCst),
        written + 1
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
    fn open_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        unreachable!()
    }
    fn find_merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Option<jidoka_forge::MergeRequest>, jidoka_forge::Error> {
        unreachable!()
    }
    fn merge_request(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<jidoka_forge::MergeRequest, jidoka_forge::Error> {
        unreachable!()
    }
    fn mark_ready(&self, _: &jidoka_forge::Repo, _: u64) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn merge(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: &str,
        _: jidoka_forge::MergeMethod,
    ) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn list_comments(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<jidoka_forge::Comment>, jidoka_forge::Error> {
        unreachable!()
    }
    fn update_comment(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
        _: u64,
        _: &str,
    ) -> Result<(), jidoka_forge::Error> {
        unreachable!()
    }
    fn repo_rules(
        &self,
        _: &jidoka_forge::Repo,
    ) -> Result<jidoka_forge::RepoRules, jidoka_forge::Error> {
        unreachable!()
    }
    fn check_runs(
        &self,
        _: &jidoka_forge::Repo,
        _: &str,
    ) -> Result<Vec<jidoka_forge::CheckRun>, jidoka_forge::Error> {
        unreachable!()
    }
    fn merge_request_files(
        &self,
        _: &jidoka_forge::Repo,
        _: u64,
    ) -> Result<Vec<String>, jidoka_forge::Error> {
        unreachable!()
    }
    fn branch_head_tree(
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
            Project::new("widgets", "forgejo", repo(), forge()).at("https://forge.example"),
            Project::new("gadgets", "forgejo", repo(), forge()),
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
                "forgejo",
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
            "forgejo",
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

#[test]
fn existing_forge_issues_wait_for_a_registered_host_before_creating_a_worker() {
    let dir = Dir::new("waiting-for-enrolment");
    let stub = Stub::start(forgejo);
    stub.model().add(issue("already open", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    let list = json!([config(
        &dir,
        "forgejo",
        stub.url(),
        "acme/widgets",
        "widgets"
    )])
    .to_string();
    let outposts = jidoka_factory_cli::outposts::Outposts::default();
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap()).registered_by(outposts);
    let (registered, troubles) = poller.poll();
    assert_eq!(registered, []);
    assert_eq!(store.commands_after(0, 100).unwrap(), Vec::new());
    assert!(
        troubles
            .iter()
            .any(|trouble| trouble.what.contains("no Host")),
        "{troubles:?}"
    );
}

#[test]
fn pressured_host_holds_triage_registration_with_typed_wait() {
    use jidoka_factory_store::Fleet as _;
    let dir = Dir::new("pressured-host");
    let stub = Stub::start(|model, request| {
        match request
            .path
            .strip_prefix("/api/v1/repos/acme/widgets/contents/")
        {
            Some(path) => jidoka_forge_conformance::file_reply(model, path),
            None => forgejo(model, request),
        }
    });
    stub.model().add(issue("Fix it", true));
    let store = Arc::new(Sqlite::memory().unwrap());
    store.set_kinds("o1", &["claude-code".to_owned()]).unwrap();
    store
        .set_hosts_with_vitals(
            "o1",
            &[(
                "h1".to_owned(),
                2,
                Some(jidoka_factory_store::HostVitals {
                    avail_ram_mb: Some(128),
                    free_disk_mb: Some(10_000),
                    cpu_load_pct: Some(20),
                }),
            )],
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
    let poller = Poller::new(Arc::clone(&store), projects(&list).unwrap())
        .with_outposts(vec!["o1".to_owned()]);
    let (registered, troubles) = poller.poll();
    assert_eq!(registered.len(), 0);
    assert!(
        troubles
            .iter()
            .any(|t| t.what.contains("host_pressured:") && t.what.contains("h1")),
        "expected host_pressured trouble naming h1: {troubles:?}"
    );
}

/// A store that cannot say which Projects the Factory tracks.
struct Gone;

fn gone() -> jidoka_factory_store::Error {
    jidoka_factory_store::Error::Storage("the database is gone".to_owned())
}

impl jidoka_factory_store::Registry for Gone {
    fn keep_secret(
        &self,
        _: &str,
        _: &jidoka_factory_store::Sealed,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn settings(&self) -> Result<jidoka_factory_store::Settings, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_settings(
        &self,
        _: &jidoka_factory_store::Settings,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn sign_in_forges(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn forge_identities(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ForgeIdentity>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn has_sign_in_forge_history(&self) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_sign_in_forge(
        &self,
        _: &jidoka_factory_store::ForgeRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn remove_sign_in_forge(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn projects(&self) -> Result<Vec<ProjectRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_project(
        &self,
        _: &ProjectRow,
        _: Option<&jidoka_factory_store::Sealed>,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn remove_project(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn secret(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::Sealed>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn rewrap_secrets(
        &self,
        _: &str,
        _: &dyn Fn(
            &str,
            &jidoka_factory_store::Sealed,
        )
            -> Result<jidoka_factory_store::Sealed, jidoka_factory_store::SecretError>,
    ) -> Result<usize, jidoka_factory_store::Error> {
        Err(gone())
    }
}

#[test]
fn a_store_that_cannot_say_which_projects_are_tracked_is_a_trouble_and_tracks_none() {
    use jidoka_factory_cli::poll::tracking;

    let tracked = tracking(Arc::new(Gone), None);
    let (projects, troubles) = tracked.projects();
    assert_eq!(projects.len(), 0);
    assert_eq!(troubles.len(), 1);
    assert!(
        troubles
            .first()
            .unwrap()
            .trouble
            .what
            .contains("the database is gone")
    );
    assert!(tracked.project("widgets").is_none());
}

impl jidoka_factory_store::Fleet for Gone {
    fn set_hosts(&self, _: &str, _: &[(String, u32)]) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn hosts(&self) -> Result<Vec<jidoka_factory_store::HostRow>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_hosts_with_vitals(
        &self,
        _: &str,
        _: &[(String, u32, Option<jidoka_factory_store::HostVitals>)],
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn set_fault(
        &self,
        _: &str,
        _: &str,
        _: Option<i64>,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn bind(
        &self,
        _: &jidoka_factory_store::WorkerId,
        _: &str,
        _: &str,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn adopt_placed_issue(
        &self,
        _: &jidoka_factory_store::Issue,
        _: &str,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::CommandId>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn replace_on_host(
        &self,
        _: &jidoka_factory_store::Key,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::WorkerId,
        _: jidoka_factory_store::HostPlacement<'_>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn refresh_worker(
        &self,
        _: &jidoka_factory_store::Key,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::WorkerId,
        _: &jidoka_factory_store::CourseRow,
        _: jidoka_factory_store::OutpostPlacement<'_>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn bound(&self) -> Result<Vec<jidoka_factory_store::Bound>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn commands_for(
        &self,
        _: &str,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn pending_project_commands(
        &self,
        _: Option<&str>,
        _: u64,
        _: u64,
        _: u32,
    ) -> Result<Vec<jidoka_factory_store::Stored>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn routed_to(
        &self,
        _: jidoka_factory_store::CommandId,
    ) -> Result<Option<String>, jidoka_factory_store::Error> {
        Err(gone())
    }
}

impl jidoka_factory_store::Managers for Gone {
    fn live_requests(
        &self,
        _: i64,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn end_request(&self, _: &str) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn open_request(
        &self,
        _: &jidoka_factory_store::ManagerRequest,
    ) -> Result<(), jidoka_factory_store::Error> {
        Err(gone())
    }
    fn manager_request(
        &self,
        _: &str,
    ) -> Result<Option<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn pending_requests(
        &self,
    ) -> Result<Vec<jidoka_factory_store::ManagerRequest>, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn answer_request(
        &self,
        _: &str,
        _: Option<jidoka_auth::UserId>,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn issue_token(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<bool, jidoka_factory_store::Error> {
        Err(gone())
    }
    fn manager_of(
        &self,
        _: &str,
        _: &str,
        _: i64,
    ) -> Result<Option<jidoka_factory_store::Manager>, jidoka_factory_store::Error> {
        Err(gone())
    }
}

#[test]
fn poller_from_store_reuses_github_etag_cache_until_row_or_token_changes() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::Mutex;

    use jidoka_factory_store::Registry as _;
    use jidoka_secrets::{Secret, Seed, Vault};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_server = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming().take(3) {
            let mut stream = stream.unwrap();
            let mut buf = [0u8; 4096];
            let read = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..read]);
            let inm = req.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("if-none-match")
                    .then(|| value.trim().to_owned())
            });
            let hit = inm.as_deref() == Some("W/\"v1\"");
            seen_server.lock().unwrap().push(inm);
            let reply = if hit {
                "HTTP/1.1 304 Not Modified\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_owned()
            } else {
                let body = r#"[{"number":1,"title":"one","body":"","state":"open","labels":[]}]"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: W/\"v1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });

    let store = Arc::new(Sqlite::memory().unwrap());
    let sealing = Arc::new(Vault::new(Arc::new(
        Seed::new(&[Secret::new("M4jQ8wRp2YvK9nLx5TbHd3ZsCf6gNu1A")]).unwrap(),
    )));
    let row = ProjectRow {
        id: "widgets".to_owned(),
        forge: "github".to_owned(),
        url,
        repo: "acme/widgets".to_owned(),
        close_on_completion: true,
        token_last_four: String::new(),
    };
    let seal = || {
        sealing
            .seal("project/widgets/token", &Secret::new("secret"))
            .unwrap()
    };
    store.set_project(&row, Some(&seal())).unwrap();
    let poller = Poller::from_store(Arc::clone(&store), Some(Arc::clone(&sealing)));

    let (first, troubles) = poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert_eq!(first.len(), 1);

    let (second, troubles) = poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert_eq!(second.len(), 0);

    // Re-sealing the token produces a new ciphertext, invalidating the cached adapter.
    store.set_project(&row, Some(&seal())).unwrap();
    let (_, troubles) = poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");

    let headers = seen.lock().unwrap().clone();
    assert_eq!(headers, vec![None, Some("W/\"v1\"".to_owned()), None]);
}

const DEPLOY_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAICAgICAgICAgICAgICAgICAgICAgICAgICAgICAgIC";
const MIRROR_URL: &str = "ssh://git@forge.example/acme/widgets.git";
const MIRROR_HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";

struct DeployKeys {
    native: Option<Value>,
    create_status: u16,
    delete_status: u16,
    seen: Vec<&'static str>,
}

impl DeployKeys {
    fn answer(&mut self, model: &mut Model, request: &Request) -> Reply {
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some("token secret")
        );
        let (status, body) = match (request.method.as_str(), request.path.as_str()) {
            ("GET", "/api/v1/repos/acme/widgets/keys?limit=50&page=1") => {
                self.seen.push("find");
                let body = match &self.native {
                    Some(key) => json!([key]),
                    None => json!([]),
                };
                (200, body)
            }
            ("GET", "/api/v1/repos/acme/widgets/keys?limit=50&page=2") => (200, json!([])),
            ("POST", "/api/v1/repos/acme/widgets/keys") => {
                self.seen.push("create");
                assert_eq!(
                    request.body.get("key").and_then(Value::as_str),
                    Some(DEPLOY_KEY)
                );
                assert_eq!(
                    request.body.get("read_only").and_then(Value::as_bool),
                    Some(false)
                );
                assert!(
                    request
                        .body
                        .get("title")
                        .and_then(Value::as_str)
                        .is_some_and(|title| title.starts_with("jidoka-"))
                );
                if matches!(self.create_status, 201 | 502) {
                    assert!(self.native.is_none(), "a deploy key was created twice");
                    let mut created = request.body.clone();
                    created
                        .as_object_mut()
                        .unwrap()
                        .insert("id".to_owned(), json!(17));
                    self.native = Some(created);
                }
                let body = match self.create_status {
                    201 => self.native.clone().unwrap(),
                    403 => json!({"message": "refused token secret"}),
                    _ => json!({}),
                };
                (self.create_status, body)
            }
            ("DELETE", "/api/v1/repos/acme/widgets/keys/17") => {
                self.seen.push("delete");
                let status = if self.native.is_none() {
                    404
                } else {
                    if matches!(self.delete_status, 204 | 502) {
                        self.native = None;
                    }
                    self.delete_status
                };
                (status, json!({}))
            }
            _ => {
                self.seen.push("issues");
                return forgejo(model, request);
            }
        };
        Reply { status, body }
    }
}

struct ForgeKeyPoll {
    store: Arc<Sqlite>,
    poller: Poller<Sqlite>,
    forge: Arc<std::sync::Mutex<DeployKeys>>,
    vault: Arc<jidoka_secrets::Vault>,
    stub: Stub,
}

impl ForgeKeyPoll {
    fn new() -> Self {
        Self::configured(true)
    }

    fn configured(has_credential: bool) -> Self {
        use jidoka_auth::{Access, Account, ProjectId};
        use jidoka_factory_store::{ForgeSsh, People as _, Registry as _};
        use jidoka_secrets::{Secret, Seed, Vault};

        let forge = Arc::new(std::sync::Mutex::new(DeployKeys {
            native: None,
            create_status: 201,
            delete_status: 204,
            seen: Vec::new(),
        }));
        let serving = Arc::clone(&forge);
        let stub =
            Stub::start(move |model, request| serving.lock().unwrap().answer(model, request));
        let store = Arc::new(Sqlite::memory().unwrap());
        let vault = Arc::new(Vault::new(Arc::new(
            Seed::new(&[Secret::new("q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4")]).unwrap(),
        )));
        let token = has_credential.then(|| Self::credential(&vault));
        store
            .set_project_with_ssh(
                &ProjectRow {
                    id: "widgets".to_owned(),
                    forge: "forgejo".to_owned(),
                    url: stub.url().to_owned(),
                    repo: "acme/widgets".to_owned(),
                    close_on_completion: true,
                    token_last_four: String::new(),
                },
                token.as_ref(),
                Some(&ForgeSsh {
                    url: MIRROR_URL.to_owned(),
                    host_keys: vec![MIRROR_HOST_KEY.to_owned()],
                }),
            )
            .unwrap();
        store
            .change_directory(
                &[("forgejo".to_owned(), "root".to_owned())],
                1,
                "enrol a writer's Outpost",
                &mut |directory| {
                    let account = |name: &str| Account {
                        forge: "forgejo".to_owned(),
                        id: name.to_owned(),
                        username: name.to_owned(),
                    };
                    let root = directory.forge_sign_in(&account("root"), 1)?;
                    directory.invite(root, "forgejo", "writer", 1_000)?;
                    let writer = directory.forge_sign_in(&account("writer"), 2)?;
                    let widgets = ProjectId("widgets".to_owned());
                    directory.adopt(root, &widgets)?;
                    directory.grant(root, &widgets, writer, Access::Write)?;
                    directory.register_outpost(writer, "o1")
                },
            )
            .unwrap();
        let poller = Poller::from_store(Arc::clone(&store), Some(Arc::clone(&vault)));
        Self {
            store,
            poller,
            forge,
            vault,
            stub,
        }
    }

    fn credential(vault: &jidoka_secrets::Vault) -> jidoka_factory_store::Sealed {
        vault
            .seal(
                "project/widgets/token",
                &jidoka_secrets::Secret::new("secret"),
            )
            .unwrap()
    }

    fn withdraw(&self, unregister: bool) {
        use jidoka_auth::{Access, ProjectId, UserId};
        use jidoka_factory_store::People as _;

        self.store
            .change_directory(&[], 3, "withdraw routing", &mut |directory| {
                let writer = UserId(2);
                if unregister {
                    directory.remove_outpost(writer, "o1")
                } else {
                    directory.grant(
                        UserId(1),
                        &ProjectId("widgets".to_owned()),
                        writer,
                        Access::Read,
                    )
                }
            })
            .unwrap();
    }

    async fn offer(&self) -> jidoka_protocol::types::ForgeKeyStatus {
        use jidoka_factory_cli::service::Service;
        use jidoka_protocol::client::jidoka_link::{Api, offer_forge_key};
        use jidoka_protocol::types::ForgeKeyOffer;

        Service::new(Arc::clone(&self.store), "o1".to_owned())
            .offer_forge_key(offer_forge_key::Request {
                project: "widgets".to_owned(),
                body: ForgeKeyOffer {
                    public_key: DEPLOY_KEY.to_owned(),
                },
            })
            .await
            .unwrap()
    }

    fn take_seen(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.forge.lock().unwrap().seen)
    }
}

#[tokio::test]
async fn deploy_key_failure_is_recovered_by_finding_the_key_after_a_lost_create_reply() {
    use jidoka_factory_store::{FailureId, Failures, Registry as _, Thing};

    let world = ForgeKeyPoll::new();
    assert!(!world.offer().await.ready);
    world.forge.lock().unwrap().create_status = 403;
    let (_, troubles) = world.poller.poll();
    assert_eq!(world.take_seen(), ["find", "create", "issues"]);
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    let why = &troubles.first().unwrap().what;
    assert!(why.contains("deploy keys"), "{troubles:?}");
    assert!(!why.contains("secret"), "{troubles:?}");
    let open = || world.store.failures(None, true, FailureId(0), 10).unwrap();
    let failures = open();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].1.kind, "forge_key_registration");
    assert_eq!(failures[0].1.subject.thing, Thing::Forge);
    assert_eq!(failures[0].1.subject.seen_by.as_deref(), Some("widgets"));
    assert!(!world.offer().await.ready);

    // The Forge committed the write, but the gateway did not return its receipt.
    world.forge.lock().unwrap().create_status = 502;
    let (_, troubles) = world.poller.poll();
    assert_eq!(world.take_seen(), ["find", "create", "issues"]);
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    assert_eq!(open().len(), 1);
    assert_eq!(world.store.forge_keys("widgets").unwrap()[0].forge_id, None);
    assert!(!world.offer().await.ready);

    let (_, troubles) = world.poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert_eq!(world.take_seen(), ["find", "issues"]);
    let ready = world.offer().await;
    assert!(ready.ready);
    assert_eq!(ready.route.ssh_url, MIRROR_URL);
    assert_eq!(
        ready.route.known_hosts,
        format!("forge.example {MIRROR_HOST_KEY}\n")
    );
    assert_eq!(
        world.store.forge_keys("widgets").unwrap()[0].forge_id,
        Some(17)
    );
    assert_eq!(open(), Vec::new());
}

// r[verify adr-0016]
#[tokio::test]
async fn a_disconnected_outposts_key_is_revoked_after_unregistration_or_loss_of_write_access() {
    use jidoka_factory_store::Registry as _;

    for unregister in [false, true] {
        let world = ForgeKeyPoll::new();
        assert!(!world.offer().await.ready);
        assert_eq!(world.take_seen(), Vec::<&str>::new());
        let (_, troubles) = world.poller.poll();
        assert!(troubles.is_empty(), "{troubles:?}");
        assert_eq!(world.take_seen(), ["find", "create", "issues"]);
        assert!(world.offer().await.ready);
        assert_eq!(world.take_seen(), Vec::<&str>::new());

        let keys = || world.store.forge_keys("widgets").unwrap();
        // A saved native id does not establish which key the Forge now serves at that id.
        world
            .store
            .record_forge_key(keys().first().unwrap(), 99)
            .unwrap();
        world.withdraw(unregister);

        // A Forge can hide denied deletion as 404. The matching key is still present.
        world.forge.lock().unwrap().delete_status = 404;
        let (_, troubles) = world.poller.poll();
        assert_eq!(troubles.len(), 1, "{troubles:?}");
        assert_eq!(world.take_seen(), ["find", "delete", "find", "issues"]);
        assert!(world.forge.lock().unwrap().native.is_some());
        assert_eq!(keys().len(), 1);
        assert!(keys().first().unwrap().revoking);

        world.forge.lock().unwrap().delete_status = 502;
        let (_, troubles) = world.poller.poll();
        assert_eq!(troubles.len(), 1, "{troubles:?}");
        assert_eq!(world.take_seen(), ["find", "delete", "issues"]);
        assert!(world.forge.lock().unwrap().native.is_none());
        assert_eq!(keys().len(), 1);

        let (_, troubles) = world.poller.poll();
        assert!(troubles.is_empty(), "{troubles:?}");
        assert_eq!(world.take_seen(), ["find", "issues"]);
        assert_eq!(keys(), Vec::new());
    }
}

#[tokio::test]
async fn revocation_finds_a_read_only_key_whose_creation_was_not_confirmed() {
    use jidoka_factory_store::{FailureId, Failures as _, Registry as _};

    let world = ForgeKeyPoll::new();
    assert!(!world.offer().await.ready);
    world.forge.lock().unwrap().create_status = 502;
    let (_, troubles) = world.poller.poll();
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    let keys = || world.store.forge_keys("widgets").unwrap();
    assert_eq!(keys().first().unwrap().forge_id, None);
    world.forge.lock().unwrap().native.as_mut().unwrap()["read_only"] = json!(true);

    let (_, troubles) = world.poller.poll();
    assert!(
        troubles.first().unwrap().what.contains("read-only"),
        "{troubles:?}"
    );
    assert!(!world.offer().await.ready);
    world.withdraw(true);

    let (_, troubles) = world.poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert!(world.forge.lock().unwrap().native.is_none());
    assert_eq!(keys(), Vec::new());
    assert_eq!(
        world
            .store
            .failures(Some("forge_key_registration"), true, FailureId(0), 10)
            .unwrap(),
        Vec::new()
    );
}

#[tokio::test]
async fn a_registration_failure_clears_after_the_last_key_was_forgotten() {
    use jidoka_factory_store::{FailureId, Failures as _, Registry as _};

    let world = ForgeKeyPoll::new();
    assert!(!world.offer().await.ready);
    world.forge.lock().unwrap().create_status = 403;
    let (_, troubles) = world.poller.poll();
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    let open = || {
        world
            .store
            .failures(Some("forge_key_registration"), true, FailureId(0), 10)
            .unwrap()
    };
    assert_eq!(open().len(), 1);

    world.withdraw(true);
    let keys = world.store.forge_keys("widgets").unwrap();
    world.store.forget_forge_key(keys.first().unwrap()).unwrap();

    let (_, troubles) = world.poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert_eq!(open(), Vec::new());
}

#[tokio::test]
async fn a_project_without_a_credential_reports_why_its_forge_key_is_pending() {
    use jidoka_factory_store::{FailureId, Failures as _, Registry as _, Thing};

    let world = ForgeKeyPoll::configured(false);
    assert!(!world.offer().await.ready);
    let (_, troubles) = world.poller.poll();
    assert_eq!(troubles.len(), 1, "{troubles:?}");
    assert!(troubles.first().unwrap().what.contains("no token"));
    assert_eq!(world.take_seen(), Vec::<&str>::new());

    let open = || {
        world
            .store
            .project_failures("widgets", true, FailureId(0), 10)
            .unwrap()
    };
    let failures = open();
    assert_eq!(failures.len(), 1, "{failures:?}");
    let failure = &failures.first().unwrap().1;
    assert_eq!(failure.kind, "forge_key_registration");
    assert_eq!(failure.subject.thing, Thing::Forge);
    assert_eq!(failure.subject.name, world.stub.url());
    assert_eq!(failure.subject.seen_by.as_deref(), Some("widgets"));

    let rows = world.store.projects().unwrap();
    world
        .store
        .set_project(
            rows.first().unwrap(),
            Some(&ForgeKeyPoll::credential(&world.vault)),
        )
        .unwrap();
    let (_, troubles) = world.poller.poll();
    assert!(troubles.is_empty(), "{troubles:?}");
    assert!(world.offer().await.ready);
    assert_eq!(open(), Vec::new());
}
