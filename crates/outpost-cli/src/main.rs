//! `jidoka-outpost`: dial the Factory, apply the Commands it grants and run the Agents.

use clap::Parser as _;
use jidoka_outpost_cli::app::{Cli, Command, run};
use tokio::runtime::Builder;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().init();
    let cli = Cli::parse();
    let mut runtime = match &cli.command {
        Command::Header { .. }
        | Command::AgentRead { .. }
        | Command::AgentFindSession { .. }
        | Command::AgentStripPi { .. }
        | Command::AgentPrepare { .. }
        | Command::AgentPreparationIdle { .. }
        | Command::AgentMise { .. }
        | Command::AgentPublishClone { .. } => Builder::new_current_thread(),
        Command::Run(_) | Command::Retro { .. } => Builder::new_multi_thread(),
    };
    runtime.enable_all().build()?.block_on(run(cli, async {
        drop(tokio::signal::ctrl_c().await);
    }))
}
