//! The Factory on Postgres, started the way a container starts it. It needs a database: `just itest` starts one and runs it.

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run_to};

#[tokio::test]
#[ignore = "needs a Postgres: just itest"]
async fn the_factory_serves_from_postgres() {
    let url = std::env::var("JIDOKA_PG_URL").expect("run `just itest`");
    let dir = std::env::temp_dir().join(format!("jidoka-factory-pg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cli = Cli::try_parse_from([
        "jidoka-factory",
        "--postgres",
        &url,
        "--key-file",
        &dir.join("key").display().to_string(),
        "--bind",
        "127.0.0.1:0",
    ])
    .unwrap();
    let mut out = Vec::new();
    run_to(cli, &mut out, std::future::ready(())).await.unwrap();
    assert!(
        String::from_utf8(out).unwrap().starts_with("endpoint id "),
        "it was up before it was stopped"
    );
    drop(std::fs::remove_dir_all(dir));
}
