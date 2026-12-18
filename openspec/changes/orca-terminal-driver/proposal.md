# Proposal: Orca Terminal Driver

## Why

Orca is the target terminal driver for Jidoka's first functional deployment, but `crates/outpost-driver` currently implements only `hc` (`hc.rs`) and `crates/outpost-cli` hardcodes `Hc::new("hc", owner)`.

## What Changes

- Implement `Orca` in `crates/outpost-driver/src/orca.rs` satisfying all seven operations of `Driver` (`probe`, `open`, `list`, `send`, `read`, `observe`, `close`) over the `orca` CLI with `--json`.
- Share the `Cli` / `Output` subprocess abstraction between `hc` and `orca` so both adapters are tested in memory against fake CLIs without spawning external processes in `just ci gate`.
- Wire supported driver configuration (`--drivers` / `JIDOKA_OUTPOST_DRIVERS`, ordered preference list defaulting to `orca,hc`) into `crates/outpost-cli`, probing all configured drivers to record available drivers and selecting the preferred reachable one.
- Add unit tests against a stand-in `orca` CLI and ignored live integration tests for `just ci itest`.

## Capabilities

### New Capabilities
- `orca-terminal-driver`: Implementing the `outpost-driver` `Driver` port over the `orca` CLI (terminal lifecycle, idempotent open, owner/label scoping, rendered screen reading, input/key delivery, exit/status observation, and Outpost CLI driver selection).

### Modified Capabilities

## Impact

- `crates/outpost-driver` (`src/orca.rs`, `src/lib.rs`, `tests/orca.rs`).
- `crates/outpost-cli` (`src/app.rs` driver selection flags and env vars).
