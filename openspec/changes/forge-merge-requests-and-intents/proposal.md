# Proposal: Forge Merge Request Lifecycle and Intent Reconciliation

## Why

Per ADR 0015 and ADR 0016, the Factory is the sole writer to a Forge's API and records Intents with visible ids (`ji:XXXXXX`) before non-repeatable writes. Today `crates/forge` and its GitHub, GitLab, and Forgejo adapters only handle issues and `read_file`: the Factory cannot open or ready merge requests, maintain a Status comment, reconcile Intents before sending, poll Forge comments as Inputs, or enforce CI mode (`forge` / `main`), Repair modes (`issue` / `block` / `rebase`), and expected-head merges.

## What Changes

- Add pure Intent & visible-id helpers (`crates/domain/src/intent.rs`) including `VisibleId` (`ji:XXXXXX`), `IntentKind`, and ADR 0016 Forge comment neutralisation (neutralising quick actions and closing keywords).
- Add pure CI mode, Repair mode, and merge-gate rules (`crates/domain/src/merge.rs`) covering `CiMode` (`forge`, `main`), `RepairMode` (`issue`, `block`, `rebase`), `MergeMethod`, `CheckConclusion`, `CheckRun`, `RepoRules`, signed-commit constraints, newest-run-per-check evaluation, `ACTION_REQUIRED` Handoffs, and open Input thread gating.
- Add `Kind::Input` to `crates/domain/src/message.rs` and `Messages::send_input` to `crates/factory-store` (SQLite and Postgres) so polled Forge comments from Users with write/admin Access are delivered as typed `Input` Messages.
- Extend `crates/forge` (`port.rs`, depending on `jidoka-domain` to share `MergeMethod`, `CheckConclusion`, `CheckRun`, and `RepoRules` without duplication) and all three adapters (`forge-github`, `forge-gitlab`, `forge-forgejo`) plus `forge-conformance` with merge request operations (`open_merge_request`, `find_merge_request`, `merge_request`, `mark_ready`, `merge` with expected head SHA), comment listing/updating (`list_comments`, `update_comment`), repository/branch rules (`repo_rules`), and commit check runs (`check_runs`).
- Persist Intents in `crates/factory-store` (`Intents` trait in `intents.rs`, implemented in SQLite and Postgres + conformance suite) and implement reconcile-before-send execution (`crates/factory-cli/src/intents.rs`), Status comment upsert, Input comment polling, and merge lifecycle orchestration (`crates/factory-cli/src/merge.rs`).

## Capabilities

### New Capabilities
- `forge-merge-requests-and-intents`: End-to-end Forge merge request lifecycle across GitHub, GitLab, and Forgejo, ADR 0015 Intent recording and reconciliation with visible ids, Status comment upsert, Input comment polling, and CI/Repair mode merge gating.

### Modified Capabilities

## Impact

- `crates/domain` (`intent.rs`, `merge.rs`, `message.rs`, `lib.rs`).
- `crates/forge`, `crates/forge-github`, `crates/forge-gitlab`, `crates/forge-forgejo`, `crates/forge-conformance`.
- `crates/factory-store` (`intents.rs`, `messages.rs`, `port.rs`, `lib.rs`), `crates/factory-store-sqlite`, `crates/factory-store-pg`, `crates/factory-store-conformance`.
- `crates/factory-cli` (`intents.rs`, `merge.rs`, `lib.rs`).
