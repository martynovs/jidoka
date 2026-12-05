# What Claude Code, Codex and Pi export over OpenTelemetry

Researched 2026-11-25 from first-party documentation and the installed Pi package. Terms are in [`CONTEXT.md`](../../CONTEXT.md). This is research, not a decision; the decision is [ADR 0014](../adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md).

| | Claude Code | Codex | Pi |
|---|---|---|---|
| Built-in export | `CLAUDE_CODE_ENABLE_TELEMETRY=1`, then the standard `OTEL_*` variables (`OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_PROTOCOL`); traces are beta (`CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1`, `OTEL_TRACES_EXPORTER`) | the `[otel]` table of its configuration: `exporter` is `none` by default, or an `otlp-http` or `otlp-grpc` table with `endpoint` and `headers` | none |
| Usage | the `claude_code.api_request` event: `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`, `cost_usd`, `model`, `duration_ms`; the metric `claude_code.token.usage` by `type` (`input`, `output`, `cacheRead`, `cacheCreation`) | the metric `turn.token_usage` by `token_type` (`total`, `input`, `cached_input`, `output`, `reasoning_output`); token counts on `codex.sse_event` at `response.completed` (field names not documented) | an extension sees every turn |
| Prompt text | `claude_code.user_prompt`, redacted unless `OTEL_LOG_USER_PROMPTS=1` | `codex.user_prompt`, redacted unless `log_user_prompt = true` | an extension |
| Reply text | `claude_code.assistant_response`, redacted unless `OTEL_LOG_ASSISTANT_RESPONSES=1` | `codex.agent_response`, final answers only, when `log_agent_responses = true` | an extension |
| Tool calls | `claude_code.tool_result`: name, success, `duration_ms`, input and result sizes; parameters and input with `OTEL_LOG_TOOL_DETAILS=1` | `codex.tool_result`: duration, success, an output snippet; `codex.tool_decision`; arguments not documented | an extension |
| Tool output | only as the trace event `tool.output` with `OTEL_LOG_TOOL_CONTENT=1` (beta tracing), or in full request and response bodies with `OTEL_LOG_RAW_API_BODIES`; content cut at `CLAUDE_CODE_OTEL_CONTENT_MAX_LENGTH`, 61,440 by default | a snippet only | an extension |
| Tagging a Run | `OTEL_RESOURCE_ATTRIBUTES` (comma-separated `key=value`); `session.id` and `prompt.id` on events; `user.email` is always included when known | configuration per run; a conversation id in the common metadata | the extension's choice |
| Who may set it | a repository's `.claude/settings.json` cannot set exporter variables; managed settings can | administrators can enforce it in `requirements.toml` | the extension the Outpost writes |

## Pi

Pi (1.6.0 installed, 1.6.1 latest on npm) ships `@earendil-works/pi-telemetry`, "vendor-neutral telemetry contracts and typed schema utilities", which has "no exporter, global current-span state, or dependency on a telemetry backend" (its bundled `README.md`). The CLI wires no exporter; its only switch named telemetry, `PI_TELEMETRY` or `enableInstallTelemetry`, is an anonymous install ping (`docs/settings.md`, `docs/environment-variables.md` of the package). Its extension API exposes `turn_start` and `turn_end`, `message_start` to `message_end`, `tool_execution_start` to `tool_execution_end`, `tool_call`, `tool_result` and `provider_stream_event` (`docs/extensions.md`), which is enough for an extension to export everything above. Community extensions do so, none from Pi's authors: `pi-otel`, `@narumitw/pi-otel` (also Langfuse), `@b1tank/pi-otel`, `@leocavalcante/pi-otel` (metadata only), `@runtypelabs/pi-otel`, `@damngamerz/pi-otel`, and `@aantenore/pi-otel` (an adapter for the `pi-telemetry` contract); none was reviewed.

## Sources

- Claude Code: <https://code.claude.com/docs/en/monitoring-usage> (the first 100,000 of 183,752 characters were read; events after `tool_decision` were not).
- Codex: <https://learn.chatgpt.com/docs/config-file/config-advanced>, the OpenTelemetry section.
- Pi: the package installed by Homebrew at `/opt/homebrew/Cellar/pi-coding-agent/1.6.0/`, and the npm registry for its latest version and the community extensions.

## Not verified

- Whether Codex's `[otel]` settings apply to its interactive TUI as well as to `codex exec`; the page does not say.
- The exact attribute names of Codex's conversation id and its token counts.
- That any of this was observed: no Agent was run with export enabled.
