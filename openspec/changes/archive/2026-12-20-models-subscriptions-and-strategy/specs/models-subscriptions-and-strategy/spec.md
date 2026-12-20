# Spec: Models, Subscriptions, and Demand-Adaptive Strategy Placement

## Purpose

Configure model and effort preferences per Role, track real Agent/service quota utilization per shared Subscription across all Hosts and compatible Agent kinds, and automatically switch new Jobs to another eligible Agent kind, model, or Subscription as headroom or cooldowns change.

## ADDED Requirements

### Requirement: Domain Strategy chooses eligible `(Agent kind, model, effort, Subscription)` from live headroom
`jidoka_domain::strategy::choose` SHALL evaluate a Role's ordered `Candidate` list against advertised `Capability` entries and shared `QuotaReport` state per `SubscriptionId`. It SHALL skip Subscriptions in cooldown or at/above `candidate.max_utilization_pct` (unless past `resets_at_ms`), pick the lowest-utilization matching capability for the first eligible candidate, and return `PlacementDecision::Wait` without faulting Hosts when none remain.

#### Scenario: Approaching Subscription threshold switches to another Agent kind and Subscription
- **WHEN** a Role's Strategy prefers `(codex, gpt-5, sub-codex, max 85%)` then `(pi, gemini-neon, sub-agy, max 90%)`, and `sub-codex` reports 90% utilization while `sub-agy` reports 15%
- **THEN** `choose` selects `(pi, gemini-neon, sub-agy)` on an Outpost advertising that capability

#### Scenario: Shared Subscription cooldown excludes all Hosts and Agent kinds using it
- **WHEN** `sub-codex` is in cooldown until `now + 60s` and both `codex` on Host A and `pi` on Host B use `sub-codex`
- **THEN** neither capability is selected; if no other eligible candidate exists, `choose` returns `PlacementDecision::Wait(WaitReason::QuotaExhausted { earliest_reset_ms })`

### Requirement: Real Subscription quota parsing and shared Factory persistence
`outpost-cli/src/quota.rs` SHALL parse real quota reports from `agy usage --json` (taking the binding highest-utilization active bucket's window and reset timestamp) and generic JSON quota reports. Outposts SHALL advertise configured `capabilities` and probed `quotas` in `Advertised`, and the Factory store (SQLite and Postgres) SHALL persist shared `QuotaReport` state keyed by `SubscriptionId`.

#### Scenario: Parsing live `agy usage --json` extracts worst active bucket utilization and reset time
- **WHEN** `parse_agy_usage` parses an `agy usage --json` payload with a 5-hour bucket at `remaining_fraction: 0.20` and a weekly bucket at `remaining_fraction: 0.90`
- **THEN** it produces a `QuotaReport` with `utilization_pct: 80`, `window: "5h"`, and the 5-hour bucket's `resets_at_ms`

### Requirement: Briefs carry chosen model, effort, and Subscription, and Agents launch with model/effort configuration
`api/protocol/main.tsp`'s `Brief` SHALL carry optional `` `model` ``, `effort`, and `subscription` fields. `outpost-cli/src/agent.rs` SHALL apply the chosen model and effort at launch for all six Agent kinds (`claude`, `codex`, `pi`, `agy`, `opencode`, `freehand`) and set `JIDOKA_SUBSCRIPTION` when a Subscription is selected.

#### Scenario: Launching `pi` with a model and effort passes `--model` and `--thinking`
- **WHEN** `agent::command(AgentKind::Pi, &launch)` is called with `model = Some("gemini-neon")` and `effort = Some("high")`
- **THEN** `argv` includes `--model gemini-neon` and `--thinking high`

#### Scenario: Launching `opencode` with a model injects `"model"` into `OPENCODE_CONFIG_CONTENT`
- **WHEN** `agent::command(AgentKind::OpenCode, &launch)` is called with `model = Some("openai/gpt-5")`
- **THEN** `OPENCODE_CONFIG_CONTENT` parses as JSON containing `"model": "openai/gpt-5"` alongside the `mcp.jidoka` configuration
