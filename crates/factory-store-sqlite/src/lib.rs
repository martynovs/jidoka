//! The Factory's store on SQLite: a change of state and its Events are written in one transaction.

mod engine;

pub use engine::*;
