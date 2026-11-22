//! The `jidoka-factory` command line: one run of the binary, and the rest in process, where a run costs nothing.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::io::Write;
use std::path::PathBuf;
use std::process::Command;

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run_to};
use jidoka_factory_store::Store;
use jidoka_factory_store_sqlite::Sqlite;

/// A command, in process: what it said, and how it ended (a refused command line is an error too).
async fn factory(arguments: &[&str]) -> (anyhow::Result<()>, String) {
    let all = std::iter::once("jidoka-factory").chain(arguments.iter().copied());
    let cli = match Cli::try_parse_from(all) {
        Ok(cli) => cli,
        Err(error) => return (Err(error.into()), String::new()),
    };
    let mut out = Vec::new();
    let result = run_to(cli, &mut out, std::future::pending()).await;
    (result, String::from_utf8(out).unwrap())
}

fn dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("jidoka-factory-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn the_binary_prints_its_endpoint_id_and_keeps_it() {
    let dir = dir("id");
    let key = dir.join("key").display().to_string();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_jidoka-factory"))
            .args(["id", "--key-file", &key])
            .output()
            .unwrap()
    };
    let first = run();
    assert!(first.status.success());
    let id = String::from_utf8(first.stdout).unwrap();
    assert_eq!(id.trim().len(), 64, "{id}");
    assert_eq!(String::from_utf8(run().stdout).unwrap(), id);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_prints_its_endpoint_id_and_keeps_it() {
    let dir = dir("id-in-process");
    let key = dir.join("key").display().to_string();
    let (first, id) = factory(&["id", "--key-file", &key]).await;
    first.unwrap();
    assert_eq!(id.trim().len(), 64, "{id}");
    assert_eq!(factory(&["id", "--key-file", &key]).await.1, id);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn a_command_is_decided_from_the_command_line_and_refused_when_the_rules_refuse() {
    let dir = dir("decide");
    let db = dir.join("factory.db").display().to_string();
    let run = |verb: &'static str, worker: &'static str| {
        let db = db.clone();
        async move {
            factory(&[
                verb,
                "--db",
                &db,
                "--issue",
                "i1",
                "--role",
                "developer",
                "--worker",
                worker,
            ])
            .await
        }
    };

    let (placed, said) = run("place", "w1").await;
    placed.unwrap();
    assert_eq!(said.trim(), "command 1");
    assert!(
        run("place", "w2").await.0.is_err(),
        "a second placement is refused"
    );
    let (superseded, said) = run("supersede", "w2").await;
    superseded.unwrap();
    assert_eq!(said.trim(), "command 2");

    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 2);
    assert_eq!(store.events(0, 10).unwrap().len(), 2);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_says_what_it_does_and_refuses_what_it_does_not_know() {
    let (help, _) = factory(&["--help"]).await;
    assert!(help.unwrap_err().to_string().contains("serve"));
    assert!(factory(&["nonsense"]).await.0.is_err());
    assert!(
        factory(&[
            "serve",
            "--db",
            "/nonexistent/x/y.db",
            "--key-file",
            "/nonexistent/k"
        ])
        .await
        .0
        .is_err()
    );
}

/// Lets a test read what a command says as it says it.
struct Said(tokio::sync::mpsc::UnboundedSender<String>);

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        drop(self.0.send(String::from_utf8_lossy(bytes).into_owned()));
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn it_serves_the_ui_api_and_says_where() {
    let dir = dir("http");
    let cli = Cli::try_parse_from([
        "jidoka-factory",
        "serve",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--key-file",
        &dir.join("key").display().to_string(),
        "--bind",
        "127.0.0.1:0",
        "--http",
        "127.0.0.1:0",
    ])
    .unwrap();
    let (said, mut lines) = tokio::sync::mpsc::unbounded_channel();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let serving = tokio::spawn(async move {
        run_to(cli, &mut Said(said), async {
            drop(stopped.await);
        })
        .await
    });
    let mut seen = String::new();
    let address = loop {
        seen.push_str(&lines.recv().await.expect("it says where the UI API is"));
        if seen.ends_with('\n')
            && let Some(address) = seen
                .lines()
                .find_map(|line| line.strip_prefix("http address "))
        {
            break address.to_owned();
        }
    };
    let answer = tokio::task::spawn_blocking(move || {
        ureq::get(format!("http://{address}/api/health"))
            .call()
            .unwrap()
            .body_mut()
            .read_to_string()
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(answer, r#"{"status":"ok"}"#);
    stop.send(()).unwrap();
    serving.await.unwrap().unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn a_ui_address_that_cannot_be_bound_stops_it() {
    let dir = dir("http-bad");
    let (result, _) = factory(&[
        "serve",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--key-file",
        &dir.join("key").display().to_string(),
        "--http",
        "not an address",
    ])
    .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("the UI API address")
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_needs_one_engine_for_its_store_and_no_more() {
    let (neither, _) = factory(&["place", "--issue", "i1", "--role", "r", "--worker", "w"]).await;
    assert!(
        neither
            .unwrap_err()
            .to_string()
            .contains("--db (SQLite) or --postgres")
    );
    let (both, _) = factory(&[
        "place",
        "--db",
        "x.db",
        "--postgres",
        "postgres://nobody@127.0.0.1:1/none",
        "--issue",
        "i1",
        "--role",
        "r",
        "--worker",
        "w",
    ])
    .await;
    assert!(both.unwrap_err().to_string().contains("one of them"));
}

#[tokio::test]
async fn a_second_outpost_is_refused_because_every_command_goes_to_one() {
    let dir = dir("two-outposts");
    let (result, _) = factory(&[
        "serve",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--key-file",
        &dir.join("key").display().to_string(),
        "--outpost",
        "a",
        "--outpost",
        "b",
    ])
    .await;
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("one Outpost per Factory")
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn what_a_layer_says_of_a_role_is_set_and_cleared_from_the_command_line() {
    use jidoka_factory_store::{GLOBAL, RoleSetting, project_scope};

    let dir = dir("roles");
    let db = dir.join("factory.db").display().to_string();
    let section_file = dir.join("section.md");
    std::fs::write(&section_file, "From a file.\n").unwrap();
    let read = |scope: &str| {
        Sqlite::open(&dir.join("factory.db"))
            .unwrap()
            .role_setting(scope, "developer")
            .unwrap()
    };

    let (done, said) = factory(&[
        "set-role",
        "--db",
        &db,
        "--role",
        "developer",
        "--section",
        "Global words.",
        "--kind",
        "codex",
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "developer set in global");
    assert_eq!(
        read(GLOBAL),
        Some(RoleSetting {
            section: Some("Global words.".to_owned()),
            kind: Some("codex".to_owned())
        })
    );
    let file = section_file.display().to_string();
    let (done, said) = factory(&[
        "set-role",
        "--db",
        &db,
        "--role",
        "developer",
        "--project",
        "widgets",
        "--section-file",
        &file,
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "developer set in project/widgets");
    assert_eq!(
        read(&project_scope("widgets")).unwrap().section.as_deref(),
        Some("From a file.\n")
    );
    let (done, said) = factory(&[
        "clear-role",
        "--db",
        &db,
        "--role",
        "developer",
        "--project",
        "widgets",
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "developer cleared in project/widgets");
    assert_eq!(read(&project_scope("widgets")), None);
    assert!(read(GLOBAL).is_some(), "the other layer is as it was");
}

#[tokio::test]
async fn what_cannot_be_set_for_a_role_is_refused_and_nothing_is_written() {
    let dir = dir("roles-refused");
    let db = dir.join("factory.db").display().to_string();
    let file = dir.join("section.md").display().to_string();
    std::fs::write(&file, "x").unwrap();
    for arguments in [
        vec!["set-role", "--db", &db, "--role", "developer"],
        vec![
            "set-role",
            "--db",
            &db,
            "--role",
            "developer",
            "--section",
            " ",
        ],
        vec![
            "set-role",
            "--db",
            &db,
            "--role",
            "developer",
            "--kind",
            "gemini",
        ],
        vec![
            "set-role",
            "--db",
            &db,
            "--role",
            "developer",
            "--section",
            "a",
            "--section-file",
            &file,
        ],
        vec![
            "set-role",
            "--db",
            &db,
            "--role",
            "developer",
            "--section-file",
            "/nonexistent/s.md",
        ],
    ] {
        assert!(factory(&arguments).await.0.is_err(), "{arguments:?}");
    }
    assert!(
        !dir.join("factory.db").exists()
            || Sqlite::open(&dir.join("factory.db"))
                .unwrap()
                .role_setting("global", "developer")
                .unwrap()
                .is_none()
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn a_pipeline_a_layer_holds_is_set_checked_and_cleared_from_the_command_line() {
    use jidoka_factory_store::{GLOBAL, project_scope};

    let dir = dir("pipelines");
    let db = dir.join("factory.db").display().to_string();
    let file = dir.join("docs.json");
    std::fs::write(
        &file,
        r#"{"steps": [{"name": "write", "role": "writer", "routes": {"written": null}}]}"#,
    )
    .unwrap();
    let file = file.display().to_string();
    let held = |scope: &str| {
        Sqlite::open(&dir.join("factory.db"))
            .unwrap()
            .pipeline(scope, "docs")
            .unwrap()
    };

    let (done, said) = factory(&[
        "set-pipeline",
        "--db",
        &db,
        "--name",
        "docs",
        "--file",
        &file,
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "docs set in global");
    assert!(held(GLOBAL).unwrap().contains("\"writer\""));
    let (done, said) = factory(&[
        "set-pipeline",
        "--db",
        &db,
        "--name",
        "docs",
        "--project",
        "widgets",
        "--file",
        &file,
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "docs set in project/widgets");
    assert!(held(&project_scope("widgets")).is_some());
    let (done, said) = factory(&[
        "clear-pipeline",
        "--db",
        &db,
        "--name",
        "docs",
        "--project",
        "widgets",
    ])
    .await;
    done.unwrap();
    assert_eq!(said.trim(), "docs cleared in project/widgets");
    assert_eq!(held(&project_scope("widgets")), None);
    assert!(held(GLOBAL).is_some(), "the other layer is as it was");

    // What is not a Pipeline is refused with why, and nothing is written.
    let bad = dir.join("bad.json");
    std::fs::write(
        &bad,
        r#"{"steps": [{"name": "a", "role": "r", "routes": {"x": "nowhere"}}]}"#,
    )
    .unwrap();
    let bad = bad.display().to_string();
    let (refused, _) =
        factory(&["set-pipeline", "--db", &db, "--name", "bad", "--file", &bad]).await;
    assert!(refused.unwrap_err().to_string().contains("not a Pipeline"));
    assert!(
        factory(&[
            "set-pipeline",
            "--db",
            &db,
            "--name",
            "x",
            "--file",
            "/nonexistent/p.json"
        ])
        .await
        .0
        .is_err()
    );
    assert_eq!(
        Sqlite::open(&dir.join("factory.db"))
            .unwrap()
            .pipeline_names(GLOBAL)
            .unwrap(),
        ["docs"]
    );
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn an_optional_step_is_decided_from_the_command_line() {
    use jidoka_factory_store::{Advance, CourseRow};

    let dir = dir("decide");
    let db = dir.join("factory.db").display().to_string();
    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    store
        .move_course(
            &Advance {
                issue: "widgets#1".to_owned(),
                course: CourseRow {
                    pipeline: "ui".to_owned(),
                    state: r#"{"state":{"deciding":"look"},"visits":[],"definition":{"steps":[
                        {"name":"look","role":"ui_reviewer","optional":true,"routes":{"approved":null,"not_run":null}}]}}"#
                        .to_owned(),
                },
                next: None,
            },
            1,
        )
        .unwrap();
    // Neither is not a decision, and both cannot be.
    assert!(
        factory(&["decide", "--db", &db, "--issue", "widgets#1"])
            .await
            .0
            .is_err()
    );
    assert!(
        factory(&[
            "decide",
            "--db",
            &db,
            "--issue",
            "widgets#1",
            "--run",
            "--skip"
        ])
        .await
        .0
        .is_err()
    );
    let (done, said) = factory(&["decide", "--db", &db, "--issue", "widgets#1", "--skip"]).await;
    done.unwrap();
    assert_eq!(said.trim(), "widgets#1 goes past the Step");
    assert!(
        store
            .course("widgets#1")
            .unwrap()
            .unwrap()
            .state
            .contains("completed")
    );
    // Running the Step places its Worker.
    let waiting = |issue: &str| {
        Advance {
        issue: issue.to_owned(),
        course: CourseRow {
            pipeline: "ui".to_owned(),
            state: r#"{"state":{"deciding":"look"},"visits":[],"definition":{"steps":[
                {"name":"look","role":"ui_reviewer","optional":true,"routes":{"approved":null,"not_run":null}}]}}"#
                .to_owned(),
        },
        next: None,
    }
    };
    store.move_course(&waiting("widgets#2"), 2).unwrap();
    let (done, said) = factory(&["decide", "--db", &db, "--issue", "widgets#2", "--run"]).await;
    done.unwrap();
    assert_eq!(said.trim(), "widgets#2 runs the Step");
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 1);
    // A Course that waits for nothing is refused, and says so.
    let (done, _) = factory(&["decide", "--db", &db, "--issue", "widgets#1", "--run"]).await;
    assert!(
        done.unwrap_err()
            .to_string()
            .contains("NotAwaitingDecision")
    );
    drop(std::fs::remove_dir_all(dir));
}
