//! The Forge port: what the Factory and an Outpost do on a Forge, drawn from what the three Forges share
//! ([the research](../../../mdbook/research/README.md#forge-polling)). Rights on a Forge are shown by a token; the port is blocking, as the other ports are.

pub mod http;
mod port;

pub use port::*;
