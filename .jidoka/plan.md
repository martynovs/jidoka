# Plan: Forge polling hygiene — newest run per check, dedup, `ACTION_REQUIRED`

**Caveat.** I could not read issue #11: `gh` has no token in this Worktree and the repository is private to anonymous fetches. I asked the
Coordinator for the text and got no answer in time. This plan reads the title as tasks 2.3 and 2.4 of
`openspec/changes/factory-placement-and-forge-polling/tasks.md` and the requirements in its
`specs/forge-polling-hygiene/spec.md`. Task 2.1 is done (`ddc7911`). **Task 2.2 (more conditional endpoints, periodic full sweep) is out of
scope**, not named in the title. If the issue says otherwise, correct this first.

## What the code has today (verified by grep)

- The Forge port (`crates/forge/src/port.rs`) reads open **issues** and writes issues/comments/labels. It has no merge request, no head
  commit, no checks. `Github` is the only adapter with conditional polling.
- `factory-cli/src/poll.rs` polls issues only. Nothing in the repository tracks a merge request, an issue's branch head, CI mode, or a merge
  Step in a Wait (`rg 'ci_mode|merge_request|head_sha'` finds nothing outside the docs and the openspec change). `pipeline.rs` has a `merge`
  Step with the outcome `merged`, and nothing that waits for checks.
- A Handoff to the human Inbox exists: `Messages::send_handoff(project, body, at)`, which writes the `message_sent` Event in the same
  transaction. The `events` table takes any `kind` string.
- `docs/work.md` (CI mode `forge`) and `docs/events.md` already describe the target behaviour and `checks_awaiting_approval`. No doc work is
  needed beyond what is below.

So the issue is **mostly greenfield**: there is no existing check judging to "complete". The smallest honest change is the pure rules, the
GitHub read that feeds them, and one real caller in the poller that emits the Event and the Handoff. Tracking merge requests and the merge
Step's own Wait is a separate, larger piece (see Unsure).

## Change

1. **`crates/domain/src/checks.rs`** (new, pure, sans-io; `lib.rs` only re-exports it). Terms: Forge *check run*, Forge *check suite*; per
   `CONTEXT.md`, not "wrq job".
   - `Conclusion` enum: `Success`, `Failure`, `Cancelled`, `TimedOut`, `Neutral`, `Skipped`, `ActionRequired`, `Pending` (queued or in
     progress, no conclusion yet).
   - `Run { name, id, conclusion }`. `id` is the Forge's run id, which grows with time, so "newest" is the highest `id` for a name. No clock.
   - `judge(runs, required) -> Verdict`: group by `name`, keep only the newest run of each, then for the required names:
     - `Passed` — every required name has a newest run that is `Success`.
     - `AwaitingApproval(names)` — any newest run is `ActionRequired`. It wins over `Failed`/`Pending`: it is neither a pass nor a code failure.
     - `Failed(names)` — any newest run is `Failure`, `Cancelled` or `TimedOut`.
     - `Pending(names)` — otherwise, including a required name with no run, and `Neutral`/`Skipped` (not a pass, per `docs/work.md`). The
       wait timeout and its Decision request to the Coordinator are the merge Step's, not this change.
   - `Seen`: a set of `(head_sha, check_name)` with `fresh(&mut self, head, names) -> Vec<name>` returning only keys not seen, so a repeated
     poll yields nothing new. A failed name that is later rerun green and then fails again on the same head is a new failure: `Seen` forgets a
     key when its newest run stops being failed.
2. **Forge port** (`crates/forge/src/port.rs`): add `CheckRun` (or reuse the domain type if `forge` may depend on `domain`: check
   `just layers` before choosing; otherwise the port has its own plain struct and the poller maps it) and
   `fn check_runs(&self, repo, sha) -> Result<Vec<CheckRun>, Error>`. Forgejo and GitLab have no check runs (statuses and pipelines
   instead, `docs/research/forge-apis.md` row 5e), so their implementation is the trait's default: `Err(Error::Bad("checks of this Forge are not read"))`,
   never an empty list, which would read as "no checks" and be mistaken for a pass.
