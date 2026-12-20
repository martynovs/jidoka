# Design: One-Time Outpost Enrolment Codes and Ownership Enforcement

Tracked in GitHub issue `#5`. Implements [ADR 0019](../../../../docs/adr/0019-an-outpost-is-enrolled-with-a-one-time-code.md).

## Context

- `crates/factory-cli/src/service.rs` currently admits only peers present in `Outposts` (`registered.contains(&peer)`), and `read_brief` checks `bound.outpost == outpost` while `read_replies` does not.
- `crates/factory-cli/src/ui/outposts.rs` handles manual `registerOutpost` / `removeOutpost` via `store.change_directory(...)`.
- `crates/factory-store` stores Outpost Events keyed by `outpost` string.

## Decisions

- **Code format & hashing:** 128 bits of CSPRNG entropy formatted as `jdk_enrol_<32-hex>` (42 ASCII chars). Malformed strings are rejected before touching the store. The store persists only the 32-byte SHA-256 digest and compares candidate digests with `subtle::ConstantTimeEq`.
- **Global rate limit:** In-memory sliding-window / token-bucket limiter on the Factory's `enrol` admission (default 10 attempts per 60 seconds globally, injectable for tests).
- **Atomic redemption:** `FactoryStore::redeem_enrolment` (in both SQLite and Postgres engines) checks the code's hash, expiry, spent/cancelled state, and Directory registration inside a single database transaction, marking the code spent, registering the endpoint id in the Directory under `code.owner`, and appending the `enrolment_redeemed` Event atomically.
- **Restricted unregistered admission:** In `serve_as`, unregistered peers receive an `EnrolOnlyService` implementing `Api` where only `enrol` executes and every other RPC returns `Unauthorized`/`Refused`. After successful redemption, `Outposts::insert` updates the shared `Outposts` set immediately so the Outpost's next connection is admitted as registered.
- **Audit Events & hourly refusal count:** All five Events (`enrolment_made`, `enrolment_redeemed`, `enrolment_refused`, `enrolment_expired`, `enrolment_cancelled`) are appended to the Factory store; `enrolment_expired` is recorded once when an unspent, uncancelled code is observed past `expires_at_ms` (on redeem or list). `GET /api/outpost-enrolments` includes `refusedLastHour` for Factory admins (counted from `enrolment_refused` Events within the last 3600s).
- **UI-only (no Manager tool):** Enrolment code creation exists only on `api/contract` (signed-in User UI API), never on `api/protocol` or `outpost-cli` Manager MCP tools.
- **Event stream identity on re-registration:** Store a `stream_epoch: u64` (default `0`) per Outpost in the Factory store. `stream_key(outpost, epoch)` is `outpost` when `epoch == 0` (100% backwards compatible with existing rows!) and `format!("{outpost}#{epoch}")` when `epoch > 0`. Re-registering increments `stream_epoch` in one transaction, so `held()` returns `0`, new Events land under the new stream key, and old Events remain intact as history.
- **Default TTL:** Configurable on `factory-cli` (`--enrolment-ttl-secs` / `JIDOKA_FACTORY_ENROLMENT_TTL_SECS`, default 900s = 15 minutes).
