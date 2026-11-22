//! The Outpost's choice of Postgres, through its command line: a database that is not there stops it with the reason. Needs no database.

#![expect(
    clippy::unwrap_used,
    reason = "the helpers of a test: a failed step is a failed test"
)]

use std::process::Command;

fn run(postgres: &str) -> std::process::Output {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-pg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_jidoka-outpost"))
        .args([
            "run",
            "--postgres",
            postgres,
            "--key-file",
            &dir.join("key").display().to_string(),
            "--factory",
            &"0".repeat(64),
            "--factory-direct",
            "127.0.0.1:1",
            "--work-dir",
            &dir.join("work").display().to_string(),
            "--once",
            "--",
            "agent",
        ])
        .output()
        .unwrap();
    drop(std::fs::remove_dir_all(dir));
    out
}

#[test]
fn a_postgres_that_is_not_there_stops_the_outpost_with_the_reason() {
    let out = run("postgres://nobody@127.0.0.1:1/none");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("storage"), "{stderr}");
}
