# Tasks: Factory Placement and Forge Polling

## 1. Host Vitals and Stranded-Course Reconciler
- [ ] 1.1 Add lightweight Host vitals (available RAM, free disk, CPU load) to Outpost heartbeat/status protocol messages.
- [ ] 1.2 Gate Factory Job placement on Host pressure thresholds, recording a typed Wait naming the Host without closing running Workers.
- [ ] 1.3 Add periodic read-only stranded-Course reconciler emitting an Alert on invariant violations.

## 2. Forge Polling Hygiene
- [x] 2.1 Implement per-page `ETag` / `If-None-Match` conditional polling in `Github::open_issues` and `crates/forge/src/http.rs` without changing `Client::call` for Forgejo/GitLab (tracked in `#1`).
- [ ] 2.2 Extend conditional polling (`If-None-Match` / `If-Modified-Since`) with periodic full-sweep fallback to remaining Forge poll endpoints as needed.
- [ ] 2.3 Implement newest-run-per-check-name grouping and `(head_sha, check_name)` failure deduplication.
- [ ] 2.4 Add `checks_awaiting_approval` Event for `ACTION_REQUIRED` check suites, wiring merge Step Wait and human Inbox Handoff.

## 3. Incremental Review Deltas
- [ ] 3.1 Persist `last_reviewed_head` (and `base_head` on rebase) per reviewer Step visit in `crates/factory-store`.
- [ ] 3.2 Pass `last_reviewed_head` on resumed reviewer Session visits and omit it on fresh Sessions.
