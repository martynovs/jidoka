//! The Outpost's own store on Postgres: a change of state and its Events are written in one transaction, as on SQLite.

mod engine;

pub use engine::*;
