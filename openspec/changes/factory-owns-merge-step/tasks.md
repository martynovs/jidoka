# Tasks

## 1. Mechanical merge Step and accepted head

- [x] 1.1 Add a Factory-owned merge Step and typed completion/return actions across the domain, Factory placement and both stores. Update the `dev` Pipeline and merger Role configuration. Update the Quint Course model and replay so a Factory Job needs no current Worker, an Agent cannot complete it, and only a confirmed merge advances it. Verify the Course replay and Factory placement tests on wrq.
- [x] 1.2 Record accepted commit, tree and Evidence references with relevant Course visits in both stores. Exercise the live `done` consumer with delayed Forge visibility, changed tree, same-tree rebase, missing SHA and changed Evidence requirements; verify no stale approval is carried into a new merge decision.

## 2. Live Forge observation and gates

- [x] 2.1 Move merge request creation and readiness into active-Course polling. Persist and reconcile draft Intents before sending; adopt one existing request and retain its identity. Cover first and repeated push, lost draft reply, development completion, closed unmerged request and a non-merge Pipeline with a pushed branch in the poller tests.
- [x] 2.2 Pass current Project settings and Forge observations into the merge evaluator. Wire Input delivery and actual thread resolution, blocking Findings, required checks and ancestry to the live poller. Verify visible Waits and no merge writes for open Inputs, stale branches, missing/incompatible settings, unavailable query data and unsupported `main` Repair modes; verify check failure return limits and `ACTION_REQUIRED` Handoffs. Document the supported CI modes and Project settings in the self-hosting guide.
- [x] 2.3 Bind changed-path evidence to the candidate commit and base, implement explicit Guarded-path approval via the UI and Manager contract and persist the typed decision in both stores. Cover incomplete path data, default-branch rules and added patterns, duplicate poll, follow-up Reply, insufficient Access, stale head and successful approval. Verify the rendered Inbox action against the running UI.
- [x] 2.4 Verify expected-head enforcement, current checks, complete changed-path evidence and merged source-head reporting across the GitHub, GitLab and Forgejo Forge adapters. Add conformance coverage for conflicts and unavailable data; no adapter may report an unsupported observation as a passing gate.

## 3. Merge reconciliation and cutover

- [x] 3.1 Record the head-bound Intent with the gate decision; reconcile before sending, re-evaluate superseded heads, and atomically complete the Intent and Course after confirmation. Exercise the production poll path with a push immediately before the Forge write, lost success reply and restart, a matching merge when the Forge issue is already closed, a merge from a different head, and competing polls. Assert Forge write counts, Course state and the recorded merge outcome.
- [x] 3.2 Remove the completion-driven Forge merge writer and migrate legacy Courses and Intents without sending old writes or silently closing uncertain work. Verify old pending Intents are reconciled read-only, non-merge Courses still finish, and a label/close retry issues no further merge. Align `docs/work.md` and the self-hosting rollout notes with the cutover.

## 4. Integration verification

- [x] 4.1 Exercise a disposable Forge Project from first push to draft, accepted review, passing checks, head-bound Guarded-path decision, merge and closure; move the head after approval and verify the replacement head requires a new decision. Run `just ci quint` and the affected Factory poller, Course replay, Findings, Evidence, Inbox and store conformance test binaries through `just ci test`.
