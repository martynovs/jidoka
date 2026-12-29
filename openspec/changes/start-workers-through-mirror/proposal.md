# Proposal

## Why

The Outpost starts Workers by cloning directly from the Forge; the remote-less bundle bootstrap is only called by tests. Private Project startup therefore relies on credentials outside the Mirror boundary, and Worktree retirement still depends on `origin/HEAD`.

## What Changes

- Give the live Worker startup path a single source of Forge history: the Outpost-owned Project Mirror. Make and refresh Agent-owned Clones by bundle, and start each Worktree from the issue branch or the Forge default branch when the issue branch does not exist.
- Complete the Forge key handoff for eligible Outposts, with Factory registration and revocation and host keys confirmed before use. Keep the private half and Forge access outside the Agents' user.
- Preserve Worktrees, Leftovers and Session continuity on restarts and replacements. Use the same Mirror boundary for `sync`, `push`, automatic push on `done`, and retirement of merged Worktrees.
- **BREAKING**: Worker startup no longer falls back to a direct Forge clone or ambient Forge credentials. Existing Clones with `origin` must be converted without losing work; an Outpost must have an isolated Agents' user and a configured Forge key to start Workers on a Project.

## Capabilities

### New Capabilities

- `outpost-mirror-and-bundle-mcp`: Forge key lifecycle, Mirror-backed Worker Worktrees and bundle exchange. The earlier delta at this path was archived without a canonical spec; this delta captures the contracts exercised by the live Worker lifecycle.

### Modified Capabilities

None.

## Impact

- Factory Forge adapters and Outpost routing, Factory–Outpost contract, Outpost Git and terminal launch, Worktree retirement and self-hosting setup.
- Excludes mise provisioning, per-Worker isolation, cross-Host Session moves and changes to merge decisions.
