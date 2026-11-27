# Evidence: how a later Step relies on an earlier Step's CI result without running CI again

Research date 2026-11-26. Terms are in [`CONTEXT.md`](../../CONTEXT.md); how a Step ends is in [work](../work.md#moving-a-pipeline-forward), [events](../events.md) and [ADR 0004](../adr/0004-only-an-explicit-done-advances-a-pipeline.md). Claims are cited (an external URL, or a repository `file:line`), or marked **measured** (a read-only command run here, 2026-11-26), **inference** (my reasoning) or **unverified**. Quotes were read from the pages named; the SLSA pages read are the retired v1.0 ones, which say v1.2 is current. "Receipt" was the owner's working name through section 7; the owner then chose **Evidence** (section 8), and the sections that weigh the alternatives keep the older word.

| Subject | Version and date |
|---|---|
| wrq | 0.1.0, protocol 5 (`wrq version`, measured); job records read with `wrq status --json`, which submits nothing |
| Forgejo | source at `65ebb4f4cea6` (branch tip of <https://codeberg.org/forgejo/forgejo>, 2026-11-26) and its swagger `templates/swagger/v1_json.tmpl` at the same tip |
| in-toto | Attestation Framework Statement v1; in-toto specification (`in-toto-spec.md`, master) |
| SLSA | v1.0 pages (`requirements`, `provenance`, `verifying-artifacts`) |
| GitHub, Gerrit, Zuul, bors-ng | docs as served 2026-11-26; Zuul's own pipelines read from OpenDev's `openstack/project-config` master |

## Summary

- Every mature system binds a result to **the thing tested** (a commit SHA, a patch set, a content digest), lets **a named identity other than the author** issue it, and **does not carry it over** when the thing changes (GitHub statuses are per SHA; Gerrit votes are per patch set unless a `copyCondition` copies them; in-toto subjects are matched "purely by digest"). The author never vouches for their own work.
- In this repository the gate cannot see git at all: `just ci gate` uploads the working tree **with no `.git`** (`ci/job.Dockerfile:8-10`, `.dockerignore:6`), so what a green gate says is exactly "this tree passes". A **tree hash** is therefore the exact binding, not an approximation, and a rebase that leaves the tree unchanged keeps a Receipt valid.
- wrq's job record has the outcome, the recipe name, a job id and a digest of the uploaded tree, but **no commit and no clean/dirty flag** (measured). An id handed over by an Agent therefore proves nothing about *which* tree ran: it may have been a dirty Worktree.
- **Decision (the owner, 2026-11-26):** the Agent names the wrq job ids as **Evidence**, the Pipeline says which jobs a Step needs, and the **Factory verifies them against wrq's API**: the job is from this Project, issue and Worktree, it passed, and its recorded commit and content hash match the branch head on the Forge. wrq is changed to record them. Full model in [section 8](#8-the-model-after-the-owners-decisions-2026-11-26); the sections that weigh the alternatives (3 to 7) are what led there.
- Cost: gate runs per issue go from `2n + 1` to `n` (plus one only when main moved before merge), `n` being the number of review visits ([section 6](#6-roles-the-brief-and-the-cost)).

## 1. What the repository does today

- **How a Step ends.** An Agent calls the `done` tool with an outcome (`crates/outpost-cli/src/mcp.rs:367`, which accepts only `outcome`, at most 256 bytes); the Outpost records an `agent_done` Event; the Factory's driver looks at each Event once and calls `Course::done` (`crates/factory-cli/src/drive.rs:266-310`, `crates/domain/src/pipeline.rs:246`). The Course checks two things only: the done is the current Worker's and the outcome has a route. A refusal is recorded and the cursor moves on (`drive.rs:255-262`); the Agent is not told.
- **The Agent is closed about 15 s after it says done** ("the Outpost closes the Agent of a Worker a little after (15 s) the Agent says its Step is done", `docs/architecture.md:78`), before the Factory has decided. A refusal the Agent cannot see is a refusal it cannot fix in the same turn.
- **ADR 0013 already gives `done` a typed payload** (Findings) and lets a Step compute its outcome from it; the code has not caught up (`mcp.rs` takes `outcome` only). A Receipt is the same kind of extension.
- **The gate runs three times.** `.jidoka/roles.toml:29` (developer: "Run `just ci gate` before you say you are done"), `:38` (reviewer: "Run `just ci gate` for what the checks say") and `:45` (merger: "let `just ci gate` pass once more"). The default Pipeline is `plan -> develop -> review -> merge`, review routing `changes_requested` back to `develop` (`pipeline.rs:295-325`).
- **A "CI result" Event is already in the vocabulary** (`docs/events.md:8-9`: "a CI result from a run an Agent started") and a Wait may name CI (`CONTEXT.md`, Wait). `rg 'ci_result'` over `crates/` finds nothing: it is documented, not built.
- **There is no mechanical Job in code** (`rg -i mechanical crates` finds nothing); `docs/work.md` describes them ("a clean merge can be a Job done mechanically").
- **The Agent is unrestricted and holds the Outpost's git credentials** (`docs/architecture.md:78`: Claude Code with `--dangerously-skip-permissions`, "the git credentials of its Outpost"). It runs as the same OS user as the Outpost, so, as `docs/research/agent-mcp-auth.md` found, nothing readable by the Agent is secret from it.
- **What a gate run is.** `just ci gate` runs `wrq run gate` (`just/ci/run.sh`); `.wrq.toml` pins the image in the job's `env` (`JIDOKA_CI_TAG`), the recipe is the repository's own `gate` (`just/gate.justfile`). The job's input is "the working tree as `git status` shows it, untracked files included, and nothing else" (`.dockerignore:1-3`), copied by `COPY . /work` (`ci/job.Dockerfile:8`), which fails the build if `.git` or `tmp` got in (`:9-10`). `just/scripts/quiet.sh` prints `gate: passed in Ns, log tmp/gate.log` and nothing that names the job.
- **What wrq records (measured, `wrq status --json`, fields only).** Per job: `id` (32 hex digits for container jobs), `name` (the entry, `gate`), `args`, `phase` and `outcome` (`Ended`, `Passed`), `attempts[]` (`exit_code`, `ran_s`, `started_at`), `submitted_ms`, `tree` (a path under `/var/lib/wrq/archives/` named by a 64-hex digest), `source` (`project`, `worktree`, `branch`, `agent`) and `forgejo`/`ci` (both null for these jobs). There is **no commit id and no dirty flag**. How the archive digest is computed, and whether it equals a function of the git tree, is **unverified**. `wrq mcp` serves "the queue, the hosts, one job and its log" read-only from the coordinator's `WRQ_URL`; whether a client other than the submitter is authenticated is **unverified**. `wrq forgejo check` exists ("Forgejo CI through wrq": a runner registration and an API token); nothing in this repository uses it (no `.forgejo/`), and whether wrq posts commit statuses is **unverified**.

## 2. What the sources say

### in-toto and SLSA

- **Subject.** A Statement is "the middle layer of the attestation, binding it to a particular subject"; `subject` is an array of descriptors, "Each element MUST have `digest` set", "Subject artifacts are matched purely by digest, regardless of content type", and "Subjects are assumed to be _immutable_". `predicateType` is a URI naming the predicate's type; `predicate` carries the claim ([Statement v1](https://github.com/in-toto/attestation/blob/main/spec/v1/statement.md)). The page does not say who signs or what policy applies.
- **Verifier.** SLSA's verifier "verif[ies] the envelope's signature using the roots of trust", checks that "that statement's `subject` matches the digest of the artifact in question", looks up the builder by `builder.id`, and compares `buildType` and `externalParameters` with expected values, rejecting unrecognized parameters ([verifying artifacts](https://slsa.dev/spec/v1.0/verifying-artifacts)). "Expectations are known provenance values", set by the producer, trust on first use, or defined in source.
- **Who may issue.** "The build platform is responsible for generating provenance"; at L3 "Provenance MUST be strongly resistant to forgery by tenants" and the signing secret "MUST NOT be accessible to the environment running the user-defined build steps" ([requirements](https://slsa.dev/spec/v1.0/requirements)). The party whose work is attested is a **tenant**, and a tenant cannot be the issuer.
- **What the evidence names.** `builder.id` ("the trusted build platform"), `externalParameters` (what a tenant controlled), `resolvedDependencies`, and `metadata.invocationId` ("Identifies this particular build invocation", for finding logs) ([provenance](https://slsa.dev/spec/v1.0/provenance)).
- **Steps and expected inputs.** in-toto's layout is "a signed file that dictates the series of steps"; each step names its `pubkeys` (a functionary "is uniquely identified by the public key"), a `threshold`, and `expected_materials` / `expected_products`, "used to ensure that no materials or products were altered between steps". Link metadata records materials and products by hash. Verification checks the layout's signature, refuses an expired layout ("Clients MUST NOT trust an expired file"), loads link metadata per step, checks it is "signed by the intended functionary" and applies the artifact rules with `MATCH` ([in-toto specification](https://raw.githubusercontent.com/in-toto/docs/master/in-toto-spec.md), sections 1.7, 4.3, 4.4, 5.2, 5.3). Note what expires: the **policy** (layout), not the evidence (link).
- **Staleness.** Evidence is about one digest; a new digest has none. Nothing in either spec "refreshes" an attestation (inference from the subject rule).

### Commit statuses and check runs

- **GitHub.** A status is created with `POST /repos/{owner}/{repo}/statuses/{sha}`; "Users with push access in a repository can create commit statuses for a given SHA"; state is `error`, `failure`, `pending` or `success`; the `context` is "A string label to differentiate this status from the status of other systems" ([statuses](https://docs.github.com/en/rest/commits/statuses)). A check run is for "a specific commit" (`head_sha`), and "Write permission for the REST API to interact with checks is only available to GitHub Apps"; the conclusion `stale` can be set by "only GitHub" ([check runs](https://docs.github.com/en/rest/checks/runs)). Branch protection: with the strict setting "The branch **must** be up to date with the base branch before merging"; "Dismiss stale pull request approvals when new commits are pushed" dismisses a review when "the diff changes"; and a required check set "by any other person or integration" than the one expected does not allow merging ([protected branches](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches)). So GitHub has two tiers: a status anyone with push may write, and a check only an installed App may write.
- **Forgejo.** `POST /repos/{owner}/{repo}/statuses/{sha}` needs `reqToken()` and `reqRepoWriter(unit.TypeCode)` and takes `context`, `description`, `state`, `target_url` (`routers/api/v1/api.go:1094-1096`, `routers/api/v1/repo/status.go:23-80`, swagger `CreateStatusOption`). The stored status keeps `CreatorID` and the API returns `creator` (swagger `CommitStatus`; `models/git/commit_status.go:44`). Branch protection has `enable_status_check`, `status_check_contexts`, `block_on_outdated_branch`, `dismiss_stale_approvals`, `ignore_stale_approvals` (swagger `BranchProtection`). **Required contexts are matched by glob against the latest statuses of the head SHA and the creator is not read** (`services/pull/commit_status.go:23-75`, `:128`): any writer can satisfy a required context. A combined status for a ref is `GET /repos/{owner}/{repo}/commits/{ref}/status` (`api.go:1102`); a commit's tree is in the commit object (swagger `RepoCommit`, `git/commits/{sha}`).
- **What the status is bound to:** the SHA and a free-text context. Neither forge's status carries the tree, the recipe or the image: those are whatever the context name and the description say (inference). A new commit has no status (a new SHA); the old one stays on the old SHA.

### Gerrit

- **Per patch set, copied by rule.** "Whether votes are sticky when a new patch set is created depends on the copyCondition of the label"; a vote not copied is "outdated". The matchers include `changekind:NO_CODE_CHANGE` ("the same code diff (including context lines) as the previous patch set"), `changekind:TRIVIAL_REBASE`, `is:MIN` and others ([labels](https://gerrit-review.googlesource.com/Documentation/config-labels.html)). Defaults: `defaultValue` 0; `copyCondition` has no stated default.
- **Who may vote.** "For every configured label `My-Name` ... there is a corresponding permission `label-My-Name` with a range"; the docs suggest you "might want to limit access right to the +1 `Verified` label to the CI system only" ([access control](https://gerrit-review.googlesource.com/Documentation/access-control.html)).
- **Submit requirements** are "rules that define when a change can be submitted", with `applicableIf`, `submittableIf` (mandatory) and `overrideIf`; the example is `submittableIf = label:Verified=MAX AND -label:Verified=MIN`; they are "evaluated whenever a change is updated" ([submit requirements](https://gerrit-review.googlesource.com/Documentation/config-submit-requirements.html)). `overrideIf` is the sanctioned waiver.

### Zuul

- **Check and gate are different pipelines with different managers.** `independent`: "Every event in this pipeline should be treated as independent"; `dependent`: "designed for gating ... ensures that every change is tested exactly as it is going to be merged into the repository" ([pipeline config](https://zuul-ci.org/docs/zuul/latest/config/pipeline.html)). "A gating system should always test each change applied to the tip of the branch exactly as it is going to be merged"; later changes are tested on top of those ahead of them, and "changes that were expecting it to succeed are re-tested without the failed change" ([gating](https://zuul-ci.org/docs/zuul/latest/gating.html)).
- **Check's result is an entry ticket, not a replacement.** OpenDev's `check` pipeline reports `Verified: 1`; its `gate` pipeline `require`s on the current patch set `Verified: [1, 2]` **by `username: zuul`**, plus `Workflow: 1`, with `current-patchset: True`, and then **re-tests** and reports `Verified: 2` and `submit: true` ([pipelines.yaml](https://opendev.org/openstack/project-config/src/branch/master/zuul.d/pipelines.yaml), lines 5-90). The pipeline docs say nothing of a gate reusing a check pipeline's results; `supercedes` only exists so that resources are not spent "running near-duplicate jobs simultaneously". Zuul spends CI twice on purpose; the first result decides only whether the second is worth starting.

### Merge queues and merge trains

- **GitHub merge queue:** "creates temporary branches with a special prefix to validate pull request changes", bundling each pull request with "the latest target branch and any pull requests ahead of it"; it "will wait for required checks to be reported", so CI must run on the `merge_group` event; a failure removes the pull request and the rest are rebuilt ([merge queue](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue)). "Rebase and merge" "Always updates the committer information and creates new commit SHAs" ([merge methods](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/about-merge-methods-on-github)).
- **bors-ng:** "creates a merge commit, merging the main branch with all the pull requests that make up the batch", pushes it to `staging`, relies on the CI ("bors is not a replacement for your CI system"), and "If the build passes, the main branch gets fast-forwarded to meet the staging branch" ([README](https://github.com/bors-ng/bors-ng/blob/master/README.md)).
- **What they share:** the unit that is tested is the **merged result**, a commit the author never made; the author's earlier result does not stand in for it.

### Content-addressed results, and rebases

- Bazel's remote execution API looks a result up by the digest of the Action (command digest and input root digest: `input_root_digest`, `ActionCache.GetActionResult`, "Retrieve a cached execution result"), and has `do_not_cache` ([remote_execution.proto](https://github.com/bazelbuild/remote-apis/blob/main/build/bazel/remote/execution/v2/remote_execution.proto), lines 157-169, 687). This is the closest match to "bind the result to the inputs, not to history": the same inputs are the same action whoever asks.
- `git patch-id` is "a sum of SHA-1 of the file diffs associated with a patch, with line numbers ignored"; two equal ids are "almost guaranteed to be the same thing" ([git-patch-id](https://git-scm.com/docs/git-patch-id)). It identifies the **change**, which a rebase keeps; the **tree**, which a test sees, changes with the base. A patch id is the wrong key for a test result (inference).
- In this repository, afactory (research, `docs/research/afactory.md:53,129`) makes the same two moves: ports that are `same_as` / `derived_from` so "a verdict provably judges the final tree", and "CI repair needs every required check finished on the exact head".

## 3. Four ways to make a Receipt trustworthy (inference)

Threats: **claim** (the Agent says green without a run), **wrong subject** (a real green run on a dirty tree, an older commit, another recipe, another Project), **forgery** (an unrestricted Agent writes the evidence itself), **stale** (the code moved on).

| | (a) The Agent's claim in `done` | (b) Factory reads the Forge's commit status of the pushed commit | (c) The Outpost runs the check on the pushed commit and issues the record | (d) The Factory asks wrq for the job |
|---|---|---|---|---|
| What the Agent must do to forge it | Type it. | Post a status with the Outpost's git credentials it already holds, if they have `write:repository` (Forgejo asks only for "repo writer" and does not read the creator, `commit_status.go:23-75`). Not forgeable if CI posts under an account whose token never reaches the Host. | Write the Outpost's own store or run its own `wrq`: same OS user, so possible, but it is then forging every `agent_done` as well. No new weakness class. The tool takes no run id from the Agent. | Cannot edit wrq's record. Can submit a job on any tree it likes and name its id (the wrong-subject threat). |
| Binds to | Nothing. | SHA and a context string; not tree, recipe or image. | Whatever the Outpost recorded: Project, check, commit, tree, run, result. | The job's own record: outcome, recipe name, upload digest; **no commit** (measured). |
| Wrong subject | Anything. | Closed for the SHA; open for what CI ran for that SHA (wrq uploads a Worktree, so a status posted from a submitter's tree says nothing about the commit). | Closed: the Outpost submits from a clean checkout of the pushed commit and refuses a dirty or unpushed Worktree. A race on its scratch checkout by a hostile same-user Agent remains. | Open, as above, unless wrq records the commit and clean state (a change to wrq). |
| Stale | Nothing checked. | New SHA has no status: refused. | Tree compared with the Forge head: refused. | Must be joined to a commit by someone else. |
| CI or Forge down | Not noticed. | Forge down is a Failure already; CI down leaves `pending`: a Wait. | Outpost down or wrq down: no Receipt, a Wait naming CI. | Factory must reach wrq's coordinator (`WRQ_URL`); reachability and auth from the Factory are **unverified**. |
| Portability | Any CI. | Every Forge has statuses (`docs/research/forge-apis.md` row 5e), if CI posts them. | Any CI that a command can run and report; the Project names the command. | wrq only. |

- **Forgeable by an unrestricted Agent today:** (a) always; (b) when the credentials it holds can write statuses, and always for the context/SHA of its own commit if CI is not the poster; (c) only by compromising the Outpost's store, which equals forging a done; (d) not forgeable as a result, forgeable as a subject.
- **The issuer.** The result must come from the **CI** (it is the one party the Agent cannot edit); the binding of that result to a commit must come from whoever **submitted** the work, and that cannot be the Agent. The Outpost is the one party that is trusted by the Factory already (`agent_done` is its word about the Agent), sits beside the CI client, and can refuse a dirty Worktree. The Factory is the **verifier and holder**, not an issuer: it has no CI client and the CI is not one product (Projects sit on any Forge). SLSA's vocabulary: the CI is the builder, the Outpost the provenance generator, the Factory the verifier (inference).
- **Option (b) stays useful as a second source:** for a Project whose CI posts statuses under its own account, the Factory can require the Receipt and the status (creator, SHA) to agree. That needs the Forge port to read a commit status and a branch head, which it cannot do yet (`docs/architecture.md:3`).

## 4. What a Receipt binds to (inference)

| Field | Why | Rule |
|---|---|---|
| Project | A SHA or tree in a fork or another Project is another work | Match the Course's Project. |
| Check name (`gate`) and the command the Project configured for it | "Which recipe" | The Step's `needs` names the check; the Receipt names the command that was run. |
| Commit and **tree** | The gate sees only the tree (`ci/job.Dockerfile:8-10`); the commit is for people and for the Forge | Valid for a head whose tree equals the Receipt's tree. |
| Image and toolchain | The gate depends on them | Already in the tree: `JIDOKA_CI_TAG` is in `.wrq.toml`, the toolchain in `rust-toolchain.toml`. Record the tag for display only. |
| Result and run reference | The result; where the log is | `passed` only is a Receipt. A failure is an Event, not a Receipt. The run reference (wrq job id) is optional: `just ci gate` does not print it today. |
| Issuer and time | Audit; the Outpost must be one the Project lists | Outpost id, `finished_ms`. |
| Issue and Worker | Audit, not validity: equal trees are equal results whoever asked | Recorded, not matched. |
| Expiry | | None in v1. in-toto expires the **policy**, not the evidence; SLSA expires nothing. A Project may want an age limit for drift (a yanked crate, a moved image); that is an owner's call. |

- **A new push after review.** The head's tree changes; no Receipt matches; the Step needing one is refused. For a push made by the Developer after `changes_requested`, `review` is entered again, so the Receipt is needed again: the loop costs one run per round.
- **A rebase by the merger.** The SHA always changes. The Receipt **carries over exactly when the tree is equal** (a rebase onto a main that has not moved, over commits that changed nothing, or an amended message). When main moved, the tree has changed and the result is a commit nobody tested, which is what Zuul's gate and the merge queues exist to avoid; the merger must obtain a new Receipt for the rebased tree. The weaker rules ("same patch id", Gerrit's trivial-rebase matcher) accept a tree nobody ran and are rejected here.
- **A review's approval** should bind the same way (GitHub and Forgejo dismiss stale approvals; Gerrit's `copyCondition`). Today `approved` is a bare outcome. Binding it to the reviewed tree is the same mechanism and is listed as an open question, not designed here.
- **CI down.** No Receipt can be made, so the Step cannot be left: the issue is in a Wait that names CI (`CONTEXT.md`, Wait). After a limit the Factory sends the Coordinator a Decision request; only a person or their Manager may waive (Gerrit's `overrideIf` is the shape), recorded with who and why. The Coordinator may not waive: ADR 0004 refuses letting it "stand in for a stalled Agent".
- **An Agent that edits `.wrq.toml` or the justfile so the gate passes.** The Receipt says "this tree passes its own gate"; the reviewer reads the diff of those files. This is not solvable by a Receipt (inference); the Role's Brief tells the reviewer to look.

## 5. Where it sits in the model (inference)

**A stored fact beside the Course, written by its own Event; the done carries nothing new.** Reasons: the Receipt is issued before the done, not by it; it can be reused by two later Steps and survives a changes-requested loop; and an Agent's done must not be the channel (the thing an Agent can influence). It is the same shape as Findings (a record of its own), and it is recorded in the same transaction as its Event ([ADR 0007](../adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).

- **Event:** the Outpost reports `receipt_issued` (the "CI result" of `docs/events.md:9`, made typed): Project, check, commit, tree, run reference, result, times. The Factory's driver verifies it (the Outpost is the one the Project lists and has a current Worker on this issue; the check is one the Pipeline names; the result is `passed`) and writes a `receipts` row. A refused Receipt is an Event too, like `Skipped`.
- **Domain machine:** `Course` stays pure and gets the facts passed in, like `Pipeline`:
  - `Step { needs: Vec<CheckName> }` in the Pipeline definition; `Pipeline::new` rejects a Step that needs a check no tool of its Role's earlier Steps can produce (`Invalid::NeverProduced`), as it rejects `Dangling` and `Unreachable` today.
  - `Course::done(pipeline, outcome, standing)`, where `standing` is the tree of the issue's branch head as the Factory saw it on the Forge and the set of held Receipts' `(check, tree)`; a new `Refusal::NoReceipt(check)`.
  - **A `needs` applies twice:** to a route **into** the Step (review is not started on an unverified head) and to the Step's own **done** (merge is not done unless the tree that landed has a Receipt). One declaration, two moments.
- **The head is the Factory's observation, not the Agent's.** It polls the Forge ([ADR 0008](../adr/0008-the-factory-polls-forges-and-takes-no-webhooks.md)); the Forge port needs "read a branch's head and its tree" and, optionally, "read a commit's statuses".
- **Telling the Agent.** A refusal at the Factory is invisible to an Agent that is closed 15 s after its done (section 1). The Outpost's `done` tool therefore pre-checks the same rule against its own record of Receipts and answers the Agent with the reason, before it records the Event; the Factory decides all the same.
- **Pipeline definition** (illustration, TOML as the layers of `docs/work.md#configuration-and-briefs` use):

```toml
[checks.gate]            # what the Outpost runs, on CI, in a clean checkout of the pushed commit
run = "just ci gate"
[[step]] name = "develop"  role = "developer"  routes = { done = "review" }   needs = ["gate"]
[[step]] name = "review"   role = "reviewer"   routes = { approved = "merge", changes_requested = "develop" }  needs = ["gate"]
[[step]] name = "merge"    role = "merger"     routes = { merged = "end" }     needs = ["gate"]
```

  `develop` needs it to leave; `review` needs it to be entered and does not run the gate; `merge` needs it to leave, for the tree that landed.
- **Quint, `specs/course/course.qnt`.** Extend the state with `head` (the number of the tree the branch holds, bumped by `push` and by `rebase`, which may keep it), `rcpt` (the set of trees with a Receipt) and ghosts `badMove`-style: `badEntry` (a route into, or a done of, a Step that needs a Receipt was taken while the head's tree had none) and `refusedStale` (a witness). Actions: `push` and `rebase` (change `head`, and the tree only sometimes), `ciPasses(tree)` (adds to `rcpt`, **only** this action and never `wild`), and `advance` / `wild` unchanged except that `applyDone` consults `rcpt`. A knob `RECEIPT_CHECKED = true`, in the style of `ROLE_CHECKED` and `CURRENT_CHECKED` (`course.qnt:16-17`): with it false the invariant must fail.
  - **Invariants:** `NoAdvanceWithoutReceipt = not(s.badEntry)`; `ReceiptsOnlyFromCI`: `rcpt` contains no tree that `ciPasses` did not add (a mutant where `done` adds one must break it); and a witness that a Course reaches the end through a rebase that kept the tree.
  - **Replay** (`crates/factory-cli/tests/course_replay.rs`): the driver is run over a real store with `Observed` extended by `head` and the held Receipts, steps `push`, `rebase` and `ciPasses` becoming a store write of the Forge snapshot and a `receipt_issued` Event, and the comparison after each step as for `at` and `c0..c3` today.

## 6. Roles, the Brief and the cost

| Role | Today | With Receipts |
|---|---|---|
| Developer | iterates, then `just ci gate`, then done | iterates with `just ci check` and `just ci test`, commits, pushes, calls the tool **`verify`** (the Outpost runs `gate` on the pushed head and answers with the log and, when green, the Receipt), then done. Produces the Receipt. |
| Reviewer | runs `just ci gate` | runs **no** gate; the Brief says the head's checks are green and names the Receipt (tree, check). It may run `just ci test '<filterset>'` for one test it doubts. |
| Merger | rebases, `just ci gate`, fast-forwards | rebases; **if the tree is unchanged, nothing to run**, and the Factory sees the Receipt carry over; if main moved, calls `verify` again on the rebased head (the one Role that may still produce a Receipt after review), then fast-forwards. |
| Anyone | | `just ci gate` by hand still works and still prints its result; it issues nothing. |

- **`verify` takes no run id.** The Outpost refuses a dirty Worktree or a head not on the Forge (Leftovers), checks the head out in a scratch directory it owns, submits the Project's command there (`wrq submit gate --json`, `wrq wait`, then `wrq status <id> --json` for outcome, id and upload digest), and reports. A job of 30-60 minutes is longer than a tool call should hold: start it, return at once, and deliver the result as a Reply to the Agent's Inbox, which the Brief already tells a Worker to wait on (`docs/self-hosting.md`, second run: "stay in its turn and read `inbox`"). Whether Claude Code, Codex and Pi tolerate a long MCP call is **unverified**; this avoids needing to.
- **The Brief** gets a fixed section for any Role whose Step `needs` or produces a Receipt: what the Step needs, how to obtain it (the `verify` tool), and that a gate run by hand counts for nothing at the Factory. The reviewer's `roles.toml` text loses its `just ci gate` sentence; the developer's and merger's change to `verify`.
- **Gate runs per issue**, `n` the number of review visits (so `n - 1` rounds of changes requested), no red runs counted:

| | before | after |
|---|---|---|
| Developer | `n` | `n` |
| Reviewer | `n` | `0` |
| Merger | `1` | `0` if main did not move (tree equal), else `1` |
| Total | `2n + 1` | `n`, or `n + 1` |
| `n = 1`, `n = 2`, `n = 3` | 3, 5, 7 runs (90-180, 150-300, 210-420 minutes of CI at 30-60 min) | 1-2, 2-3, 3-4 runs |

  The reviewer also stops waiting 30-60 minutes for its own run, so the wall time of a round falls by that much (inference). A red `verify` costs the same in both worlds.

## 7. The term

CONTEXT.md has no term for it. `rg -i receipt` finds the word only in research notes, in ordinary senses (`command-delivery.md`: receipt of a message; `afactory.md:55-56`: afactory's own typed "receipt"), not in the glossary.

| Candidate | For | Against |
|---|---|---|
| **Receipt** | The owner's word; says "handed over by the party that did it, for a thing, to be shown later"; an Agent needs no explanation; not a verdict and not a credential | Slight ordinary-English suggestion of payment; the Receipt is made by the Outpost, which is the receiver of nothing |
| Attestation | The exact term of in-toto and SLSA | Long; implies a signature and a signer, which the first slice has not; "attest" reads as the Agent attesting |
| Evidence | Plain | A mass noun; not a thing a Course holds one of; "evidence" in the research notes means any reading |
| Proof | Short | Overclaims: a green gate proves nothing about the change |
| Certificate | Familiar from TLS | Clashes with X.509 and passkeys in `docs/access.md`; implies authority and expiry |
| Verdict | | Taken: ADR 0004 and `docs/work.md` call the done's outcome "a verdict" |
| Clearance, Pass | | "Pass" is the outcome of the check itself; "Clearance" is invented |

**Recommend `Receipt`.** Two cautions to put in the glossary entry: write "a Receipt for the `gate`" (the noun "check" collides with the `just check` recipe, so the entry names the check by its configured name), and never "gate" for the thing (ADR 0013's "a gate on Findings" and `just gate` already use it).

> **Receipt**:
> What an Outpost issues after the check named in a Project's configuration passed on CI for a commit a Worker pushed: the Project, the check, the commit and its tree, and the CI's result. A Step that needs a Receipt is neither entered nor marked done unless the Factory holds one for the tree of the issue's branch head.
> _Avoid_: attestation, proof, certificate, evidence, verdict (that is a done's outcome), approval

## 8. The model, after the owner's decisions (2026-11-26)

The owner chose option (d) of section 3 and changed what it needs from wrq. The Agent is trusted: it may miss something or name the wrong thing, and the Factory's job is to point at it and ask for what is missing or wrong. That removes the forgery threat from the design and leaves the mistakes: a wrong job, a job of another issue, a run on a dirty tree, a result that is stale. The Outpost-issued Receipt of section 3 (c) and its `verify` tool are not built.

1. **Evidence is job ids.** An Agent that ends a Step names the wrq job ids that show its work passed (the `done` tool gains the list; ADR 0013 already gives `done` a typed payload). The term is **Evidence**, the owner's word; the section 7 candidates and their trade-offs stand, and "Receipt" is not used.
2. **The Pipeline names the source.** A Step says which Evidence it needs and from where: the source `wrq` and the job names to check (`gate`). A Step with no such entry needs none: Evidence is required only where configured.
3. **The Factory verifies each job id against wrq's API**, and the Course refuses the Step's done, or a route into the next Step, until every named job is ok:
   - the job exists and its name is one the Pipeline asked for;
   - it is from this Project, this issue and this Worker's Worktree (wrq's job record already has `source`: `project`, `worktree`, `branch`, `agent`);
   - its outcome is `Passed` and its phase `Ended`;
   - its recorded commit and content hash match the head of the issue's branch on the Forge (below).
4. **A refusal says what is missing or invalid, to the Agent**, which fixes it and ends the Step again. A refusal the Agent cannot see is no use (section 1: it is closed 15 s after its done), so the Agent stays open until the Factory has accepted the done, and the reason reaches it as a Reply in its Inbox.
5. **wrq changes (the owner's, they are adjusting wrq):** `wrq run` records the git commit it was run on and a **content hash** of what it uploaded, and `source` carries the issue. The content hash is the git tree id of the uploaded tree as `git` would write it (untracked files in, ignored files out), so an equal id means the run saw exactly the commit's tree and a dirty tree has another id: no clean flag is needed. The Factory compares it with the tree of the branch head, which the Forge port must learn to read.
6. **The Factory reaches wrq** through wrq's API at a configured address with a credential of its own, sealed like a Project's token. Whether wrq's API authenticates such a client is unverified (section 1) and is part of the wrq change.
7. **A failure to verify is a Failure, not a refusal.** wrq unreachable, a job id that does not exist, a record the Factory cannot read: alert, and put a message in the human Inbox. The other research (extending Failure reports the same way) owns the shape of that report.
8. **Roles.** The developer ends `develop` with the ids of its gate runs. The reviewer runs nothing: its Brief names the Evidence the Factory holds for the head. The merger ends `merge` with Evidence for the tree that landed; when main did not move the tree is equal and the earlier Evidence still matches, otherwise the merger runs the gate again and names it.
9. **Staleness** is the same comparison: Evidence is valid for a head whose content hash equals the job's. Any push after the Evidence changes the head and the Step needing it is refused.
10. **Specs.** As section 5: `Step` gains the Evidence it needs, `Course::done` is given the head's content hash and the verified jobs, `Refusal::NoEvidence`; `course.qnt` gains `head`, the set of hashes with a verified job, `push`, `rebase` and `ciPasses`, a knob `EVIDENCE_CHECKED`, and the invariant `NoAdvanceWithoutEvidence`.

## 9. What the owner decided, and what is open

| Question | Decision |
|---|---|
| Is wrq the owner's to change? | Yes: it records commit and content hash and the issue, and its API is made usable by the Factory. |
| Who is trusted? | The Agent, as it is for `agent_done`. The Factory points at what is missed and requires it filled in. |
| Approval bound to the reviewed tree | Open; explained below. |
| CI or wrq down | A Failure, alerted, with a message in the human Inbox. |
| Evidence by default or only when configured | Only when the Pipeline configures it. |
| Cheaper check for a docs-only issue | Open; the Pipeline naming the job allows it. |
| Expiry | None, as no one asked for it. |

**Approval bound to the reviewed tree.** A review approves one version of the code. If anything is pushed to the branch after the approval and before the merge (a replaced developer that was still running, a person, a Worker of another issue that shares the branch), the merge would land code the reviewer never saw. GitHub and Forgejo call the guard "dismiss stale approvals": a new commit drops the approval. Here it would be: `approved` records the content hash of the head the reviewer saw, and the merge Step is refused, and the issue goes back to review, when the head's hash differs. It is the same comparison as for Evidence and needs no new source. It is cheap and can wait, since the Pipeline's merge Step is entered right after the approval and the window is short.

## 10. The smallest first slice

**The developer's Evidence required by the reviewer's Step**, on the `wrq` source:

1. **wrq:** the job record has `commit`, the content hash and the issue.
2. **Glossary and ADR:** `Evidence` and `Evidence source` in `CONTEXT.md`, and an ADR for the decision that a Step may need Evidence from an outside system and the Factory verifies it there.
3. **Domain and spec:** `Step` needs, `Pipeline` validation, `Course::done` with the head's hash and the verified jobs, `Refusal::NoEvidence`; `course.qnt` and the replay.
4. **Forge port:** read the tree of a branch's head, in its Forgejo adapter and the conformance suite.
5. **A wrq client in the Factory** behind a port with a test double, the address and credential set like a Project's.
6. **`done` takes the job ids**, and the Outpost keeps the Agent open until the Factory accepts the done, answering a refusal in the Agent's Inbox.
7. **Pipeline and Briefs:** `needs` on `review`; `roles.toml` stops telling the reviewer to run the gate and tells the developer to name its runs.
8. **Done when:** a Course at `develop` refuses a done with no Evidence, or Evidence of another issue, a failed run or a dirty tree, and says which; the replay and `just ci quint` pass with the knob on and fail with it off; and one issue goes through `develop -> review` with one gate run instead of two.

The merger's carry-over on an equal tree and the approval binding come after, each as its own change.

## Sources

Everything in sections 1-2 carries its URL or `file:line` where it is stated. Scratch material (the Forgejo swagger and source files, the OpenDev pipelines file) was read from `tmp/receipts/` and removed after.
