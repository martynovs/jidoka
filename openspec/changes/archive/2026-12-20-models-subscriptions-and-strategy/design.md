# Design: Models, Subscriptions, and Demand-Adaptive Strategy Placement

Tracked in GitHub issue `#19`.

## Context

- `mdbook/glossary.md` already defines `Strategy` ("A named rule set that assigns Agent kinds and models to the Roles of a Pipeline..."), but has no `Subscription` term yet.
- `crates/factory-cli/src/brief.rs` currently resolves only `AgentKind` from `layers.rs`, and `crates/outpost-cli/src/agent.rs` passes no model or effort configuration.
- Verified live `agy usage --json` output structure: `command.data.groups[].{ name, buckets[].{ id, window, remaining_fraction, reset_time } }`.
- Verified live CLI flags across all six Agent kinds:
  - `claude`: `--model <model>`, `--effort <level>`
  - `codex`: `-m <model>`, `-c model_reasoning_effort="<level>"`
  - `pi`: `--model <pattern>`, `--thinking <level>`
  - `agy`: `--model <model>`, `--effort <level>`
  - `opencode`: `"model": "<model>"` inside `OPENCODE_CONFIG_CONTENT` JSON (the top-level `opencode` CLI has no `--model` flag)
  - `freehand`: `--model <model>`, `--effort <level>`

## Decisions

- **Sans-IO Strategy selector (`crates/domain/src/strategy.rs`):** Keeping `choose(...)` pure in `crates/domain` guarantees deterministic, unit-testable switching across Agent kinds, models, and Subscriptions (including `pi` using `sub-codex` for Codex models and `sub-agy` for Antigravity models) with zero I/O or Host faulting.
- **Shared Subscription quota state in Factory store:** Add a `Quotas` trait (`crates/factory-store/src/quotas.rs`) backed by `subscription_quotas (subscription TEXT PRIMARY KEY, utilization_pct INTEGER, window TEXT, resets_at_ms BIGINT, cooldown_until_ms BIGINT, reported_at_ms BIGINT)` and `outpost_capabilities (outpost TEXT, host TEXT, kind TEXT, model TEXT, subscription TEXT)` in both `factory-store-sqlite` and `factory-store-pg`. Any Outpost reporting a newer `reported_at_ms` updates the shared Subscription row so all Hosts immediately see the updated headroom.
- **Non-breaking `role_models` table:** Following the existing `role_limits` pattern in `factory-store-sqlite` and `factory-store-pg`, store optional `model`, `effort`, `subscription`, and JSON-encoded `candidates` in a new `role_models (scope, role, ...)` table rather than altering `role_settings`, so existing databases upgrade cleanly via `CREATE TABLE IF NOT EXISTS`.
- **Real quota parsing & Outpost probing (`crates/outpost-cli/src/quota.rs`, `app.rs`, `sync.rs`):** `parse_agy_usage(subscription, group_filter, json, now_ms)` parses `agy usage --json` directly (computing `((1.0 - remaining_fraction).clamp(0.0, 1.0) * 100.0).round() as u8`, picking the highest-utilization bucket, and parsing RFC 3339 `reset_time` to epoch ms). Never guesses quota from OTLP token counts. Outposts accept optional `--capability` (`host:kind:model:subscription`) and `--quota-probe` (`subscription=agy[:group]` or `subscription=json:<path>`) configuration and periodically refresh & send `capabilities` and `quotas` in `Outpost::advertise`.
- **Backwards-compatible Protocol extensions:** All new fields on `Advertised` (`capabilities?`, `quotas?`) and `Brief` (`` `model`? ``, `effort?`, `subscription?` — backticking `` `model` `` since `model` is a TypeSpec keyword) are optional so existing tests and callers continue working unchanged.
- **Role configuration & Brief resolution (`crates/factory-store/src/port.rs`, `crates/factory-cli/src/layers.rs`, `brief.rs`):** `RoleSetting` gains optional `model`, `effort`, `subscription`, and `candidates` (parsed from `.jidoka/roles.toml` via `[<role>]` fields and optional `[[<role>.candidates]]` entries). `brief::build` filters advertised capabilities to the Worker's bound `(outpost, host)` when bound (or all capabilities when unbound) and runs `strategy::choose(...)` when Strategy candidates and capabilities are present, falling back cleanly to `RoleSetting`'s `kind`/`model`/`effort`/`subscription`.
