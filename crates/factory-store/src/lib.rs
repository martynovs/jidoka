//! The Factory's store port: its state and its Events, written in one transaction by the code that applies a step
//! ([ADR 0007](../../../mdbook/adr/pipelines.md#adr-0007)).
//!
//! The port is blocking: an engine is a database, and a shell that is asynchronous runs a call on a thread of its own.

mod directory;
mod enrolments;
mod failures;
mod findings;
mod fleet;
mod intents;
mod managers;
mod merges;
mod messages;
mod pendings;
mod pins;
mod port;
mod preparation;
mod quotas;
mod registry;
mod signins;
mod updates;
mod usage;

pub use directory::*;
pub use enrolments::*;
pub use failures::*;
pub use findings::*;
pub use fleet::*;
pub use intents::*;
pub use jidoka_secrets::{Error as SecretError, Sealed};
pub use managers::*;
pub use merges::*;
pub use messages::*;
pub use pendings::*;
pub use pins::*;
pub use port::*;
pub use preparation::*;
pub use quotas::*;
pub use registry::*;
pub use signins::*;
pub use updates::*;
pub use usage::*;
