# Spec: Read-Only Role Fence

## Purpose

Enforce structural read-only execution boundaries for Roles that inspect untrusted Forge text or code without needing shell or file-write access.

## ADDED Requirements

### Requirement: First-class read_only flag on Roles
Role configuration SHALL support a `read_only` flag. For any `read_only` Role, the Outpost SHALL enforce driver-level no-shell, no-write, and Worktree-jailed read restrictions (symlinks resolved), wrap fetched Forge text in keyed fence delimiters, and taint-mark outputs passed to the Coordinator or downstream Roles.

#### Scenario: Read-only Role cannot execute shell or write files
- **WHEN** a Worker runs in a Role configured with `read_only: true`
- **THEN** the Outpost launches the Agent with driver-enforced no-shell, no-write, Worktree-jailed read restrictions and wraps fetched Forge text in keyed fence delimiters

### Requirement: Verify read_only CLI flags on Host provisioning
The Outpost SHALL verify that every CLI flag required to enforce `read_only` is listed in each Agent binary's `--help` output during Host provisioning, opening the missing-CLI-flag Host Failure if absent.

#### Scenario: Missing read-only CLI flag fails Host provisioning check
- **WHEN** an Agent binary on a Host lacks a CLI flag required to enforce `read_only`
- **THEN** the Outpost opens the missing-CLI-flag Host Failure and refuses to place Workers of that Agent kind there
