# Pipelines, Evidence, updates and retrospectives

- **Pipeline**: The Factory polls the adopted Forge repository and advances issues through
  Triage → Plan → Develop → Review → Merge. The Factory opens a draft on the first observed
  push, marks it ready after development, and completes the merge Step only after confirming the
  Forge merge. To enable automatic merges, set the Project's CI mode and an allowed merge method in
  `.jidoka/merge.toml` on the default branch. For example:

  ```toml
  ci_mode = "forge"
  merge_method = "squash"
  ```

  In a custom Pipeline, the review Step named by `return_to_review` approves a candidate by
  taking a route directly to the merge Step. The outcome's name is up to the Pipeline.

  Treat the target branch as fixed while the Factory owns the merge. The Forge atomically rejects
  a different source commit, but its merge API does not also lock the target branch or the other
  observations. The Factory rechecks the target before dispatch and stops for reconciliation if
  the Forge reports that it changed.
  Configure at least one required Forge check on the default branch. On GitHub, the Factory needs
  to read the test merge commit and its checks, and GitHub must report the pull request as mergeable
  with passing statuses. Use manual merges if classic branch protection restricts which users,
  teams, or apps can update the branch. CI mode `main` does not automatically
  merge until the Factory supports its Repair modes. The merger Role's `merge_returns` in
  `.jidoka/roles.toml` limits automatic returns for failed checks, required rebases, and blocking
  Findings (default: 3).
  Courses already at a legacy Agent-owned merge Step need human reconciliation; the Factory will not
  send legacy merge Intents. Upgrade the Factory before its Outposts so an Outpost can wait for
  explicit acceptance of `done` before closing an Agent terminal. To pause automatic merging,
  remove the Project's merge settings rather than restoring the completion-driven writer.
- **Guarded paths & Findings**: Blocking Findings gate Step progression. Decide Guarded-path
  Handoffs in **Inbox & Failures** or through a Manager. Approval applies only to the displayed head
  and Guarded paths. **Resolve Input** covers the comment text shown; a change to that text can
  reopen the Input. **Merge Waits** in the Inbox shows what is holding an issue.
- **`wrq` Evidence**: Steps declaring `[*.steps.evidence]` require passing `wrq` job ids whose
  content hash matches the pushed branch head tree SHA; missing/stale Evidence returns an actionable
  `done refused:` Reply to the Agent without closing its terminal.
- **Web UI Self-Update**: Factory admins can inspect Factory and Outpost versions/SHAs and trigger
  updates from the **Overview** and **Outposts & Enrolments** tabs. Outpost updates exit cleanly
  without closing active Agent terminals or touching Worktrees; systemd restarts the new binary
  which re-adopts running Workers and reports completion.
- **Offline Retrospectives**: For SQLite, replace the example paths with the paths to the
  existing databases. Use the Factory database to find escalations the Coordinator may have
  missed and to summarize OpenTelemetry Usage by Worker, issue, Role and Project:

  ```sh
  jidoka-factory --db /path/to/factory.db retro misses
  jidoka-factory --db /path/to/factory.db retro usage
  ```

  Use the Outpost database to rank patterns of refusals across collected Sessions:

  ```sh
  jidoka-outpost retro --db /path/to/outpost.db
  ```
