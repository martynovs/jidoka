# Design: Forge Merge Request Lifecycle and Intent Reconciliation

Tracked in GitHub issue `#9`.

## Context

- `crates/forge/src/port.rs` (`layer = "services"`) currently exposes `open_issues`, `create_issue`, `comment`, `set_labels`, `close`, and `read_file` across `forge-github`, `forge-gitlab`, and `forge-forgejo`, tested by `crates/forge-conformance`.
- ADR 0015 mandates recording non-repeatable writes (`CreateIssue`, `Comment`, `OpenMergeRequest`, `Merge`) as persisted Intents with a visible id (`ji:XXXXXX`) and reconciling via list calls before sending.
- ADR 0016 mandates that the Factory is the sole API writer and neutralises Forge quick actions / closing keywords in Agent-authored text.

## Decisions

- **Shared domain types (`crates/domain/src/{intent.rs,merge.rs}`):**
  - `intent.rs`: deterministic `VisibleId::from_u32` (`ji:XXXXXX`), `IntentKind`, `format_with_visible_id`, `contains_visible_id`, and `neutralise_comment` (prefixing lines starting with `/` and neutralising `closes #N` / `fixes #N` / `resolves #N` patterns).
  - `merge.rs`: `CiMode`, `RepairMode`, `MergeMethod` (`Merge`, `Squash`, `Rebase`, `FastForward`), `CheckConclusion` (`Pass`, `Fail`, `Pending`, `ActionRequired`, `Neutral`, `Skipped`), `CheckRun`, `RepoRules`, `MergeConfig`, `MergeInput`, `MergeDecision` (`Ready`, `WaitForChecks`, `WaitForInputs`, `AwaitingApproval`, `ReturnToDevelopment`, `Handoff`, `RulesMismatch`), and `repair_action(RepairMode, ...)` for post-merge default-branch check failures. Groups check runs by name taking only the newest run per name.
  - `crates/forge` (`layer = "services"`) depends on `jidoka-domain` (`layer = "domain"`) and re-exports `MergeMethod`, `CheckConclusion`, `CheckRun`, and `RepoRules` directly so adapters and Factory orchestration share one set of types.
- **Typed `Input` Messages (`crates/domain/src/message.rs`, `crates/factory-store`):**
  - Add `Kind::Input` and `Book::input(...)` / `Messages::send_input(project, inbox, body, at)` (SQLite, Postgres, and `Dynamic`) so polled Forge comments from Users with write/admin Access are persisted in the active Role's Inbox (or human + Coordinator Inboxes when no Agent holds the Step).
- **Uniform `Forge` port extensions (`crates/forge/src/port.rs`):**
  - Add `Error::Conflict(String)` (HTTP `409` in `from_status`, plus `405`/`422` in `merge` for head SHA mismatch or non-mergeable state) alongside `Unreachable`, `Denied`, `NotFound`, `Bad`.
  - Add `MergeRequestState` (`Open`, `Merged`, `Closed`), `MergeRequest`, and `Comment`.
  - Implement all 9 new methods (`open_merge_request`, `find_merge_request`, `merge_request`, `mark_ready`, `merge`, `list_comments`, `update_comment`, `repo_rules`, `check_runs`) across `forge-github`, `forge-gitlab`, and `forge-forgejo`:
    - **GitHub:** `/pulls`, GraphQL `markPullRequestReadyForReview` via `POST /graphql` (using `node_id` from `GET /pulls/{n}`), `PUT /pulls/{n}/merge` with `sha`, `/issues/{n}/comments` & `PATCH /issues/comments/{id}`, `GET /repos/{o}/{r}` + `GET /branches/{b}/protection`, `GET /commits/{sha}/check-runs`.
    - **GitLab:** `/merge_requests`, `PUT /merge_requests/{iid}` stripping leading `"Draft: "`/`"WIP: "` from `title`, `PUT /merge_requests/{iid}/merge` with `sha`, `/merge_requests/{iid}/notes` & `PUT /merge_requests/{iid}/notes/{id}`, `GET /projects/{id}` + `GET /protected_branches`, `GET /repository/commits/{sha}/statuses`.
    - **Forgejo:** `/pulls`, `PATCH /pulls/{index}` stripping leading `"WIP: "`/`"Draft: "` from `title`, `POST /pulls/{index}/merge` with `head_commit_id`, `/issues/{index}/comments` & `PATCH /issues/comments/{id}`, `GET /repos/{o}/{r}` + `GET /branch_protections`, `GET /commits/{sha}/statuses`.
- **SQLite & Postgres Intent store (`crates/factory-store/src/intents.rs`):**
  - `Intents` trait with `record_intent`, `pending_intents`, `complete_intent`, `intent_by_id` backed by `forge_intents (id TEXT PRIMARY KEY, project TEXT, kind TEXT, target TEXT, visible_id TEXT, body TEXT, decided_at INTEGER, completed_at INTEGER)` in both `factory-store-sqlite` and `factory-store-pg`, covered by `factory-store-conformance`.
- **Factory orchestration (`crates/factory-cli/src/{intents.rs,merge.rs}`):**
  - `intents::execute(...)`: reconciles before every write (`open_issues` for `CreateIssue`, `list_comments` for `Comment`, `find_merge_request` for `OpenMergeRequest`, `merge_request` for `Merge`), sends only when absent, and marks completed on success or verified presence.
  - `merge::upsert_status_comment(...)`: updates the existing `ji:status` comment in place via `update_comment` or creates one through `intents::execute`.
  - `merge::poll_inputs(...)`: reads `list_comments`, filters to Users with write/admin Access (skipping Factory comments and already-seen comment ids), and delivers new comments as `Kind::Input` Messages to the active Role's Inbox (or human + Coordinator Inboxes when no Agent holds the Step).
