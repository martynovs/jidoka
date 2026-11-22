//! The UI API contract: the types, the server's traits, a client and the OpenAPI document of `api/contract`.
//!
//! Everything here is generated from the TypeSpec contract by `just api`, and `just gate` fails when the files differ from a fresh
//! generation.

#![expect(
    missing_docs,
    clippy::allow_attributes_without_reason,
    clippy::doc_markdown,
    clippy::indexing_slicing,
    clippy::map_err_ignore,
    reason = "the generated files are the emitter's, not ours to edit; the crate holds nothing else"
)]

#[path = "generated/axum.rs"]
pub mod api;
#[path = "generated/client.rs"]
pub mod client;
#[path = "generated/types.rs"]
pub mod types;
