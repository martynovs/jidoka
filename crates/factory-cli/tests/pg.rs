//! The Factory on Postgres, started the way a container starts it. It needs a database: `just itest` starts one and runs it.

const SEED: &str = "q9ZtwP3xV7mK2dLr8HcBn5YaGfU1eJs4";

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run_to};

#[tokio::test]
#[ignore = "needs a Postgres: just itest"]
async fn the_factory_serves_from_postgres() {
    let url = std::env::var("JIDOKA_PG_URL").expect("run `just itest`");
    let cli = Cli::try_parse_from([
        "jidoka-factory",
        "--postgres",
        &url,
        "--secret-seed",
        SEED,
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
}
