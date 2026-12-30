# Tasks: Models, Subscriptions, and Demand-Adaptive Strategy Placement

Tracked in GitHub issue `#19`.

## 1. Glossary, Docs, and Domain Strategy
- [x] 1.1 Define **Subscription** in `mdbook/glossary.md` and document model/effort, real Subscription quota reporting, cooldowns, and adaptive Strategy placement in `mdbook/work/placement.md#strategies-and-subscriptions`.
- [x] 1.2 Implement `crates/domain/src/strategy.rs` (`SubscriptionId`, `QuotaReport`, `Capability`, `Candidate`, `Strategy`, `PlacementDecision`, `WaitReason`, `choose`) and unit tests covering multi-Agent/multi-Subscription switching, shared cooldowns, reset timestamps, and `WaitReason`.

## 2. Protocol & Factory Store
- [x] 2.1 Add optional `capabilities`, `quotas` to `Advertised` and optional `` `model` ``, `effort`, `subscription` to `Brief` in `api/protocol/main.tsp`, and regenerate `crates/protocol` via `just api`.
- [x] 2.2 Add `Quotas` trait (`crates/factory-store/src/quotas.rs`) and implement `subscription_quotas`, `outpost_capabilities`, and `role_models` tables in `factory-store-sqlite` and `factory-store-pg`.

## 3. Factory Service, Layers & Brief
- [x] 3.1 Persist `capabilities` and `quotas` in `Service::advertise` (`crates/factory-cli/src/service.rs`) and pass `model`, `effort`, `subscription` in `read_brief`.
- [x] 3.2 Extend `RoleSetting` (`crates/factory-store/src/port.rs`), `crates/factory-cli/src/layers.rs`, and `crates/factory-cli/src/brief.rs` with optional `model`, `effort`, `subscription`, and `candidates`, and wire `strategy::choose` when capabilities/quotas are present.

## 4. Outpost Launch, Real Quota Probes & Advertisement
- [x] 4.1 Add optional `model`, `effort`, and `subscription` (`JIDOKA_SUBSCRIPTION`) to `agent::Launch` and `agent::command` for all six Agent kinds (`claude`, `codex`, `pi`, `agy`, `opencode`, `freehand`) in `crates/outpost-cli/src/agent.rs`, and wire `Brief.model` / `Brief.effort` / `Brief.subscription` in `crates/outpost-cli/src/sync.rs`.
- [x] 4.2 Implement `crates/outpost-cli/src/quota.rs` with real `agy usage --json` parser (`parse_agy_usage`), generic JSON quota parser, and RFC 3339 timestamp parser, and wire Outpost `--capability` / `--quota-probe` configuration (`crates/outpost-cli/src/app.rs`) into `Outpost::advertise` (`crates/outpost-cli/src/sync.rs`).

## 5. Tests and verification
- [x] 5.1 Add unit & integration tests across `domain`, `factory-cli`, and `outpost-cli` covering Strategy switching, `agy usage --json` parsing, shared Factory quota persistence, capability/quota advertisement, and model/effort launch wiring for all six Agent kinds.
- [x] 5.2 Verify `openspec validate --all`, `just ci gate`, and `just ci itest` (Postgres) on `wrq`.
