# Plan: a replaced Worker starts from the Forge branch on any Outpost (#3)

Base: `main` at 53e767f, which is also `main` on the Forge.

## What is there now

- `factory-cli/src/hosts.rs` `replace` loops over the registered Outposts one at a time. It restores the `Hosts` of each one (`restore`,
  filtered by `outpost`) and runs `Hosts::sweep`. So the replacement of a Worker on a faulty Host can only go to another Host of **the
  same Outpost**. A Worker whose Outpost has no other Host with room stays where it is, even when another Outpost has room.
  `docs/events.md` ("A Host or an Outpost that fails") already says what is wanted: "on any other eligible Host, of the same Outpost if
  it is reachable or of another". `docs/architecture.md` lists the cross-Outpost case under "Not built".
- A replacement on another Host already gets a fresh Worktree. The Outpost makes it under the directory of the Host named in the Brief,
  from `jidoka/<number>` on the Forge (`outpost-cli/src/worktree.rs` `ready`). Since there is no `<name>.session` note there, it starts
  a new conversation. So "starts from the Forge branch" needs **no Outpost change**: binding the replacement to a Host of the other
  Outpost is enough. `Fleet::commands_for` then routes its Command there, and `read_brief` gives that Outpost the Host.
- The Brief (`factory-cli/src/brief.rs` `build`) does not say the Worker is a replacement. It cannot see that from the store. The only
  mark is the Worker id: `drive::replacement_for` makes `{role}-r{at}-{fnv(issue):016x}`, and both kinds of replacement use it (the
  Host sweep, and a person's `POST …/replace` in `ui/workers.rs`). A Step's Worker is `{role}-{visits}-{hash}` (`drive::worker_for`),
  Triage's is `triage-{project}-{number}`, and the Coordinator's is `coordinator-{project}-{at}`.

## The change

### 1. A replacement may go to a Host of another Outpost (`factory-cli/src/hosts.rs`)

Keep the per-Outpost pass as it is, so a Host of the Worker's own Outpost stays the first choice. After it, add **one pass over the Hosts
of all the registered Outposts together**, for the Workers that are still due and had nowhere to go:

- Build one `Hosts` from the Hosts and bound current Workers of every Outpost in `outposts`. Name each Host injectively by its Outpost
  and its own name, for example `serde_json::to_string(&(outpost, host))`. Keep a map from that name back to `(outpost, host)` and
  decode through the map, not by parsing. Host names have no charset rule, so a plain separator could collide.
  The simplest shape is to make the body of `restore` take which Outposts to include and how to name a Host. `restore(store, files,
  outpost)` then stays as it is for its callers (`drive.rs` placement, `poll.rs` Triage) and is a call of that body.
- `sweep` on the combined `Hosts` can only move a Worker that is still current and due. After the first pass, the Hosts of its own
  Outpost are faulty or full, so it lands on another Outpost. Bind the replacement with `store.bind(&worker, target_outpost,
  &target_host)`, then `supersede`, as the existing loop does.
- `domain::hosts` is **unchanged**: it treats names as opaque. Its invariants hold over the union: no slot is overfilled, and no
  replacement goes on an affected Host. So `specs/hosts` needs no change.
- Update the doc comment of `replace`: "that another Host of the Outpost can take" becomes "that another Host of the Outpost, or else
  of another Outpost, can take".

### 2. The Brief of a replacement says the earlier Worker left (`factory-cli/src/drive.rs`, `brief.rs`)

- In `drive.rs`, next to `replacement_for`, so that its format lives in one place: add
  `pub fn replaces(issue: &str, role: &str, worker: &WorkerId) -> bool`. It is true when `worker` is an id that `replacement_for`
  made for that issue and Role: the id has the prefix `{role}-r`, then digits, `-`, and exactly `format!("{:016x}", fnv(issue))`.
  Checking the hash means a Triage id such as `triage-r1-3` never matches.
- In `brief::build`, inside the existing `if let Some((url, branch)) = issue_place(..)` block (issue Workers of a tracked Project
  only, not the Coordinator), push one more section when `drive::replaces(&key.issue, &key.role, worker)`. Proposed text:

  > ## An earlier Worker left
  >
  > You take the place of an earlier {role} Worker on this issue, which left before its Step was done. Only what it pushed to
  > `{branch}` is sure to reach you: on another Host or Outpost than the one it worked on, your Worktree was made from that branch
  > and its conversation is not here, so its Leftovers (what it did not commit and push) are lost. Start from the branch as pushed
  > (`git fetch`, `git log origin/{branch}`) and from the issue.

  One text, true in every case. A person's replacement on an Outpost without Hosts finds the old Worktree and Session; one on another
  Host or Outpost does not. "Leftovers" is the term in `CONTEXT.md`. No new term is needed.

### 3. Docs (`docs/architecture.md`, line 65, the Hosts/Worktrees paragraph)

- "each pass replaces, on the Host with the lowest name that is not faulty and has room, …" gains "of the Worker's own Outpost, or
  else, by Outpost and name, of another registered Outpost". Name the combined pass in `hosts::replace`.
- In "Not built: a replacement goes to a Host of the same Outpost only, and starts from the Forge branch, not the old Agent's Session.",
  drop "goes to a Host of the same Outpost only". Keep the Session part, which is still not built.
- State once, where the Brief's fixed sections are listed in that paragraph ("The Brief also names the repository …"), that a
  replacement's Brief (`drive::replaces`) says the earlier Worker left and that only what it pushed is sure to be there.
- `docs/events.md` and `docs/work.md` already describe this behaviour. No change.

## Tests

- `factory-cli/tests/drive.rs`, next to `a_host_that_stays_faulty_past_the_slow_threshold_has_its_workers_replaced_on_another_host`.
  Use a Driver over `["o1", "o2"]` (as `world.driver = Driver::new(..)` does at line 768).
  New test `a_worker_with_no_room_on_its_own_outpost_is_replaced_on_a_host_of_another`:
  - Set Hosts `o1: [a:1, b:1]` and `o2: [c:1]`. Bind `triage-p-1` to `o1/a` and fault `a` 20 minutes ago, then pass: the
    replacement is on `o1/b`. The own Outpost comes first.
  - Fault `b` too, past the slow threshold, then pass: the next replacement is bound to `("o2", "c")`, and the one before is
    superseded.
  - Its Command is in `commands_for("o2", 0, ..)` and not in `commands_for("o1", 0, ..)`.
  - An Outpost with free Hosts that is not in the Driver's list is never a target.
  - `host_of` returns only the Host. Assert the Outpost through `bound()` too.
- `factory-cli/tests/brief.rs`, new test `a_replacement_is_told_the_earlier_worker_left_and_that_only_what_it_pushed_is_sure_to_be_there`:
  - Use the `store()` and the `set_project` of the issue-link test. `supersede` `triage-widgets-12` with
    `replacement_for("widgets#12", "triage", 5)`. Its Brief contains `## An earlier Worker left` and the branch `jidoka/12`.
  - Neither the first Triage Worker's Brief nor a Step Worker's (`worker_for`) has the section.
  - A replacement of a Project the Factory does not track has no such section either.
- `replaces` gets a few direct assertions in the same file. These are ids that look close but are not replacements: the replacement
  id of another issue, of another Role, `triage-r1-3`, and `coordinator-r1-5`. That keeps its per-function coverage above the floor.
- Run `just ci test 'test(replaced) | test(replacement) | test(brief)'` while working, then `just ci gate`.

## Crates touched

`factory-cli` only (`src/hosts.rs`, `src/drive.rs`, `src/brief.rs`, `tests/drive.rs`, `tests/brief.rs`), and `docs/architecture.md`.
No store, protocol, contract, Outpost or Quint change.

## Pending change to rebase onto

The running Factory was built from the owner's checkout, which has an uncommitted change that is not on the Forge. It renames the issue
branch in `brief::branch_of` to `ji/<kind>/<n>-<slug>`, and it makes the Host directory absolute in `outpost-cli/src/sync.rs` (with
the Worktree tests changed to match). This plan touches `brief.rs` near `branch_of` and the "Where the work is kept" section. Expect a
small conflict there when that change lands. The tests should name the branch through `branch_of`, not the literal `jidoka/12`, so they
survive it. Nothing here touches how the Outpost makes or brings forward a Worktree.

## Unsure / left out on purpose

- **Telling a replacement apart by its id.** This parses the format that `replacement_for` writes. The alternative is to record the
  predecessor, or a "replaced" flag, in the store. That means both engines, the conformance suite and every hand-written `Store` fake in
  the tests, which is too much for a fix. If the reviewer would rather have a stored fact, that is the place to push back.
- **A person's replacement is not bound to a Host** (`ui/workers.rs` calls only `supersede`). On an Outpost that says Hosts, it is
  made under the Outpost's work directory, not the old Host's, so it does **not** reuse the old Worktree. `docs/events.md` says it
  should ("resumes the Session and reuses the Worktree"). And since an unbound Worker's Command goes to any Outpost, a person's
  replacement can already land on another Outpost. The Brief text above is true either way. Binding a person's replacement to the old
  Worker's Host is a separate fix, so it is left out here.
- **Quiet links.** The combined pass may pick a Host of an Outpost whose link is quiet, since that is not a Host fault in the store.
  `docs/events.md` says "of another" only when the same Outpost is unreachable. Replacing Workers of a quiet Outpost is not built
  anywhere, so it is left out.
- **Access.** A replacement may land on an Outpost of another owner. That is no worse than placement today: a Step's Worker goes to
  whichever Outpost's Event moved the Course, and "routing by Access" is listed as still to come in `docs/architecture.md`. Not
  addressed here.
- **Order among other Outposts.** This plan uses the lowest by Outpost id, then Host name, as `sweep` gives. Nothing asks for another
  order.
