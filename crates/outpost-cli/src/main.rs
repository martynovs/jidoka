//! `jidoka-outpost`: dial the Factory, apply the Commands it grants and run the Agents.

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, run};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    run(Cli::parse(), async {
        drop(tokio::signal::ctrl_c().await);
    })
    .await
}
