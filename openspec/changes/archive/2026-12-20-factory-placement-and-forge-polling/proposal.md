# Proposal: Factory Placement and Forge Polling

## Why

Static Host slot counts can overload memory- or disk-starved Hosts before a hard Fault fires; active Courses can theoretically become stranded with neither a live Job nor a Wait if a wake is missed; polling-only Forge sync (ADR 0008) hits rate limits and GitHub check-run quirks (superseded cancelled runs, `ACTION_REQUIRED` outside-contributor suites, duplicate failure alerts); and resumed reviewer Sessions re-read full branch diffs instead of incremental deltas.

## What Changes

- Report live Host pressure vitals (available RAM, free disk on the Worktree volume, CPU load) from Outposts so the Factory holds back new Job placements with a typed Wait without closing running Workers.
- Add a periodic read-only stranded-Course reconciler in the Factory that verifies every active Course has a live Job or valid typed Wait (and is not Waiting on a Host while an eligible Host has room), emitting an Alert if stranded.
- Harden Forge polling with conditional `ETag` / `If-Modified-Since` requests (plus slower full sweep), newest-run-per-check-name judging, a new `checks_awaiting_approval` Event for `ACTION_REQUIRED` suites (putting the merge Step in a Wait and sending a Handoff), and `(head_sha, check_name)` failure deduplication.
- Record `last_reviewed_head` (and `base_head` if rebased) per reviewer Step visit and hand that SHA to resumed reviewer Sessions so they run `git diff` / `git range-diff` directly in their Worktree.

## Capabilities

### New Capabilities
- `host-vitals-and-reconciler`: Live Host pressure admission gating and periodic stranded-Course invariant reconciliation.
- `forge-polling-hygiene`: Conditional HTTP polling, newest-run-per-check-name judging, `checks_awaiting_approval` Event/Handoff for `ACTION_REQUIRED` suites, and `(head_sha, check_name)` failure deduplication.
- `incremental-review-deltas`: Tracking `last_reviewed_head` (and `base_head` on rebase) across reviewer Step visits so resumed Sessions diff incrementally in git.

### Modified Capabilities

## Impact

- `docs/events.md` and `docs/work.md` (already updated).
- Outpost vitals reporting (`crates/outpost-cli`, `crates/protocol`), Factory placement & reconciler (`crates/domain`, `crates/factory-cli`, `crates/factory-store`), and Forge adapters (`crates/forge`, `crates/forge-github`, `crates/forge-gitlab`, `crates/forge-forgejo`).
