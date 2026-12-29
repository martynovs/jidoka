//! The Outpost: it dials the Factory, applies the Commands it is granted and runs the Agents.

pub mod agent;
mod agent_files;
pub mod app;
pub mod clock;
mod clone_routes;
pub mod engine;
pub mod events;
pub mod hosts;
pub mod identity;
pub mod mcp;
pub mod mirror;
pub mod oauth;
pub mod otlp;
mod prepare;
pub mod quota;
pub mod retro;
pub mod sync;
pub mod teardown;
mod toolchain;
pub mod update;
pub mod watchdogs;
pub mod worktree;
pub mod wrq_proxy;
