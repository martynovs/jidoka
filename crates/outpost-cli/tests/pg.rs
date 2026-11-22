//! The Outpost's choice of Postgres, through its command line: a database that is not there stops it with the reason. Needs no database.

use std::sync::Arc;

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, run_with};
use jidoka_testkit::FakeDriver;

#[tokio::test]
async fn a_postgres_that_is_not_there_stops_the_outpost_with_the_reason() {
    let dir = std::env::temp_dir().join(format!("jidoka-outpost-pg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cli = Cli::try_parse_from([
        "jidoka-outpost",
        "run",
        "--postgres",
        "postgres://nobody@127.0.0.1:1/none",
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
    .unwrap();
    let error = run_with(cli, std::future::pending(), |_owner| {
        Arc::new(FakeDriver::default())
    })
    .await
    .unwrap_err();
    assert!(format!("{error:#}").contains("storage"), "{error:#}");
    drop(std::fs::remove_dir_all(dir));
}
