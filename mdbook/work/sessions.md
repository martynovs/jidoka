# Sessions and Worktrees

## The Clone and the Mirror

The [Agents' user](../access/outposts.md#isolation-on-a-host) owns the Clone and its Worktrees. Agents can use `git` locally, but the Clone has no remote or Forge key. Only the Outpost can push to the Forge ([ADR 0017](../adr/forges.md#adr-0017)).

The Outpost owns a separate Mirror for each Project. As its own user it runs `git` only in the Mirror, with a cleared environment and fixed overrides. That keeps the Clone's hooks, filters and configuration from running with access to the Forge key.

A Clone is made, inspected, cleaned and removed as the Agents' user, which the Outpost starts with `sudo`, from a bundle of the Project that it makes from the Mirror. The Outpost honours the repository's mise configuration ([ADR 0011](../adr/agents.md#adr-0011)), which is why that file is a guarded path.

## Publishing a branch

An Agent asks for a push with the `push` tool of its Role whenever it chooses: the Outpost bundles the branch of its issue with `sudo` as the Agents' user, with the Agent's own `git` as that user, reads the bundle into storage of its own, imports it into the Mirror and pushes it from there; the Outpost also pushes the branch when the Agent's Step is marked done, before the Pipeline goes on, and refuses a done whose push fails.

A push is refused for a Worker that is not current, to any branch but its issue's, and, once the Worker has said its Step is done, when the head it would push is not the one the Outpost read when it accepted that done (a done the Outpost refused does not count as said).

The Outpost does the Git work for `push` and `sync` after asking the Factory to confirm the Project's current Forge SSH route.

A failed push, because the key is gone, the Forge is down or the push is rejected, counts as a refusal of the done and reaches the Coordinator as a Decision request at the Role's limit; a push that would overwrite a commit the Outpost has not seen is refused.

## Fetching changes

With `sync`, the Outpost fetches from the Forge into the Mirror and bundles what the Agent lacks. It runs the Agent's `git fetch` as the Agents' user to import the bundle into `refs/forge/`, then deletes the bundle.

The Agent merges or rebases from there with its own `git`, since a checkout by the Outpost could write through a symlink an Agent planted. At a divergence the Agent rebases. A Role with nothing to commit has no push, and the branch exists on the Forge after the first.

## Resuming a Session

A Session and a Worktree belong to an issue and a Role, and outlive the Workers that use them: when the Role's work on the issue resumes, it resumes the same Session and can reuse its Worktree if it still exists.

A read-only Role reuses a Worktree only if it is clean and can reach the published commit by fast-forward; otherwise it starts from the published commit without overwriting the old Worktree. Its Brief names the actual commit to report for review.

A Worker is one terminal window of an Agent that never spans two visits of a Step, so development, review and development again are three Workers, each with its own slot, and the two development Workers share the Session. Restarting the Agent in its window keeps the same Worker, slot, Session and Worktree.

## Worktree cleanup

Before retiring a Worktree, the Outpost runs any Project-configured teardown/cleanup commands from `.jidoka/` (read from the default branch, executed as the Agents' user), then sweeps any OS processes of the Agents' user holding open files or `cwd` inside that Worktree (`lsof` on macOS, `/proc` on Linux, skipping ancestors), verifying each PID's OS birth timestamp before `SIGTERM` and again before `SIGKILL` (recording an unresolved lingering process if the process table is unreadable).

Leftovers are checked fail-closed with `git status --porcelain --untracked-files=all`; when a Forge squash-merges and deletes an issue branch, the Outpost verifies whether local commits already landed with `git merge-tree --write-tree` against the default branch before reporting Leftovers; discarding Leftovers uses `git clean -ffdq` so nested `.git` repositories are not left behind.

## Commit trailers

Projects that want vendor-injected `Co-Authored-By` trailers stripped may enable a read-only `core.hooksPath` injected via `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_*` env vars that strips trailers in `commit-msg` and chains to the repository's own hooks.

## Returning to a Host

After [cleanup](../events/handling.md#work-on-a-host), the Outpost recreates the Worktree from a bundle of the Forge branch in its Mirror when work resumes.

The Factory tracks the Host and Worktree where a Session lives, so it can be continued there, and resuming it is preferred because Sessions are not migrated yet.

If that is impossible, a new Session starts from the branch as pushed on the Forge: for example the developer committed and the review began, then the developer must fix something but its Host is not available. Anything unpushed on the lost Host is leftovers, for the Coordinator to keep or discard; the Host's own Failure stays with its Outpost.

## Verifying a refresh

The Mirror refresh determines the starting commit: the published issue branch if it exists, otherwise the Forge's current default branch. A fresh Worktree requires a verified refresh. If a refresh becomes unavailable, an ordinary resume can reuse an existing Session in its verified Worktree without changing it. An SSH host-key mismatch is a refusal, not an offline resume.

Retirement and later cleanup use the Worktree's recorded Project and the verified default commit from its Mirror, never a Git remote in the Clone. They preserve active, unbound, dirty or divergent Worktrees, and leave the Worktree in place if its identity, the Forge tip or the cleanup evidence cannot be verified.

## Shared Sessions

Roles do not share a Session unless the Project's configuration says they do. A shared Session belongs to the issue and to all the Roles configured to share it. It lives on one Host, and whichever of those Roles works next resumes it there, in its own Worktree on that Host; if that Host is not available, a new Session starts from the branch as pushed on the Forge, as above.
