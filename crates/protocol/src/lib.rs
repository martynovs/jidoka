//! The link between the Factory and an Outpost: the messages and the irpc service of `api/protocol`.
//!
//! Everything here is generated from the TypeSpec contract by `just api`, and `just gate` fails when the files differ from a fresh
//! generation.
#![expect(
    missing_docs,
    clippy::allow_attributes_without_reason,
    clippy::doc_markdown,
    clippy::indexing_slicing,
    clippy::unused_result_ok,
    reason = "the generated files are the emitter's, not ours to edit; the crate holds nothing else"
)]

#[path = "generated/client.rs"]
pub mod client;
#[path = "generated/irpc.rs"]
pub mod irpc;
#[path = "generated/types.rs"]
pub mod types;
