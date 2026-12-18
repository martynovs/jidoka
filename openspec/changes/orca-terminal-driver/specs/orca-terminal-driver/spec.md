# Spec: Orca Terminal Driver

## Purpose

Implement the seven operations of `jidoka_outpost_driver::Driver` over the `orca` CLI so an Outpost can open, adopt, drive, observe, and close Agent terminals through Orca.

## ADDED Requirements

### Requirement: Probe verifies Orca CLI and runtime readiness
`Orca::probe` SHALL run `<orca> status --json` and verify `ok == true` and `result.runtime.reachable == true` (supporting both desktop Orca and headless `orca serve`), returning `Probe { driver: "orca", version }` from `result.runtime.appVersion` (falling back to `<orca> --version`). On Linux outside an Orca-managed terminal, the default executable SHALL be `orca-ide` (never bare `orca`), overridable via `ORCA_CLI_COMMAND`.

#### Scenario: Reachable Orca runtime answers probe
- **WHEN** `Orca::probe` runs against a running Orca desktop or `orca serve` runtime reporting `appVersion: "1.4.312"`
- **THEN** it returns `Ok(Probe { driver: "orca", version: "1.4.312" })`

#### Scenario: Unreachable Orca runtime fails probe without launching GUI
- **WHEN** `<orca> status --json` reports `result.runtime.reachable: false` or fails to connect
- **THEN** `Orca::probe` returns `Err(Error::Driver(_))` without calling `orca open`

### Requirement: Idempotent open with human-readable tab title and persisted metadata
`Orca::open` SHALL return the existing `TerminalId` if a live terminal tracked by this Outpost already has `open.name`. Otherwise it SHALL launch via `<orca> terminal create --worktree path:<cwd> --title <human-title> --command <shell-quoted cd + exec env + argv> --json` with a short human-meaningful title (no internal prefix) and persist `(handle -> name, labels)` in the Outpost's driver state file across restarts.

#### Scenario: Re-opening an already live name returns the same handle
- **WHEN** `Orca::open` is called with `open.name` matching a live terminal tracked by this Outpost
- **THEN** it returns the existing `TerminalId` and does not call `orca terminal create`

#### Scenario: New open uses short human title and preserves cwd, env, and argv
- **WHEN** `Orca::open` starts a new Worker with `labels["worker"] = "dev-jidoka-2"` and arguments containing spaces or quotes
- **THEN** it sets `--title dev-jidoka-2`, passes a POSIX single-quoted `cd ... && exec env ...` command, and persists the handle's `name` and `labels`

### Requirement: Auto-register unregistered Worktree paths on open
When `<orca> terminal create --worktree path:<cwd>` fails because `<cwd>` is not yet registered in Orca, `Orca::open` SHALL register it via `<orca> repo add <cwd> --json` and retry `terminal create` once.

#### Scenario: Unregistered directory is added to Orca before creating terminal
- **WHEN** `orca terminal create --worktree path:<cwd>` fails because `<cwd>` is not registered in Orca
- **THEN** `Orca::open` runs `orca repo add <cwd> --json` and retries `orca terminal create` once

### Requirement: Owner-scoped list
`Orca::list` SHALL query `<orca> terminal list --json`, filter to terminal handles tracked in this Outpost's persisted state, and return `Terminal` records with `id`, `name`, restored `labels`, `cwd` from `worktreePath`, and `State::Running` or `State::Exited`.

#### Scenario: Foreign Orca terminals are excluded and labels survive restart
- **WHEN** a fresh `Orca` driver instance loads its persisted state file and calls `list()` against Orca holding both user terminals and an Outpost terminal
- **THEN** `list()` returns only the Outpost's tracked terminal with all `labels` (including `"worker"`) restored

### Requirement: Monotonic terminal observation
`Orca::observe(after)` SHALL diff live terminals against previously seen handles into monotonic `Observation { seq, terminal, change }` entries, emitting `Change::Exited` when a handle exits or disappears from `list`, and returning only entries with `seq > after`.

#### Scenario: Disappeared live terminal emits Exited observation
- **WHEN** a previously live Outpost terminal handle is no longer present in `orca terminal list --json`
- **THEN** `Orca::observe` records `Change::Exited` with the next monotonic sequence number

### Requirement: Input delivery, rendered screen read, and idempotent close
`Orca::send` SHALL deliver `Input::Text(t)` via `orca terminal send --terminal <id> --text <t> --enter --json`, `Key::Enter` via `--enter`, `Key::Escape` via `--text "\x1b"` (without `--enter`), and `Key::Interrupt` via `--interrupt`. `Orca::read` SHALL call `orca terminal read --terminal <id> --screen --limit <lines> --json` and join `result.terminal.tail`. `Orca::close` SHALL call `orca terminal close --terminal <id> --tab --json`, returning `Ok(())` when the terminal is already gone.

#### Scenario: Closing an already-gone terminal succeeds
- **WHEN** `Orca::close` is called for a terminal handle Orca reports as not found or already closed
- **THEN** `Orca::close` returns `Ok(())`

#### Scenario: Sending to a missing terminal returns NoTerminal
- **WHEN** `Orca::send` or `Orca::read` targets a handle Orca reports as not found
- **THEN** it returns `Err(Error::NoTerminal(_))`

### Requirement: Outpost CLI driver discovery and preference selection
`jidoka-outpost run` SHALL accept `--drivers` (`JIDOKA_OUTPOST_DRIVERS`, repeatable or comma-separated preference list defaulting to `orca,hc`), probe all configured drivers to report which drivers are reachable on this Outpost, and select the first reachable driver in preference order (failing startup if none are reachable).

#### Scenario: Outpost probes all configured drivers and picks the preferred reachable one
- **WHEN** `jidoka-outpost run` is started with `--drivers orca,hc` and both drivers are reachable
- **THEN** it probes both `orca` and `hc`, records both as available, and selects `orca` as the preferred driver

#### Scenario: Outpost falls back when the preferred driver is unreachable
- **WHEN** `jidoka-outpost run` is started with `--drivers orca,hc` and `orca` is unreachable while `hc` is reachable
- **THEN** it records `hc` as available and selects `hc`