3. **`crates/forge-github/src/adapter.rs`**: `check_runs` = `GET /repos/{o}/{r}/commits/{sha}/check-runs?per_page=100`, paged to
   `MAX_PAGES`, using `Client::call` (no ETag: the answer changes whenever a run does, and 2.2 owns conditional reads). Map `status` +
   `conclusion` to `Conclusion` (`action_required` → `ActionRequired`; `stale`/unknown → `Pending`, not a pass). Use `filter=all` so
   superseded runs are returned and judged by id, not hidden by the Forge's `latest` default. That is the behaviour the spec's scenario needs.
4. **Caller** (`crates/factory-cli/src/poll.rs`): a function taking a Project and an issue's head sha that calls `check_runs`, `judge`,
   `Seen`, and for `AwaitingApproval` sends one Handoff via `send_handoff` and records the `checks_awaiting_approval` Event
   (body `{project, head, checks}`), once per `(head, name)`; for `Failed` returns the names for the merge Step to bounce on. `Seen` lives in
   `Project`/`Rows` next to the ETag state, in process.
5. **Docs**: `docs/events.md` already lists the Event; add nothing unless the Event body is worth stating. Tick 2.3 and 2.4 in `tasks.md`
   only when the whole behaviour is in, not after this slice if the merge-Step Wait is deferred.

## Tests

- `crates/domain/tests/checks.rs` (or unit tests): old `failure` + newer `success` of one name is `Passed`; old `success` + newer `failure`
  is `Failed`; two names, one rerun; `Cancelled` older than `Success` ignored; `ActionRequired` beats `Failure`; missing required name,
  `Neutral`, `Skipped` are `Pending`, never `Passed`; `Seen` returns a failure once per `(head, name)`, again on a new head, again after
  green-then-red on the same head.
- `crates/forge-github/tests/github.rs` (stub server style already there): `check_runs` maps conclusions incl. `action_required`, pages past 100,
  returns superseded runs; 403/404 map through `from_status`.
- `forge-conformance`: Forgejo and GitLab `check_runs` return `Error::Bad`, not an empty list.
- `crates/factory-cli/tests/poll.rs`: with a stub Forge returning `action_required`, one poll writes one `checks_awaiting_approval` Event and
  one Handoff in the human Inbox; a second poll writes neither; a passing rerun after a failure yields no failure.

Run through `just ci check`, `just ci test '<filterset>'`, then `just ci gate` (90% per-function coverage and CRAP apply to the new code).

## Unsure — need a decision

1. **The merge Step's Wait.** The spec says `ACTION_REQUIRED` puts the merge Step "in a Wait". The repository has no merge-request tracking,
   no branch head per issue and no typed Wait record. Building those is a separate issue-sized piece (a `merge_request(repo, branch)` read on
   the port, the head sha in the store, a Wait row). My plan stops at Event + Handoff + a verdict the merge Step will call, and says so in the
   PR. If the issue demands the Wait itself, this needs splitting or a much bigger change: say which.
2. **Where the head sha comes from** for the caller in item 4 until merge-request tracking exists. I would take it as an argument and cover it
   only with tests, which AGENTS.md calls a caller-less function. Tell me if a stub caller is not acceptable.
3. **Dedup durability.** In-process `Seen` re-emits once after a restart (like the ETag cache). A durable key in the store needs a table and
   both engines plus the conformance suite. I chose in-process; say if the Event must never repeat.
4. **Check suite vs check run.** The spec says check *suite* `ACTION_REQUIRED`; GitHub shows it on both (`check-suites`, `conclusion`).
   Check runs of a pending-approval workflow often do not exist yet, so the check-runs read alone may miss it. I would also read
   `GET /commits/{sha}/check-suites` and treat a suite with `action_required` as `ActionRequired` for its app name. Verify against the live
   API shape before coding.
5. **"Newest".** Highest run id vs latest `completed_at`. I chose id (monotonic, no clock); a rerun of the same job keeps its check-run name
   with a new id.
