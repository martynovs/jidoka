# Proposal: Outpost Mirror, Forge Key Isolation, and Bundle `push`/`sync` MCP Tools

## Why

Per ADR 0017, Agents must hold no Forge credentials and work in remote-less Clones owned by the Agents' user while the Outpost holds per-Project Forge keys in its own bare Mirror and exchanges commits solely as git bundles. Today `worktree.rs` clones with the Outpost's credentials directly into the Agent's Worktree, and `brief.rs` tells Agents to run `git push origin HEAD:<branch>`.

## What Changes

- Add an Outpost `Mirror` module (`crates/outpost-cli/src/mirror.rs`) managing per-Project SSH Forge keys (`0600`), pinned `known_hosts` with `StrictHostKeyChecking=yes` (reporting `forge_host_key_mismatch` on host key change), and hardened bare Mirrors (empty env, `core.hooksPath=/dev/null`, `core.fsmonitor=false`, `transfer.fsckObjects=true`, per-Project serialization).
- Create remote-less Agent Clones/Worktrees from Mirror bundles (supporting optional `sudo -n -u <agent-user> -H` when a separate Agents' user is configured) and implement bounded-size bundle `push` (with lease check and explicit issue-branch refspec) and `sync` (importing into `refs/forge/*`).
- Expose `push` and `sync` as Outpost MCP tools for non-Coordinator Roles, automatically push the issue branch on `done`, and record refusals as Events.
- Update `crates/factory-cli/src/brief.rs` to instruct Agents to use `sync` (`refs/forge/<branch>`) and `push` instead of `git push origin`.

## Capabilities

### New Capabilities
- `outpost-mirror-and-bundle-mcp`: Isolated Outpost bare Mirror with per-Project Forge keys, pinned `known_hosts`, hardened `git`, remote-less Agent Clones, bounded bundle `push`/`sync` MCP tools, and auto-push on `done`.

### Modified Capabilities

## Impact

- `crates/domain/src/agent.rs` (`tools_of` adds `push` and `sync` for non-Coordinator Roles).
- `crates/factory-cli/src/brief.rs` (Brief instructions for `push` and `sync`).
- `crates/outpost-cli` (`src/mirror.rs`, `src/worktree.rs`, `src/mcp.rs`, `src/sync.rs`, `src/app.rs`).
