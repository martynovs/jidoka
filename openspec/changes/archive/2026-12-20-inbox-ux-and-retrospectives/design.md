# Design: Inbox UX and Retrospectives

## Context

`specs/inbox/inbox.qnt` currently encodes `OnlyTheFirstReplyCloses` and is replayed step-by-step against `crates/domain::message` (`crates/domain/tests/message_replay.rs`).

## Decisions

- **Coordinated Quint + Rust update:** When implementing non-closing follow-up replies, `specs/inbox/inbox.qnt`, `crates/domain::message`, and `crates/domain/tests/message_replay.rs` must change together so replay invariants stay verified.
- **Zero runtime overhead for retrospectives:** Both the Miss Deriver and the Session refusal-friction miner run strictly offline as read-only analyzers over existing Event and Session stores, keeping Factory runtime state machines untouched.
