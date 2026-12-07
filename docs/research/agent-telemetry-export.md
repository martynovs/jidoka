# What Claude Code, Codex and Pi export over OpenTelemetry

Researched 2026-11-25 from first-party documentation and the installed Pi package. Terms are in [`CONTEXT.md`](../../CONTEXT.md). This is research, not a decision; the decision is [ADR 0014](../adr/0014-agents-report-usage-and-telemetry-over-opentelemetry.md).

| | Claude Code | Codex | Pi |
|---|---|---|---|
| Built-in export | `CLAUDE_CODE_ENABLE_TELEMETRY=1`, then the standard `OTEL_*` variables (`OTEL_METRICS_EXPORTER`, `OTEL_LOGS_EXPORTER`, `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_EXPORTER_OTLP_PROTOCOL`); traces are beta (`CLAUDE_CODE_ENHANCED_TELEMETRY_BETA=1`, `OTEL_TRACES_EXPORTER`) | the `[otel]` table of its configuration: `exporter` is `none` by default, or an `otlp-http` or `otlp-grpc` table with `endpoint` and `headers` | none |
| Usage | the `claude_code.api_request` event: `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens`, `cost_usd`, `model`, `duration_ms`; the metric `claude_code.token.usage` by `type` (`input`, `output`, `cacheRead`, `cacheCreation`) | the metric `codex.turn.token_usage` by `token_type` (`total`, `input`, `cached_input`, `output`, `reasoning_output`); token counts on `codex.sse_event` at `response.completed` (`input_token_count`, `output_token_count`, `cached_token_count`, `cache_write_token_count`, `reasoning_token_count`, as observed below) | an extension sees every turn |
| Prompt text | `claude_code.user_prompt`, redacted unless `OTEL_LOG_USER_PROMPTS=1` | `codex.user_prompt`, redacted unless `log_user_prompt = true` | an extension |
| Reply text | `claude_code.assistant_response`, redacted unless `OTEL_LOG_ASSISTANT_RESPONSES=1` | `codex.agent_response`, final answers only, when `log_agent_responses = true` | an extension |
| Tool calls | `claude_code.tool_result`: name, success, `duration_ms`, input and result sizes; parameters and input with `OTEL_LOG_TOOL_DETAILS=1` | `codex.tool_result`: duration, success, an output snippet; `codex.tool_decision`; arguments not documented (observed to carry both, below) | an extension |
| Tool output | only as the trace event `tool.output` with `OTEL_LOG_TOOL_CONTENT=1` (beta tracing), or in full request and response bodies with `OTEL_LOG_RAW_API_BODIES`; content cut at `CLAUDE_CODE_OTEL_CONTENT_MAX_LENGTH`, 61,440 by default | a snippet only (observed: `output`, with `output_truncated`, below) | an extension |
| Tagging a Run | `OTEL_RESOURCE_ATTRIBUTES` (comma-separated `key=value`); `session.id` and `prompt.id` on events; `user.email` is always included when known | `OTEL_RESOURCE_ATTRIBUTES` (observed below); a conversation id in the common metadata | the extension's choice |
| Who may set it | a repository's `.claude/settings.json` cannot set exporter variables; managed settings can | administrators can enforce it in `requirements.toml` | the extension registered in the Pi of the machine of Agents |

## Pi

Pi (1.6.0 installed, 1.6.1 latest on npm) ships `@earendil-works/pi-telemetry`, "vendor-neutral telemetry contracts and typed schema utilities", which has "no exporter, global current-span state, or dependency on a telemetry backend" (its bundled `README.md`). The CLI wires no exporter; its only switch named telemetry, `PI_TELEMETRY` or `enableInstallTelemetry`, is an anonymous install ping (`docs/settings.md`, `docs/environment-variables.md` of the package). Its extension API exposes `turn_start` and `turn_end`, `message_start` to `message_end`, `tool_execution_start` to `tool_execution_end`, `tool_call`, `tool_result` and `provider_stream_event` (`docs/extensions.md`), which is enough for an extension to export everything above. Community extensions do so, none from Pi's authors: `pi-otel`, `@narumitw/pi-otel` (also Langfuse), `@b1tank/pi-otel`, `@leocavalcante/pi-otel` (metadata only), `@runtypelabs/pi-otel`, `@damngamerz/pi-otel`, and `@aantenore/pi-otel` (an adapter for the `pi-telemetry` contract); the new section below compares all nine.

