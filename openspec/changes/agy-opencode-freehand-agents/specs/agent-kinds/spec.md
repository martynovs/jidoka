# Spec: `agy`, `opencode`, and `freehand` Agent Kinds

## Purpose

Add Antigravity (`agy`), OpenCode (`opencode`), and Freehand (`freehand`) as first-class Agent kinds in Jidoka, with safe additive MCP injection, Session resume, native OTLP telemetry where supported, and `PATH`-based Outpost advertisement.

## ADDED Requirements

### Requirement: Domain recognizes `agy`, `opencode`, and `freehand` Agent kinds
`jidoka_domain::agent::AgentKind` SHALL include `Agy` (`"agy"`), `OpenCode` (`"opencode"`), and `Freehand` (`"freehand"`) in `AgentKind::ALL`, `AgentKind::name`, and `AgentKind::from_name`, and Role configuration validation SHALL accept them.

#### Scenario: Parsing and formatting new Agent kinds
- **WHEN** `AgentKind::from_name` is called with `"agy"`, `"opencode"`, or `"freehand"`
- **THEN** it returns `Some(AgentKind::Agy)`, `Some(AgentKind::OpenCode)`, and `Some(AgentKind::Freehand)` respectively, and `name()` round-trips each value

### Requirement: `agy` launch, resume, and additive plugin MCP injection
For `AgentKind::Agy`, the Outpost SHALL launch `agy --dangerously-skip-permissions --settings <json> -i <brief-message>` (trusting the Worktree, setting `artifactReviewPolicy: "always-proceed"`, and adding `--continue` on resume) with no OTLP env vars. The Outpost SHALL inject the `jidoka` MCP server via a per-Worker plugin directory outside the Worktree linked from git-excluded `.agents/plugins.json`, and SHALL refuse to start if `.agents/mcp_config.json` already defines `jidoka`.

#### Scenario: Fresh and resumed `agy` launch commands
- **WHEN** `agent::command(AgentKind::Agy, &launch)` is called with `resume = false` and `resume = true`
- **THEN** the fresh command invokes `agy --dangerously-skip-permissions --settings <json> -i <brief-message>` and the resumed command adds `--continue`

#### Scenario: Repository defining `jidoka` in `.agents/mcp_config.json` is refused
- **WHEN** a Worktree's `.agents/mcp_config.json` already defines an MCP server named `jidoka`
- **THEN** the Outpost refuses to start the `agy` Worker and reports a `worker_start_failed` Event

### Requirement: `opencode` launch, resume, additive MCP injection, and OTLP telemetry
For `AgentKind::OpenCode`, the Outpost SHALL launch `opencode --standalone --auto --prompt <brief-message>` (adding `--continue` on resume), inject `mcp.jidoka` via `OPENCODE_CONFIG_CONTENT` reading the per-Run bearer file with `{file:<bearer-file>}` (`oauth: false`), and export `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`, and `OTEL_RESOURCE_ATTRIBUTES=jidoka.worker=<worker>` when telemetry is enabled.

#### Scenario: `opencode` launch carries additive MCP config and OTLP env
- **WHEN** `agent::command(AgentKind::OpenCode, &launch)` is called with telemetry enabled
- **THEN** `argv` starts with `opencode --standalone --auto` and `env` sets `OPENCODE_CONFIG_CONTENT` referencing the bearer file (not the raw token) alongside `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_RESOURCE_ATTRIBUTES`

### Requirement: `freehand` launch, resume, and isolated `FREEHAND_HOME` MCP injection
For `AgentKind::Freehand`, the Outpost SHALL launch `freehand -p <brief-message>` (adding `-c` when resuming), set `FREEHAND_HOME` to a per-Worker directory outside the Worktree that links host authentication from `~/.freehand/` (when present) and writes `config.json` merging user settings with `mcp_servers.jidoka` (`url` and `Authorization: Bearer <token>` with `0600` permissions, keeping the bearer out of `argv`), and emit no OTLP environment variables.

#### Scenario: `freehand` launch uses per-Worker `FREEHAND_HOME` and `-c` on resume
- **WHEN** `agent::command(AgentKind::Freehand, &launch)` is called with `resume = false` and `resume = true`
- **THEN** `argv` invokes `freehand -p <brief-message>` (with `-c` on resume) and `env` sets `FREEHAND_HOME` to the Worker's prepared directory

### Requirement: Outpost advertises only provisioned Agent kinds
When constructing an Outpost, `available_agents` SHALL probe `PATH` for each Agent kind's binary (`claude`, `codex`, `pi`, `agy`, `opencode`, `freehand`) and advertise only the kinds installed on the Host, while remaining injectable in tests so automated suites require no external binaries.

#### Scenario: Only installed Agent binaries are advertised
- **WHEN** a Host has `claude` and `agy` on `PATH` and lacks `codex`, `pi`, `opencode`, and `freehand`
- **THEN** the Outpost advertises `[AgentKind::ClaudeCode, AgentKind::Agy]`
