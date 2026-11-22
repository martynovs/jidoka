//! The Forge port's tests, written once: each adapter speaks to a stand-in Forge of its own API over HTTP, backed by one model of a
//! repository's issues, and [`conformance`] drives the adapter and checks the model.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a test suite that is a library: a failed check is a panic"
)]

mod suite;

pub use suite::*;
