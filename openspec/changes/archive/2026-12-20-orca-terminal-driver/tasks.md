# Tasks: Orca Terminal Driver

Tracked in GitHub issue `#2`.

## 1. Shared CLI abstraction and Orca adapter
- [x] 1.1 Share `Cli` / `Output` / `Program` helper in `crates/outpost-driver` (used by both `hc.rs` and `orca.rs`).
- [x] 1.2 Implement `crates/outpost-driver/src/orca.rs` (`probe`, `open`, `list`, `send`, `read`, `observe`, `close`) with `result.runtime.reachable` probe, short human-readable `--title`, persisted handle metadata (`orca-terminals.json`) for ownership and labels across restarts, `orca repo add` fallback on unregistered path, POSIX-quoted `cd ... && exec env ...`, `--screen` reads, exit observation on handle disappearance, and `NoTerminal` vs `Driver` error mapping.
- [x] 1.3 Export `pub mod orca;` in `crates/outpost-driver/src/lib.rs`.

## 2. Outpost CLI wiring
- [x] 2.1 Add `--drivers` (`JIDOKA_OUTPOST_DRIVERS`, preference list defaulting to `orca,hc`) to `crates/outpost-cli/src/app.rs`, probing all configured drivers to record available drivers and selecting the first reachable one as preferred.

## 3. Tests and verification
- [x] 3.1 Add comprehensive in-memory `Cli` unit tests in `crates/outpost-driver/tests/orca.rs` covering all seven `Driver` operations, idempotent open, short human tab titles, unregistered-path `orca repo add` retry, post-restart persisted `labels` restoration, owner filtering, missing terminal errors, already-gone close, and special-character shell quoting.
- [x] 3.2 Add ignored live Orca integration test and verify `just ci gate` passes on `wrq` (fmt, pedantic clippy, 90% coverage floor, CRAP gate).
