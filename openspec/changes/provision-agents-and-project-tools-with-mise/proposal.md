# Proposal

## Why

The Outpost advertises programs found on the Agents' `PATH`. That neither establishes which binary a Worker will use nor installs the Project's tools on a clean Host. [ADR 0011](../../../docs/adr/0011-mise-provisions-agents-and-project-tools.md) calls for two separate uses of mise.

## What Changes

- **BREAKING**: For Factory-selected Agent kinds, replace discovery on `PATH` with exact Factory pins and an Outpost-owned toolchain and lock outside Worktrees. Advertise only verified installations. Start and resume by absolute path.
- Install the Worktree's tools in the Worker's terminal before starting its Agent. Honor repository configuration as the Agents' user without exposing Outpost secrets.
- Account for provisioning with Events. Report install and CLI incompatibilities as Host Failures, and recover without disturbing active Workers.
- Model interrupted installs, stale verification and retries in Quint and replay the decisions against Rust.

## Capabilities

### New Capabilities

- `agent-and-project-tool-provisioning`: Which tools the Outpost installs, advertises and uses at Worker startup, and what happens when provisioning fails.

### Modified Capabilities

## Impact

Factory configuration, placement, Host Failures, Link contracts, Outpost advertisement, terminal drivers, launch and quota probes, model replay and self-hosting instructions. Hosts need mise and the existing separate Agents' user. Manager-only Outposts need neither Agent pins nor mise. The Mirror remains the source of Worktree history.
