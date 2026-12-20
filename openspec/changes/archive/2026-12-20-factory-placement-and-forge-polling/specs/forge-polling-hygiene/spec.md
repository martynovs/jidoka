# Spec: Forge Polling Hygiene

## Purpose

Reduce Forge API rate-limit consumption and eliminate false CI bounces and missed approval gates in Jidoka's polling-only Forge adapters.

## ADDED Requirements

### Requirement: Conditional HTTP polling with full-sweep fallback
Forge adapters that support conditional requests SHALL remember each page's `ETag` (verbatim, including weak `W/"..."` values) and cached items in process-local thread-safe state, sending `If-None-Match` (or `If-Modified-Since` where applicable) on subsequent polls. On `304 Not Modified` for a cached page, the adapter SHALL return the cached items; on `200`, it SHALL replace them; on `304` for an uncached page, it SHALL return an error.

#### Scenario: Unchanged repository page returns 304
- **WHEN** a poll sends `If-None-Match` with a previously received `ETag` and receives `304 Not Modified`
- **THEN** the adapter returns the cached page items without consuming primary rate-limit quota

#### Scenario: Changed page replaces cache without leaving stale pages
- **WHEN** one page of a multi-page listing changes and returns `200` with a new `ETag`
- **THEN** the adapter replaces that page's cached items and `ETag` and returns the current full listing

#### Scenario: 304 for an uncached page fails cleanly
- **WHEN** the Forge returns `304 Not Modified` for a page with no cached entry
- **THEN** the adapter returns an error rather than synthesizing empty or stale results

### Requirement: Newest-run-per-check-name judging and failure deduplication
When evaluating Forge checks on a commit head, the Factory SHALL group check runs by check name and judge only the newest run per check name, ignoring superseded `cancelled` or `failure` runs left beside a passing rerun. Check failures SHALL be deduplicated by `(head_sha, check_name)` so repeated polls do not emit duplicate Events or bounces.

#### Scenario: Passing rerun supersedes earlier cancelled or failed check run
- **WHEN** a commit head has an older `failure` check run and a newer `success` check run with the same name
- **THEN** the Factory judges that check as passing

### Requirement: ACTION_REQUIRED check suites emit checks_awaiting_approval
When a Forge check suite reports `ACTION_REQUIRED` (outside-contributor CI awaiting maintainer approval), the Factory SHALL emit a typed `checks_awaiting_approval` Event, put the merge Step in a Wait, and send a Handoff to the human Inbox rather than treating the suite as green or bouncing the issue back to development.

#### Scenario: Outside-contributor merge request awaits CI approval
- **WHEN** a merge request's required check suite reports `ACTION_REQUIRED`
- **THEN** the Factory emits `checks_awaiting_approval`, holds the merge Step in a Wait, and sends a Handoff to the human Inbox
