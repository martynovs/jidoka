//! The Outpost's own store port: what it knows of the Commands, which Agents run, and its Events, written in one transaction by the
//! code that applies a step ([ADR 0007](../../../docs/adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).
//! An Outpost records its Events as they happen, with or without a link to the Factory.

mod port;
mod secrets;
mod sessions;

pub use jidoka_secrets::{Error as SecretError, Sealed};
pub use port::*;
pub use secrets::*;
pub use sessions::*;
