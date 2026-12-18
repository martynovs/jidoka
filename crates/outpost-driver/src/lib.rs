//! The terminal-driver port: the seven operations that every adapter (`hc`, Rex, Orca) can honour, and an Outpost needs to run and watch
//! an Agent in a terminal. Anything more is an optional capability that an adapter advertises. The port is blocking, as the store ports
//! are: a shell that is asynchronous runs a call on a thread of its own.
//!
//! An Agent's state is what it reports in its terminal and how it exited; no hook is written into an Agent's configuration.

mod cli;
pub mod hc;
pub mod orca;
mod port;

pub use port::*;
