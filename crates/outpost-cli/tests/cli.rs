//! The `jidoka-outpost` command line: one run of the binary, and the rest in process, where a run costs nothing.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::process::Command;
use std::sync::Arc;

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, run_to};
use jidoka_outpost_store::Secrets as _;
use jidoka_outpost_store_sqlite::Sqlite;
use jidoka_secrets::{Secret, Seed, Vault};
use jidoka_testkit::FakeDriver;

/// A command, in process: what it said, and how it ended (a refused command line is an error too).
async fn outpost(arguments: &[&str]) -> (anyhow::Result<()>, String) {
    let all = std::iter::once("jidoka-outpost").chain(arguments.iter().copied());
    let cli = match Cli::try_parse_from(all) {
        Ok(cli) => cli,
        Err(error) => return (Err(error.into()), String::new()),
    };
    let mut out = Vec::new();
    let result = run_to(cli, &mut out, std::future::pending(), |_owner| {
        Arc::new(FakeDriver::default())
    })
    .await;
    (result, String::from_utf8(out).unwrap())
}

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

fn dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn run_says_the_endpoint_id_a_user_registers_and_it_is_the_same_at_every_start() {
    let dir = dir("id-in-process");
    let (db, work) = (
        dir.join("outpost.db").display().to_string(),
        dir.join("work").display().to_string(),
    );
    // The Factory's id is not one, so the run ends there; the id of the Outpost was said before.
    let started = || async {
        outpost(&[
            "run",
            "--once",
            "--db",
            &db,
            "--secret-seed",
            SEED,
            "--factory",
            "nonsense",
            "--work-dir",
            &work,
            "--mcp-bind",
            "127.0.0.1:0",
        ])
        .await
    };
    let (result, said) = started().await;
    result.unwrap_err();
    let id = said
        .lines()
        .find_map(|line| line.strip_prefix("endpoint id "))
        .unwrap()
        .to_owned();
    assert_eq!(id.len(), 64, "{said}");
    assert!(started().await.1.contains(&id));
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_says_what_it_does_and_needs_an_agent_to_run() {
    let (help, _) = outpost(&["--help"]).await;
    assert!(help.unwrap_err().to_string().contains("run"));
    assert!(
        outpost(&[
            "run",
            "--db",
            "x",
            "--secret-seed",
            "y",
            "--factory",
            "z",
            "--work-dir",
            "w"
        ])
        .await
        .0
        .is_err()
    );
}

#[tokio::test]
async fn the_header_an_agent_presents_is_printed_from_the_file_of_its_bearer() {
    let dir = dir("header");
    let file = dir.join("w1.bearer");
    std::fs::write(&file, "abc123\n").unwrap();
    let (result, said) = outpost(&["header", "--file", &file.display().to_string()]).await;
    result.unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&said).unwrap(),
        serde_json::json!({"Authorization": "Bearer abc123"})
    );
    let (result, said) = outpost(&["header", "--file", &file.display().to_string(), "--raw"]).await;
    result.unwrap();
    assert_eq!(said.trim(), "Bearer abc123");
    let (missing, _) = outpost(&["header", "--file", "/nonexistent/bearer"]).await;
    assert!(
        missing
            .unwrap_err()
            .to_string()
            .contains("/nonexistent/bearer")
    );
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn what_the_flags_of_run_say_the_environment_can_say_too() {
    let dir = dir("env");
    let run = |with_env: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"));
        command.arg("run").arg("--once");
        if with_env {
            command
                .env("JIDOKA_OUTPOST_DB", dir.join("outpost.db"))
                .env("JIDOKA_OUTPOST_SECRET_SEED", SEED)
                .env("JIDOKA_OUTPOST_FACTORY", "not an endpoint id")
                .env("JIDOKA_OUTPOST_WORK_DIR", dir.join("work"))
                .env("JIDOKA_OUTPOST_MCP_BIND", "127.0.0.1:0");
        }
        let output = command.output().unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    // Without it the command line is refused for what it lacks; with it the run goes as far as the id of the Factory.
    assert!(run(false).contains("required"));
    let said = run(true);
    assert!(!said.contains("required arguments"), "{said}");
    assert!(said.contains("not an endpoint id"), "{said}");
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn a_previous_seed_opens_the_key_and_it_is_sealed_under_the_current_one_at_start() {
    const OLD: &str = "Xk3vR8mQ2wLp7HdNz5BcYt9GfJa4Ue6s";
    let vault_of = |seeds: &[&str]| {
        let seeds: Vec<Secret> = seeds.iter().map(|seed| Secret::new(seed)).collect();
        Vault::new(Arc::new(Seed::new(&seeds).unwrap()))
    };
    let dir = dir("rotate");
    let db = dir.join("outpost.db");
    let made =
        jidoka_outpost_cli::identity::node_key(&Sqlite::open(&db).unwrap(), &vault_of(&[OLD]))
            .unwrap();
    let run = |previous: Option<&str>| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"));
        command
            .arg("run")
            .arg("--once")
            .env("JIDOKA_OUTPOST_DB", &db)
            .env("JIDOKA_OUTPOST_SECRET_SEED", SEED)
            .env("JIDOKA_OUTPOST_FACTORY", "not an endpoint id")
            .env("JIDOKA_OUTPOST_WORK_DIR", dir.join("work"))
            .env("JIDOKA_OUTPOST_MCP_BIND", "127.0.0.1:0");
        // Only what the test gives, never what a Host that runs an Outpost has set.
        command.env_remove("JIDOKA_OUTPOST_POSTGRES");
        match previous {
            Some(previous) => command.env("JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS", previous),
            None => command.env_remove("JIDOKA_OUTPOST_SECRET_SEED_PREVIOUS"),
        };
        let output = command.output().unwrap();
        assert!(!output.status.success());
        String::from_utf8(output.stderr).unwrap()
    };
    // Under a seed that is not given, the key does not open and the start ends there.
    let said = run(None);
    assert!(said.contains("outpost/node_key"), "{said}");
    assert!(!said.contains("not an endpoint id"), "{said}");
    // Given as a previous seed, it opens the key, and the run goes as far as the id of the Factory.
    let said = run(Some(OLD));
    assert!(said.contains("not an endpoint id"), "{said}");
    let store = Sqlite::open(&db).unwrap();
    let current = vault_of(&[SEED]);
    assert_eq!(
        store
            .secret(jidoka_outpost_cli::identity::NAME)
            .unwrap()
            .unwrap()
            .key,
        current.current()
    );
    let kept = jidoka_outpost_cli::identity::node_key(&store, &current).unwrap();
    assert_eq!(kept.public(), made.public(), "the endpoint id is the same");
    drop(std::fs::remove_dir_all(dir));
}
