# Design: Orca Terminal Driver

Tracked in GitHub issue `#2`.

## Context

`crates/outpost-driver/src/port.rs` defines the seven-operation `Driver` trait (`probe`, `open`, `list`, `send`, `read`, `observe`, `close`), currently implemented only by `hc.rs`. `crates/outpost-cli/src/sync.rs` adopts live terminals after an Outpost restart by reading `terminal.labels.get("worker")` from `driver.list()`. Verified against `orca 1.4.312` live JSON outputs (`orca status --json`, `orca terminal list --json`).

## Decisions

- **CLI-first over internal runtime RPC:** Calling `orca ... --json` matches `hc.rs`'s `Cli` trait design, avoids vendoring Orca's unstable internal RPC protocol, and lets `just ci gate` test all behavior in memory via a fake `Cli`.
- **Human-readable tab titles + persisted handle metadata:** Because Orca tab titles are visible to people in the UI, `--title` is kept short and meaningful (`open.labels["worker"]` when present, else `open.name`, with no internal prefix). Ownership and full `open.labels` are persisted per Outpost in a small JSON state file (`orca-terminals.json` under the Outpost's work directory, keyed by Orca `handle` and pruned on close/exit), so `sync.rs` restores all labels across restarts while foreign/user Orca terminals are never touched.
- **Auto-registering unregistered Worktree paths:** `orca terminal create --worktree path:<cwd>` requires Orca to know about `<cwd>`. On an unregistered-path error, `Orca::open` calls `orca repo add <cwd> --json` and retries `terminal create` once.
- **Exact cwd, env, and argv via POSIX single-quoted `cd ... && exec env ...`:** Guarantees exact working directory, argument boundaries, and process exit status when passed to `--command`.
- **Runtime readiness over desktop app check:** `probe()` checks `ok == true && result.runtime.reachable == true` (reading `result.runtime.appVersion`), so both desktop Orca and headless `orca serve` work; `probe()` never runs `orca open`.
- **Rendered screen reads (`--screen`) and Linux `orca-ide` default:** Avoids TUI repaint fragments and prevents accidentally launching GNOME's `/usr/bin/orca` screen reader on Linux (honoring `ORCA_CLI_COMMAND`).
- **Ordered driver list with probe-all discovery:** `jidoka-outpost run` accepts `--drivers` (`JIDOKA_OUTPOST_DRIVERS`, default `orca,hc`), probes every configured driver so the Outpost knows all reachable drivers (ready for Factory advertisement and per-task driver selection), and selects the first reachable one as preferred.
