//! The Factory's store on Postgres: a change of state and its Events are written in one transaction, as on SQLite. Each write transaction
//! takes one advisory lock, so Command ids, which count from the store's highest, stay unique when two Factories share a database.

mod directory;
mod engine;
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
mod preparation;
mod quotas;
mod registry;
mod signins;
mod updates;
mod usage;

pub use engine::*;
