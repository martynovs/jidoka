# Design: Factory Placement and Forge Polling

## Context

`docs/work.md`, `docs/events.md`, and ADR 0008 establish polling-only Forge integration, static Host slot tracking, and resumed reviewer Sessions.

## Decisions

- **Vitals gate admission only:** Pausing new placements without closing active Workers avoids cascading churn while preventing OOM/disk-full Failures.
- **No new MCP tool for git deltas:** Reviewers already have `git` inside their Worktree (`docs/work.md`), so passing `last_reviewed_head` (and `base_head` on rebase) is minimal and sufficient.
- **`ACTION_REQUIRED` as a Handoff:** Only a person with Forge maintainer rights can approve an outside-contributor CI run, so it goes straight to the human Inbox rather than the Coordinator.
- **GitHub conditional polling (`#1`):** `Github::open_issues` keeps an in-process, thread-safe per-page `(ETag, items)` cache (`Forge` is `Send + Sync` with `&self`), echoes `ETag` verbatim (including weak `W/"..."`), keeps existing page-limit logic, and extends `crates/forge/src/http.rs` without changing `Client::call` for Forgejo and GitLab. Cache is in-process only (restarts start with a plain poll).
