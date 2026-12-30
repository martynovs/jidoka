# Tasks: First-Class `agy`, `opencode`, and `freehand` Agent Kinds

Tracked in GitHub issue `#3`.

## 1. Glossary and Domain
- [x] 1.1 Update `mdbook/glossary.md` Agent entry to include Antigravity (`agy`), OpenCode, and Freehand.
- [x] 1.2 Add `AgentKind::Agy` (`"agy"`), `AgentKind::OpenCode` (`"opencode"`), and `AgentKind::Freehand` (`"freehand"`) to `crates/domain/src/agent.rs` and update domain/factory tests if any enumerate `AgentKind::ALL`.

## 2. Outpost Agent launch, MCP injection, and OTLP
- [x] 2.1 Implement `agy`, `opencode`, and `freehand` launch & resume commands in `crates/outpost-cli/src/agent.rs` (including `agy` `--settings` JSON + `defines_agy_jidoka` guard + plugin `mcp_config.json` helper, `opencode` `OPENCODE_CONFIG_CONTENT` + OTLP env, and `freehand` `FREEHAND_HOME` preparation helper).
- [x] 2.2 Wire per-Worker MCP preparation (`agy` plugin + `.git/info/exclude`, `opencode` bearer file path, `freehand` `FREEHAND_HOME`) in `crates/outpost-cli/src/sync.rs`.
- [x] 2.3 Add `PATH`-based provisioned Agent detection (`provisioned_agents` / `provisioned_agents_in`) in `crates/outpost-cli/src/agent.rs` and wire it in `crates/outpost-cli/src/app.rs` so Outposts advertise only installed Agent kinds.

## 3. Tests and verification
- [x] 3.1 Add unit tests in `crates/outpost-cli/tests/agent.rs` covering `agy`, `opencode`, and `freehand` fresh/resumed commands, MCP config generation, `agy` `defines_jidoka` refusal, `freehand` `FREEHAND_HOME` setup, and `provisioned_agents_in`.
- [x] 3.2 Run `openspec validate --all` and `just ci gate` on `wrq` until green.
