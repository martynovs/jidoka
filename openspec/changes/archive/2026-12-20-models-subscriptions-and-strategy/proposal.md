# Proposal: Models, Subscriptions, and Demand-Adaptive Strategy Placement

## Why

Today Role configuration only sets an Agent `kind` with no model/effort settings, no Subscription quota awareness, and no adaptive Strategy placement. In real deployments, Roles need ordered model/effort preferences across Agent kinds (`claude-code`, `codex`, `pi`, `agy`, `opencode`, `freehand`), and Subscriptions can be shared across multiple Hosts and compatible Agent kinds (e.g. `pi` routing to a Codex Subscription for Codex models and an `agy` Subscription for `agy` models). The Factory needs real Agent/service quota reports (such as `agy usage --json`) stored per Subscription so all Hosts see shared headroom and automatically switch new Jobs to another eligible Agent kind, model, or Subscription when a threshold or limit is reached.

## What Changes

- Define **Subscription** in `mdbook/glossary.md` and document model/effort configuration, real Subscription quota reporting, cooldowns, and demand/quota-adaptive Strategy placement in `mdbook/work/placement.md#strategies-and-subscriptions`.
- Add pure domain placement logic (`crates/domain/src/strategy.rs`): `SubscriptionId`, `QuotaReport`, `Capability`, `Candidate`, `Strategy`, and `choose(...)` implementing ordered eligibility, shared-Subscription threshold/cooldown checks, headroom-based switching across Agent kinds/models/Subscriptions, and typed `WaitReason` (without faulting Hosts).
- Extend `api/protocol/main.tsp` (`Advertised` with optional `capabilities` and `quotas`; `Brief` with optional `` `model` ``, `effort`, and `subscription`) and regenerate `crates/protocol`.
- Persist shared Subscription quota reports and advertised capabilities in `crates/factory-store` (SQLite and Postgres) and extend `RoleSetting` (`crates/factory-store/src/port.rs`, `role_models` table), `layers.rs`, and `brief.rs` with model, effort, Subscription, and Strategy candidate resolution.
- Wire Outpost model/effort launch configuration for all six Agent kinds (`crates/outpost-cli/src/agent.rs`), real `agy usage --json` quota probing/parsing (`crates/outpost-cli/src/quota.rs`), and capability/quota configuration and advertisement (`crates/outpost-cli/src/app.rs`, `crates/outpost-cli/src/sync.rs`).

## Capabilities

### New Capabilities
- `models-subscriptions-and-strategy`: Named Subscriptions shared across Hosts and Agent kinds, real Agent/service quota reporting, model/effort launch wiring, and demand/quota-adaptive Strategy placement.

### Modified Capabilities

## Impact

- `mdbook/glossary.md`, `mdbook/work/placement.md#strategies-and-subscriptions`.
- `crates/domain/src/strategy.rs`, `crates/domain/src/lib.rs`.
- `api/protocol/main.tsp` and regenerated `crates/protocol`.
- `crates/factory-store` (`port.rs`, `quotas.rs`), `crates/factory-store-sqlite`, `crates/factory-store-pg`.
- `crates/factory-cli` (`service.rs`, `layers.rs`, `brief.rs`).
- `crates/outpost-cli` (`agent.rs`, `quota.rs`, `app.rs`, `sync.rs`).
