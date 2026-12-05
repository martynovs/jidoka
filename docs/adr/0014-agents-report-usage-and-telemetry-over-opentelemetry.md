# Agents report Usage and Telemetry over OpenTelemetry to their Outpost

Every Agent exports its Usage and Telemetry over OpenTelemetry to a receiver of its Outpost, which an Agent on the Outpost's machine reaches on its loopback address, as it does the Outpost's MCP endpoint, and the Outpost tags each Run with its Worker, issue and Role. Claude Code and Codex use the export they have built in; Pi, which has none, uses an extension of jidoka's own that the Outpost writes beside the file that registers its MCP endpoint. What Codex leaves out of its export, the arguments and the full output of its tool calls, is not recovered. Of the text, the export carries only what an Agent is told and says (its prompts and replies: decisions, reports, the problems it raises), never what its tools read or the edits it makes, and the Outpost sends it to the Factory by cursor, as it sends Events, into the Telemetry store.

## Considered Options

Reading each Agent's own session records gives everything, the text of tool output included, but needs a reader per Agent kind over private formats that change with any release, and a way to match a record to its Run. Reading both covers Codex's gaps at the cost of two readers per Agent kind. A community extension for Pi would save writing one, but puts a third party's package in every Pi Run. The research is in [agent telemetry export](../research/agent-telemetry-export.md).

## Consequences

One standard source for every Agent kind, tagged at the source, so nothing matches a vendor's file to a Run afterwards. A repository cannot redirect it: Claude Code refuses exporter settings from a repository's `.claude/settings.json`. What each Agent kind exports is the vendor's choice and changes with its releases, and Codex's Telemetry has no tool arguments and only a snippet of each tool's output.

## Revisit when

A retrospective needs what Codex leaves out, in which case its session records fill that one gap, or a vendor drops or changes its export.
