//! The `jidoka-outpost` binary, end to end.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::process::{Command, Output};

fn outpost(arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"))
        .args(arguments)
        .output()
        .unwrap()
}

#[test]
fn it_prints_the_endpoint_id_a_user_registers() {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-id-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let key = dir.join("key").display().to_string();
    let first = outpost(&["id", "--key-file", &key]);
    assert!(first.status.success());
    let id = String::from_utf8(first.stdout).unwrap();
    assert_eq!(id.trim().len(), 64);
    assert_eq!(
        String::from_utf8(outpost(&["id", "--key-file", &key]).stdout).unwrap(),
        id
    );
    drop(std::fs::remove_dir_all(dir));
}

#[test]
fn it_says_what_it_does_and_needs_an_agent_to_run() {
    let help = outpost(&["--help"]);
    assert!(help.status.success());
    assert!(String::from_utf8(help.stdout).unwrap().contains("run"));
    assert!(
        !outpost(&[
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
        .status
        .success()
    );
}
