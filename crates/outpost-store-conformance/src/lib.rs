//! The Outpost store's tests, written once: an engine calls [`conformance`] with a way to make a fresh store, and every check runs on it.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a test suite that is a library: a failed check is a panic"
)]

mod suite;

pub use suite::*;
