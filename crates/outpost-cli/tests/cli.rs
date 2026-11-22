//! The `jidoka-outpost` command line: one run of the binary, and the rest in process, where a run costs nothing.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::process::Command;
use std::sync::Arc;

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, run_to};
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

fn dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_binary_prints_the_endpoint_id_a_user_registers() {
    let dir = dir("id");
    let key = dir.join("key").display().to_string();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"))
            .args(["id", "--key-file", &key])
            .output()
            .unwrap()
    };
    let first = run();
    assert!(first.status.success());
    let id = String::from_utf8(first.stdout).unwrap();
    assert_eq!(id.trim().len(), 64);
    assert_eq!(String::from_utf8(run().stdout).unwrap(), id);
    drop(std::fs::remove_dir_all(dir));
}

#[tokio::test]
async fn it_prints_the_endpoint_id_a_user_registers() {
    let dir = dir("id-in-process");
    let key = dir.join("key").display().to_string();
    let (first, id) = outpost(&["id", "--key-file", &key]).await;
    first.unwrap();
    assert_eq!(id.trim().len(), 64);
    assert_eq!(outpost(&["id", "--key-file", &key]).await.1, id);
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
            "--key-file",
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
    let (missing, _) = outpost(&["header", "--file", "/nonexistent/bearer"]).await;
    assert!(
        missing
            .unwrap_err()
            .to_string()
            .contains("/nonexistent/bearer")
    );
    drop(std::fs::remove_dir_all(dir));
}
