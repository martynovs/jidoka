# Spec: Outpost Mirror, Forge Key Isolation, and Bundle `push`/`sync` MCP Tools

## Purpose

Keep all Forge credentials inside the Outpost's own bare Mirror and exchange commits between Agents' remote-less Clones and the Mirror strictly as bounded git bundles via Outpost MCP `push` and `sync` tools.

## ADDED Requirements

### Requirement: Hardened Outpost bare Mirror with per-Project SSH keys and pinned `known_hosts`
The Outpost SHALL maintain a bare Mirror per Project serialized per Project, running hardened `git` (empty env, `core.hooksPath=/dev/null`, `core.fsmonitor=false`, empty `credential.helper`, and `transfer.fsckObjects=true` on bundle import). SSH Forges SHALL use a per-Project `0600` Ed25519 key and pinned `known_hosts` (`StrictHostKeyChecking=yes`), classifying host key mismatches as `HostKeyMismatch`.

#### Scenario: Host key mismatch is classified distinctly from network failures
- **WHEN** `git fetch` or `git push` over SSH fails with `Host key verification failed` or `REMOTE HOST IDENTIFICATION HAS CHANGED`
- **THEN** the Mirror returns `MirrorError::HostKeyMismatch` so the Outpost reports a `forge_host_key_mismatch` Event

### Requirement: Remote-less Agent Clones and bounded bundle `push` / `sync`
Agent Clones and Worktrees SHALL have no git remote (running as `--agent-user` via `sudo -n -u <user> -H` when configured). `Mirror::push` SHALL stream `git bundle create -` up to a byte cap, import only the issue branch with `transfer.fsckObjects=true`, and push with `--force-with-lease`. `Mirror::sync` SHALL fetch the Forge into the Mirror and import missing commits into the Clone under `refs/forge/*`.

#### Scenario: Oversized bundle push is refused before import
- **WHEN** an Agent attempts to push a bundle exceeding the configured size bound
- **THEN** `Mirror::push` aborts reading, leaves the Mirror unchanged, and returns `MirrorError::BundleTooLarge`

#### Scenario: Concurrent upstream change is refused by lease until Agent syncs
- **WHEN** the Forge branch advances past the Mirror's last seen tip and the Agent calls `push` without calling `sync`
- **THEN** the lease check refuses the push and instructs the Agent to run `sync`

### Requirement: Outpost MCP `push` and `sync` tools and auto-push on `done`
`domain::agent::tools_of(false)` SHALL grant `push` and `sync` alongside `done`, `ask`, and `inbox`. The Outpost MCP server SHALL execute `push` and `sync` only for the calling Worker's own Worktree and issue branch, recording refusals as Events, and SHALL automatically push the Worker's issue branch when the Worker calls `done` (when a Mirror binding exists for that Worker).

#### Scenario: Worker calls `push` and `sync` via Outpost MCP without Forge credentials
- **WHEN** a Worker commits in its remote-less Worktree and calls the `push` MCP tool (or calls `done`)
- **THEN** the Outpost bundles, verifies, imports, and pushes the issue branch to the Mirror's upstream remote and returns the pushed head commit

#### Scenario: Up-to-date branch succeeds as a no-op on `push` and `done`
- **WHEN** a Worker whose Worktree `HEAD` already matches the Mirror's tip calls `push` or `done`
- **THEN** the Outpost treats the push as up-to-date and returns success without failing on an empty bundle

### Requirement: Worker Briefs instruct `sync` and `push` tools instead of `git push`
`factory-cli/src/brief.rs` SHALL instruct Workers that their Worktree has no remote, that `sync` fetches upstream changes into `refs/forge/<branch>`, and that `push` publishes their branch to the Forge.

#### Scenario: Brief contains `push` and `sync` instructions and no `git push origin`
- **WHEN** `brief::build` renders a Brief for a Worker on an issue branch
- **THEN** the Brief names the `sync` and `push` tools and `refs/forge/<branch>`, and does not tell the Worker to run `git push origin`
