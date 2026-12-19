# Tasks: One-Time Outpost Enrolment Codes and Ownership Enforcement

Tracked in GitHub issue `#5`.

## 1. Contracts (TypeSpec + codegen)
- [x] 1.1 Add `createEnrolment`, `listEnrolments`, `cancelEnrolment`, and `reregisterOutpost` to `api/contract/main.tsp`.
- [x] 1.2 Add `enrol` operation to `api/protocol/main.tsp`.
- [x] 1.3 Regenerate `crates/contract` and `crates/protocol` via `just ci api`.

## 2. Factory Store (port, SQLite, Postgres)
- [x] 2.1 Add `Enrolment` model and `Enrolments` + `reregister_outpost` / `stream_epoch` support to `crates/factory-store/src/port.rs`.
- [x] 2.2 Implement `enrolments` and `outpost_streams` tables + atomic `redeem_enrolment` and `reregister_outpost` in `crates/factory-store-sqlite` and `crates/factory-store-pg`.

## 3. Factory Service and UI API
- [x] 3.1 Enforce Outpost ownership (`bound.outpost == outpost`) in `Service::read_replies` (`crates/factory-cli/src/service.rs`).
- [x] 3.2 Implement `EnrolOnlyService`, global rate limiter, constant-time code redemption, immediate `Outposts::insert` on success, and all five typed audit Events (`enrolment_made`, `enrolment_redeemed`, `enrolment_refused`, `enrolment_expired`, `enrolment_cancelled`) in `crates/factory-cli/src/service.rs` and `crates/factory-cli/src/ui/outposts.rs`.
- [x] 3.3 Wire `createEnrolment`, `listEnrolments` (with `refusedLastHour` for Factory admins), `cancelEnrolment`, and `reregisterOutpost` UI handlers and `--enrolment-ttl-secs` config.

## 4. Outpost CLI
- [x] 4.1 Add `--enrol` / `JIDOKA_OUTPOST_ENROL` to `crates/outpost-cli/src/app.rs` so an unregistered Outpost redeems its code before starting passes and tolerates `AlreadyRegistered`.

## 5. Tests and verification
- [x] 5.1 Add unit & integration tests covering enrolment lifecycle (create, list without secret, cancel, redeem, reuse refusal, expiry refusal, already-registered refusal, rate limit, Manager refusal), `readReplies` ownership enforcement, and Outpost DB-loss re-registration.
- [x] 5.2 Verify `openspec validate --all`, `just ci gate`, and `just ci itest` (Postgres) on `wrq`.
