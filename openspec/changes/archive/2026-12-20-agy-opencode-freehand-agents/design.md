# Design: First-Class `agy`, `opencode`, and `freehand` Agent Kinds

Tracked in GitHub issue `#3`.

## Context

`crates/domain/src/agent.rs` defines `AgentKind` (`ClaudeCode`, `Codex`, `Pi`), and `crates/outpost-cli/src/agent.rs` builds `(argv, env)` for each kind and exports a static `ADVERTISED` list. Verified against local binaries (`agy`, `opencode v2.5.1`, `freehand 0.1.5`) and live `antigravity.google/docs/{cli/reference,mcp}.md`.

## Decisions

- **No bearer in `argv`:** Every Agent kind keeps the per-Run bearer out of command-line arguments:
  - `agy`: `0600` `mcp_config.json` inside a per-Worker plugin directory under the Outpost's `work_dir`, linked from git-excluded `<worktree>/.agents/plugins.json`. Refuses to start if `<worktree>/.agents/mcp_config.json` already defines `jidoka` (same guard as Codex).
  - `opencode`: `OPENCODE_CONFIG_CONTENT` JSON env var with `"Authorization": "Bearer {file:<bearer-path>}"` (`oauth: false`, `type: "remote"`), keeping the bearer out of both `argv` and `env` and leaving the Worktree untouched.
  - `freehand`: per-Worker `FREEHAND_HOME` directory under `work_dir` symlinking host auth files from `~/.freehand/` (when present) and writing `0600` `config.json` with `mcp_servers.jidoka` (`url` + `Authorization: Bearer <token>`).
- **Telemetry:**
  - `opencode` receives `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`, and `OTEL_RESOURCE_ATTRIBUTES=jidoka.worker=<worker>`.
  - `agy` and `freehand` have no native OTLP exporter; no dead OTLP env vars are emitted for them (transcript-based Usage is handled in `#10`, and `agy usage --json` quota polling in `#19`).
- **`PATH`-based Agent advertisement:** `outpost-cli` resolves installed binaries (`claude`, `codex`, `pi`, `agy`, `opencode`, `freehand`) from `PATH` at startup via a testable helper (`provisioned_agents_in(path_dirs)`), while `Outpost::new` defaults to `ADVERTISED` so existing tests without real binaries continue to work unchanged.
