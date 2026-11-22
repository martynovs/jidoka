//! Fakes for the ports, for tests.

#![expect(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "a conformance suite that is a library: a failed check is a panic"
)]

mod memory;

pub use memory::*;
