# Proposal

## Why

The release currently publishes Outpost archives but no matching Factory image. The Factory records success before it exits, and an Outpost restart can report success without proving which build started. Neither proves that the requested release is running.

## What Changes

- Publish a Factory image and both existing Outpost archives from one commit. Make the complete release addressable by immutable build identity from `main` and version tags.
- Give Factory admins a documented path from the existing Web UI buttons to a verified Factory upgrade and matching Outpost upgrades. Keep container management outside the Factory.
- **BREAKING**: Require a verifiable release and restart for self-update success. Refuse incompatible live upgrades rather than stranding Outposts. Retain the previous deployment for rollback.
- Preserve Workers, Sessions and Worktrees across compatible upgrades. Model interruption, rollback and lost acknowledgements in Quint with Rust replay.

## Capabilities

### New Capabilities

- `factory-and-outpost-releases`: Publication, selection, installation and recovery of matching builds through the Web UI.

### Modified Capabilities

## Impact

Release automation, image build, deployment templates and scripts, Factory and Outpost update records, Link and UI contracts, startup reconciliation, model replay and self-hosting instructions. Self-update stays opt-in. Incompatible releases require a coordinated maintenance procedure.
