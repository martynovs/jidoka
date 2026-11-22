//! `jidoka-factory`: serve the link to the registered Outposts.

use clap::Parser as _;
use jidoka_factory_cli::app::{Cli, run};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    run(Cli::parse(), async {
        drop(tokio::signal::ctrl_c().await);
    })
    .await
}