## Existing OpenTelemetry extensions for Pi, compared 2026-12-06

The nine Pi extensions that npm lists (`pi-otel`, `@b1tank/pi-otel`, `@narumitw/pi-otel`, `@leocavalcante/pi-otel`, `@damngamerz/pi-otel`, `@mammothb/pi-otel`, `@runtypelabs/pi-otel`, `@aantenore/pi-otel`, `pi-otel-telemetry`) were unpacked, read and not run, except `pi-otel` 0.3.0 (nikiforovall, Apache-2.0).

- **What they export:** spans and metrics in the OpenTelemetry GenAI conventions, where each model call is a `chat {model}` span with `gen_ai.usage.input_tokens` and `gen_ai.usage.output_tokens`, and the metric `gen_ai.client.token.usage`. None emits Claude Code's `api_request` log record with token counts. The cache attributes are spelled differently: `gen_ai.usage.cache_read_input_tokens` (`pi-otel`), `gen_ai.usage.cache_read.input_tokens` (`@b1tank/pi-otel`, `@mammothb/pi-otel`), `pi.usage.cache_read_tokens` and others.
- **Protocol:** only `pi-otel` offers `http/json` (and `http/protobuf` and `grpc`). `@b1tank/pi-otel` sends `http/protobuf` only and disables a signal for any other protocol. Four of the nine read `OTEL_RESOURCE_ATTRIBUTES` (`pi-otel`, `@b1tank/pi-otel`, `@leocavalcante/pi-otel`, `pi-otel-telemetry`).
- **Run once:** `pi -e npm:pi-otel@0.3.0` on the laptop (Pi 1.7.0, `pi-subagents` installed, not added to Pi's settings), with `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`, `OTEL_RESOURCE_ATTRIBUTES=jidoka.worker=w1`, `PI_OTEL_METRICS=1`, `PI_OTEL_LOGS=1` and `PI_OTEL_SPAN_NAMING=genai`, on the prompt that delegated one task to a subagent:
  - One post of each signal, all chunked JSON, the traces at the end of the run in one batch. The `jidoka.worker` tag was on the resource.
  - Two `chat gpt-6.2-sol` spans (12402 and 13287 input, 41 and 5 output) with `pi.cost.usd`, and `invoke_agent pi`, `pi.turn` and `execute_tool delegate_task` spans with no usage. The metric `gen_ai.client.token.usage` held 25689 input and 46 output, which is those two calls.
  - The subagent's model call (1915 input) is in neither: a subagent loads no extensions, and `pi-otel` does not read `delegation:registry`. The extension of jidoka's own counted all three calls on the same prompt. Of the other eight, none reads `delegation:registry` either (`@mammothb/pi-otel` has an attribute for the session id of a nested agent, for other extensions to set), but only `pi-otel` was run.
  - The resource also carries the whole command line of the process, which includes the prompt text, the working directory, the user, the host name and a host id; the logs were lifecycle events such as `pi.session.end`, without per-call usage.
  - Loading it installed 85 npm packages, among them one with a postinstall script (`protobufjs`), which npm did not run.
- **What follows:** adopting one would mean the receiver reads GenAI spans and their several spellings, the subagents would still need a listener of jidoka's own, and each Pi run would load third-party code and its dependencies.

## Sources

- Claude Code: <https://code.claude.com/docs/en/monitoring-usage> (the first 100,000 of 183,752 characters were read; events after `tool_decision` were not).
- Codex: <https://learn.chatgpt.com/docs/config-file/config-advanced>, the OpenTelemetry section.
- Pi: the package installed by Homebrew at `/opt/homebrew/Cellar/pi-coding-agent/1.6.0/`, and the npm registry for its latest version and the community extensions.

## Observed 2026-12-06

One run each (on the agents machine, Linux x86_64, unless a bullet says it was on the laptop) against a throwaway OTLP/HTTP listener on loopback that stored each POST body, with the export set to `http/json`.

- **Claude Code 2.1.318**, `claude -p --model haiku` with one shell tool call, and `CLAUDE_CODE_ENABLE_TELEMETRY=1`, `OTEL_METRICS_EXPORTER=otlp`, `OTEL_LOGS_EXPORTER=otlp`, `OTEL_EXPORTER_OTLP_PROTOCOL=http/json`, `OTEL_EXPORTER_OTLP_ENDPOINT` and `OTEL_RESOURCE_ATTRIBUTES`:
  - It posts to `/v1/logs` and `/v1/metrics` within a second or two of the run.
  - The attributes of `OTEL_RESOURCE_ATTRIBUTES` arrive on the resource of every log and metric, so a Run can be tagged at the source.
  - One `claude_code.api_request` event per model call carries `model`, `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_creation_tokens` (with the 5-minute and 1-hour split), `cost_usd`, `cost_usd_micros`, `duration_ms`, `ttft_ms`, `request_id` and `session.id`. The run made two calls, so its Usage is the sum of two events.
  - `claude_code.token.usage` and `claude_code.cost.usage` arrive as metrics as well.
  - `prompt` and `response` are `<REDACTED>` by default, as documented.
  - Every log and metric carries `user.email`, `user.id`, `user.account_uuid` and `organization.id` as attributes; the Outpost has to drop them before it sends anything on.
  - The other events seen were the hooks, plugins and MCP connections of the machine's own configuration, and `tool_decision` and `tool_result`.
  - Run again with the environment the Outpost sets (logs only, `http/json`, a tag), it posted to `/v1/logs` with `Content-Type: application/json` and no `Content-Encoding`, so nothing is compressed.
- **Codex 0.167.1**, `codex exec`, with the exporter set by `-c` overrides (`otel.exporter={otlp-http={endpoint=…/v1/logs,protocol="json"}}`):
  - The exporter works in `codex exec` and posted logs: `codex.conversation_starts`, `codex.startup_phase`, `codex.api_request` and `codex.user_prompt`, and every one but `codex.api_request` carries `conversation.id`, the account's email and `auth_mode` as attributes.
  - On a first run the machine's Codex sign-in had expired, so the model call failed and no token count was seen; after it was signed in again the run reached the model.
  - `OTEL_RESOURCE_ATTRIBUTES` is honoured: `jidoka.worker=w1` was on the resource of every log, beside `service.name` (`codex_exec`), `service.version` and the SDK's attributes.
  - Each response that completes is a `codex.sse_event` with `event.kind` `response.completed`, whose attributes are `input_token_count`, `output_token_count`, `cached_token_count`, `cache_write_token_count`, `reasoning_token_count`, `tool_token_count` and `model`. `input_token_count`, `output_token_count` and `tool_token_count` came as `stringValue`, the others as `intValue` text. The cached tokens are inside the input (17014 input, 16768 cached, and 17019 for `tool_token_count`, which is the input and the output), where Claude Code's and Pi's are counted apart from it. The `cache_write_token_count` was 0 each time, so whether it is inside the input is not known.
  - A run makes more than one response with more than one model: a first response of 2 input and 0 output tokens, and responses of a second model beside the one that did the work. All are Usage.
  - `codex.tool_result` carries `tool_name`, `call_id`, `success`, `duration_ms`, the whole `arguments` (`{"cmd":"echo spike"}`) and the `output` (`Chunk ID … Process exited with code 0 …`), with `output_truncated` `false`, with no switch turned on: Codex exports what its tools were given and returned by default, where Claude Code does not. The outputs seen were short, so where Codex cuts a long one was not found.
  - Besides, the logs hold `codex.tool_decision`, `codex.tool_result` with its duration, `codex.turn_ttft`, `codex.websocket_request` and `codex.startup_phase`; the prompt text was `[REDACTED]` by default.
  - Naming a metrics exporter (`otel.metrics_exporter={otlp-http=…/v1/metrics…}`) posted metrics, among them `codex.turn.token_usage` by `token_type` (`input`, `cached_input`, `output`, `reasoning_output`, `cache_write_input` and `total`), summed over the turn; with no metrics exporter named, none was posted, and no traces were posted either way: naming only `otel.exporter` posted logs alone.
  - Run interactively (`codex` in a pseudo-terminal, as the Outpost starts it, with the same `-c` for the exporter and `OTEL_RESOURCE_ATTRIBUTES` set), it posted logs with the same tag and the same `response.completed` records.
- **Pi 1.5.2** (the version on the agents machine; the docs read are those of the 1.7.0 package on the laptop), with a short extension loaded by `pi -e` with `--no-extensions` and `-p`, on a model through Pi's own `openai-codex` sign-in:
  - `pi.on("message_end")` fires once per model response and `message.usage` holds `input`, `output`, `cacheRead`, `cacheWrite`, `reasoning` and `cost.total`; the extension posted each as an OTLP/HTTP JSON log record, and `tool_execution_end` posted one per tool call.
  - The run made two model calls and one tool call, and the listener received all three records, so the Usage of a Pi Run is the sum of its `message_end` events as it is for Claude Code.
  - The tags came from `OTEL_RESOURCE_ATTRIBUTES`, which the extension parses itself into the resource; Pi sets nothing of its own.
  - The extension's `fetch` is fire-and-forget with a one-second timeout and its errors are swallowed, so a missing receiver neither slows nor stops the Agent.
  - The extension, now the package `@martynovs/pi-token-usage-otel`, was run the same way (loaded from its directory with `pi -e`): two model calls made two posts, each an `api_request` with the model and the four counts as text integers and the tag on the resource, and Pi reported the cache read apart from the input count (135 input, 1024 cache read on the second call). It posts when an endpoint is set and needs no tag; the Outpost's receiver is what drops a record that names no Worker.
  - Subagents: the `@howarewoo/pi-subagents` package (0.5.0, one maintainer, no install scripts, one dependency) runs each subagent as a session of its own, so the parent's `message_end` does not see its model calls. It says them on Pi's event bus, `pi.events`, as `delegation:registry` with `{type: "sdk", child, event}`, where `event` is the child's own `message_end` with the same `message.usage` (`type: "changed"` events carry the child's running totals, which are not used). With the package installed in Pi 1.7.0 on the laptop and the extension listening on that channel, one prompt that delegated one task (profile `scout`, in the foreground) made three posts, two of the parent and one of the child (1915 input, 5 output), and the same prompt without the listener made two. The child's calls are counted as its Worker's, as the tag is the parent's; which subagent made a call is not kept. The package is installed per Pi, and nothing makes an Agent the Outpost starts load it.
  - Pi's sign-in is its own (`~/.pi/agent/auth.json`) and was valid where Codex's had expired.

## Not verified

- Whether Codex's `cache_write_token_count` is inside its input count, and whether its first response of 2 tokens is a real call or a warm-up of the connection.
- Whether Codex ever completes one response twice (a retry, or its websocket path beside the stream), or uses tokens in a response it aborts and so never completes: no run seen repeated a response, and none was aborted.
- Claude Code's interactive TUI, and `OTEL_LOG_USER_PROMPTS=1` and `OTEL_LOG_ASSISTANT_RESPONSES=1` (the redaction was seen, the text was not).
- The `http/protobuf` and `grpc` protocols; the receiver will have to accept what each Agent sends, and `http/json` was the only one used.
- Subagents of `pi-subagents` other than a foreground `scout` task (background tasks, nested ones): whether each reaches `delegation:registry` as an `sdk` event once, and whether one that runs as a `pi` process of its own loads the registered extension and posts itself as well.
- Pi's other events (`turn_start`, `turn_end`, prompt and reply text), its interactive mode, whether a Run's `session.id` survives a resumed session, and which of `message_end` and `turn_end` is the better boundary when a turn is retried.
