# Spec: Worktree Teardown Hygiene

## Purpose

Ensure retiring a Worker's Worktree cleans up project scaffolding and lingering OS processes safely, detects Leftovers fail-closed, handles Forge squash-merges accurately, and optionally strips AI commit trailers without breaking repository hooks.

## ADDED Requirements

### Requirement: Project-configured cleanup commands
Before retiring a Worktree, the Outpost SHALL run any teardown/cleanup commands declared in `.jidoka/`, read from the Mirror's default branch and executed as the Agents' user (never the Outpost user).

#### Scenario: Cleanup commands run as Agents' user from default branch
- **WHEN** a Project declares cleanup commands in `.jidoka/`
- **THEN** the Outpost reads the commands from the Mirror's default branch and executes them as the Agents' user

### Requirement: Birth-time-verified lingering process sweep
After cleanup commands, the Outpost SHALL scan OS processes owned by the Agents' user holding open files or `cwd` inside the Worktree (`lsof` on macOS, `/proc` on Linux), skipping ancestors, and verify each PID's OS birth timestamp before `SIGTERM` and again before `SIGKILL`. If the process table is unreadable, the Outpost SHALL signal nothing and record an unresolved lingering process.

#### Scenario: PID reuse is prevented by birth-time verification
- **WHEN** a scanned PID's OS birth timestamp changes between discovery and signaling
- **THEN** the Outpost skips signaling that PID

### Requirement: Fail-closed Leftovers inspection and squash-merge verification
The Outpost SHALL inspect Worktree Leftovers with `git status --porcelain --untracked-files=all`. When a Forge squash-merges and deletes an issue branch, the Outpost SHALL verify whether local commits already landed using `git merge-tree --write-tree` against the default branch before reporting Leftovers.

#### Scenario: Squash-merged branch does not trigger false Leftovers
- **WHEN** a Forge squash-merges an issue branch and deletes the remote ref, and `git merge-tree --write-tree` shows no diff against the default branch
- **THEN** the Outpost treats the Worktree as clean with no Leftovers

### Requirement: Double-force clean on discard
When discarding Leftovers or resetting a Worktree, the Outpost SHALL use `git clean -ffdq` so nested `.git` repositories are removed.

#### Scenario: Nested git repository is removed on discard
- **WHEN** the Outpost discards Leftovers in a Worktree containing a nested `.git` directory
- **THEN** `git clean -ffdq` removes the nested repository completely

### Requirement: Optional AI-trailer stripping via GIT_CONFIG_COUNT hook chaining
When a Project enables AI-trailer stripping, the Outpost SHALL inject a read-only `core.hooksPath` via `GIT_CONFIG_COUNT`/`GIT_CONFIG_KEY_*` environment variables (never modifying `.git/config`) that strips vendor-injected `Co-Authored-By` trailers in `commit-msg` and chains to the repository's own hooks.

#### Scenario: Repository pre-commit and commit-msg hooks still run
- **WHEN** AI-trailer stripping is enabled on a repository that defines its own hooks
- **THEN** the injected hook strips matching trailers and chains to the repository's configured hooks without recursion
