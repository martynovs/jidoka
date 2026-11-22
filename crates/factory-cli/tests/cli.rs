//! The `jidoka-factory` binary, end to end.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::path::PathBuf;
use std::process::{Command, Output};

use jidoka_factory_store::Store;
use jidoka_factory_store_sqlite::Sqlite;

fn factory(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_jidoka-factory"))
        .args(arguments)
        .output()
        .unwrap()
}

fn dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("jidoka-factory-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn it_prints_its_endpoint_id_and_keeps_it() {
    let dir = dir("id");
    let key = dir.join("key").display().to_string();
    let first = factory(&["id", "--key-file", &key]);
    assert!(first.status.success());
    let id = String::from_utf8(first.stdout).unwrap();
    assert_eq!(id.trim().len(), 64, "{id}");
    let second = factory(&["id", "--key-file", &key]);
    assert_eq!(String::from_utf8(second.stdout).unwrap(), id);
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_command_is_decided_from_the_command_line_and_refused_when_the_rules_refuse() {
    let dir = dir("decide");
    let db = dir.join("factory.db").display().to_string();
    let target = |worker: &str| {
        vec![
            "--db".to_owned(),
            db.clone(),
            "--issue".into(),
            "i1".into(),
            "--role".into(),
            "developer".into(),
            "--worker".into(),
            worker.to_owned(),
        ]
    };
    let run = |verb: &str, worker: &str| {
        let mut arguments = vec![verb.to_owned()];
        arguments.extend(target(worker));
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        factory(&arguments)
    };

    let placed = run("place", "w1");
    assert!(placed.status.success(), "{placed:?}");
    assert_eq!(
        String::from_utf8(placed.stdout).unwrap().trim(),
        "command 1"
    );
    assert!(
        !run("place", "w2").status.success(),
        "a second placement is refused"
    );
    let superseded = run("supersede", "w2");
    assert_eq!(
        String::from_utf8(superseded.stdout).unwrap().trim(),
        "command 2"
    );

    let store = Sqlite::open(&dir.join("factory.db")).unwrap();
    assert_eq!(store.commands_after(0, 10).unwrap().len(), 2);
    assert_eq!(store.events(0, 10).unwrap().len(), 2);
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn it_says_what_it_does_and_refuses_what_it_does_not_know() {
    let help = factory(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().contains("serve"));
    assert!(!factory(&["nonsense"]).status.success());
    assert!(
        !factory(&[
            "serve",
            "--db",
            "/nonexistent/x/y.db",
            "--key-file",
            "/nonexistent/k"
        ])
        .status
        .success()
    );
}

#[test]
fn it_serves_the_ui_api_and_says_where() {
    use std::io::{BufRead as _, BufReader};
    use std::process::Stdio;

    let dir = dir("http");
    let mut child = Command::new(env!("CARGO_BIN_EXE_jidoka-factory"))
        .args([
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
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let address = lines
        .map(Result::unwrap)
        .find_map(|line| line.strip_prefix("http address ").map(str::to_owned))
        .expect("it says where the UI API is");
    let mut answer = ureq::get(format!("http://{address}/api/health"))
        .call()
        .unwrap();
    assert_eq!(
        answer.body_mut().read_to_string().unwrap(),
        r#"{"status":"ok"}"#
    );
    child.kill().unwrap();
    child.wait().unwrap();
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_ui_address_that_cannot_be_bound_stops_it() {
    let dir = dir("http-bad");
    let out = factory(&[
        "serve",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--key-file",
        &dir.join("key").display().to_string(),
        "--http",
        "not an address",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("the UI API address"));
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn it_needs_one_engine_for_its_store_and_no_more() {
    let neither = factory(&["place", "--issue", "i1", "--role", "r", "--worker", "w"]);
    assert!(!neither.status.success());
    assert!(String::from_utf8_lossy(&neither.stderr).contains("--db (SQLite) or --postgres"));
    let both = factory(&[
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
    ]);
    assert!(!both.status.success());
    assert!(String::from_utf8_lossy(&both.stderr).contains("one of them"));
}

#[test]
fn a_second_outpost_is_refused_because_every_command_goes_to_one() {
    let dir = dir("two-outposts");
    let out = factory(&[
        "serve",
        "--db",
        &dir.join("factory.db").display().to_string(),
        "--key-file",
        &dir.join("key").display().to_string(),
        "--outpost",
        "a",
        "--outpost",
        "b",
    ]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("one Outpost per Factory"));
    drop(std::fs::remove_dir_all(dir));
}
