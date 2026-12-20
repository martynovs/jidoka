# Tasks: Forge Merge Request Lifecycle and Intent Reconciliation

Tracked in GitHub issue `#9`.

## 1. Domain Intent, Merge Rules & Input Message Kind
- [x] 1.1 Implement `crates/domain/src/intent.rs` (`VisibleId`, `IntentKind`, `format_with_visible_id`, `contains_visible_id`, `neutralise_comment`) with unit tests.
- [x] 1.2 Implement `crates/domain/src/merge.rs` (`CiMode`, `RepairMode`, `MergeMethod`, `CheckConclusion`, `CheckRun`, `RepoRules`, `MergeDecision`, `evaluate`, `repair_action`) with unit tests covering CI modes, Repair modes, signed commits, newest-run-per-check, `ACTION_REQUIRED`, and open Input threads.
- [x] 1.3 Add `Kind::Input` and `Book::input(...)` in `crates/domain/src/message.rs` (and update `crates/factory-store/src/messages.rs` + SQLite/Postgres `send_input`).

## 2. Forge Port, Adapters & Conformance
- [x] 2.1 Depend on `jidoka-domain` in `crates/forge` and extend `crates/forge/src/port.rs` with `Error::Conflict`, `MergeRequestState`, `MergeRequest`, `Comment`, and the 9 new `Forge` methods (`open_merge_request`, `find_merge_request`, `merge_request`, `mark_ready`, `merge`, `list_comments`, `update_comment`, `repo_rules`, `check_runs`).
- [x] 2.2 Implement all 9 new `Forge` methods in `crates/forge-github`, `crates/forge-gitlab`, and `crates/forge-forgejo`, and extend `crates/forge-conformance` to test them across all three adapters.

## 3. Factory Store Intents (SQLite & Postgres)
- [x] 3.1 Add `Intents` trait (`crates/factory-store/src/intents.rs`, `Dynamic` dispatch in `port.rs`) and implement `forge_intents` in `factory-store-sqlite` and `factory-store-pg`, plus conformance tests in `factory-store-conformance`.

## 4. Factory Intent Reconciliation, Status Comment & Input Polling
- [x] 4.1 Implement `crates/factory-cli/src/intents.rs` (record + reconcile-before-send for `CreateIssue`, `Comment`, `OpenMergeRequest`, and `Merge`) with tests verifying zero duplicates after lost replies.
- [x] 4.2 Implement `crates/factory-cli/src/merge.rs` (Status comment upsert, write/admin Input comment polling into active Role / Coordinator / human Inbox, and merge lifecycle evaluation) with unit & integration tests.

## 5. Verification
- [x] 5.1 Verify `openspec validate --all`, `just ci gate`, and `just ci itest` (Postgres) on `wrq`.
