# Proposal: One-Time Outpost Enrolment Codes and Ownership Enforcement

## Why

Today registering a new Outpost requires starting it, copying its 64-hex endpoint id, and manually registering it in the Factory UI or via `curl`. Per ADR 0019, Users should be able to mint a short-lived, single-use, hashed enrolment code so a new Outpost enrols itself on first start. Additionally, `readReplies` does not yet enforce Outpost ownership on the Worker, and an Outpost whose local database was lost cannot yet be re-registered with a fresh Event stream identity while keeping its old Events as history.

## What Changes

- Add hashed, single-use, expiring Outpost enrolment codes to the Factory store (SQLite and Postgres) with typed audit Events (`enrolment_made`, `enrolment_redeemed`, `enrolment_refused`, `enrolment_expired`, `enrolment_cancelled`).
- Add Factory UI API endpoints (`api/contract/main.tsp`) to create, list (without secrets, including last-hour refusal count for Factory admins), and cancel enrolment codes (signed-in UI only, never exposed as a Manager tool), plus an admin endpoint to re-register an Outpost with a fresh Event stream identity.
- Add an `enrol` operation to the Outpost link (`api/protocol/main.tsp`) and admit unregistered peers on a restricted enrolment-only handler with global rate limiting, constant-time hash comparison, and atomic spend + Directory registration.
- Add `--enrol` / `JIDOKA_OUTPOST_ENROL` to `jidoka-outpost run` so an unregistered Outpost redeems its code automatically before starting passes (and skips redemption once registered).
- Enforce Outpost ownership on `readReplies` in `crates/factory-cli/src/service.rs`.

## Capabilities

### New Capabilities
- `outpost-enrolment-codes`: One-time hashed enrolment codes for Outpost registration, restricted unregistered admission with global rate limiting, Outpost ownership enforcement on `readReplies`, and Event stream re-registration after database loss.

### Modified Capabilities

## Impact

- `api/contract/main.tsp`, `api/protocol/main.tsp`, and regenerated `crates/contract` / `crates/protocol`.
- `crates/factory-store`, `crates/factory-store-sqlite`, `crates/factory-store-pg`.
- `crates/factory-cli` (`service.rs`, `ui/outposts.rs`, `outposts.rs`).
- `crates/outpost-cli` (`app.rs`).
