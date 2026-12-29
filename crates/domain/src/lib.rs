//! The pure state machines and rules of the Factory and the Outpost: no I/O, no clock, no task.
//!
//! Each machine is a plain value that a shell drives and persists, and each has a Quint model in `specs/` that its replay test holds it to
//! ([ADR 0006](../../../docs/adr/0006-state-machines-are-sans-io-and-model-replayed.md)).

pub mod agent;
pub mod command;
pub mod cursor;
pub mod evidence;
pub mod failure;
pub mod finding;
pub mod guarded;
pub mod hosts;
pub mod intent;
pub mod merge;
pub mod message;
pub mod pipeline;
pub mod provisioning;
pub mod retrospective;
pub mod run_watchdogs;
pub mod silence;
pub mod strategy;
pub mod usage;
