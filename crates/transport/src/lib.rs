//! The connection between the Factory and an Outpost: iroh endpoints that dial by endpoint id, carrying an irpc service. This crate knows
//! nothing of the messages ([ADR 0005](../../../docs/adr/0005-iroh-and-irpc-carry-the-outpost-link.md)): the service is a type parameter.

mod link;

pub use link::*;
