# Proposal: First-Class `agy`, `opencode`, and `freehand` Agent Kinds

## Why

Jidoka currently supports three Agent kinds (`claude-code`, `codex`, `pi`), while the target deployment also runs Antigravity (`agy`), OpenCode (`opencode`), and Freehand (`freehand`). Today an Outpost also advertises a static list of all Agent kinds instead of checking which Agent binaries are actually provisioned on the Host.

## What Changes

- Add `AgentKind::Agy` (`"agy"`), `AgentKind::OpenCode` (`"opencode"`), and `AgentKind::Freehand` (`"freehand"`) to `mdbook/glossary.md` and `crates/domain/src/agent.rs`.
- Implement launch arguments, Session resume, additive Outpost MCP endpoint injection, and native OTLP telemetry wiring (where supported) for `agy`, `opencode`, and `freehand` in `crates/outpost-cli/src/agent.rs` and `crates/outpost-cli/src/sync.rs`.
- Detect provisioned Agent binaries on `PATH` in `crates/outpost-cli` so an Outpost advertises only the Agent kinds installed on its Host (while keeping tests injectable without external binaries).

## Capabilities

### New Capabilities
- `agent-kinds`: First-class support for `agy`, `opencode`, and `freehand` Agent kinds across domain validation, Outpost launch/resume/MCP/OTLP wiring, and `PATH`-based Agent advertisement.

### Modified Capabilities

## Impact

- `mdbook/glossary.md` (Agent glossary entry).
- `crates/domain/src/agent.rs` (`AgentKind` enum and `ALL`).
- `crates/outpost-cli/src/agent.rs`, `crates/outpost-cli/src/sync.rs`, `crates/outpost-cli/src/app.rs`, and unit tests.
