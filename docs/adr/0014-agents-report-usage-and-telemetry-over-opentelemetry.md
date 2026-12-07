# Agents report Usage and Telemetry over OpenTelemetry to their Outpost

Every Agent exports its Usage and Telemetry over OpenTelemetry to a receiver of its Outpost, which an Agent on the Outpost's machine reaches on its loopback address, as it does the Outpost's MCP endpoint, and the Outpost tags each call with its Worker, which is for an issue and a Role. Claude Code and Codex use the export they have built in; Pi, which has none, uses `@martynovs/pi-token-usage-otel`, an extension of jidoka's own, in a repository and an npm package of its own, which the Pi of the machine the Agents run on has registered and which reads where to post and whose calls they are from the environment the Outpost starts Pi with. Of the text, the Outpost keeps and sends to the Factory by cursor, as it sends Events, into the Telemetry store only what an Agent is told and says (its prompts and replies: decisions, reports, the problems it raises), never what its tools read or the edits it makes, which are in its Session ([ADR 0020](./0020-the-outpost-collects-each-session-from-the-agents-own-files.md)); Codex exports the arguments and the output of its tool calls without being asked, and the Outpost leaves them out.

## Considered Options

Reading each Agent's own session records gives everything, the text of tool output included, but needs a reader per Agent kind over private formats that change with any release, and a way to match a record to its Run. Those files are the record of a Session all the same, which the Outpost collects beside this export ([ADR 0020](./0020-the-outpost-collects-each-session-from-the-agents-own-files.md)), while this export stays the source of Usage and Telemetry. Reading both covers Codex's gaps at the cost of two readers per Agent kind. Nine community extensions for Pi exist, and none posts the record the receiver reads: they export GenAI spans and metrics under attribute names that differ between them, only one speaks JSON and one only protobuf, none reads the calls of a subagent of the `pi-subagents` package from its event bus (the one that was run missed them), and each puts a third party's package and its dependencies in every Pi Run. The research is in [agent telemetry export](../research/agent-telemetry-export.md).

## Consequences

One standard source for every Agent kind, tagged at the source, so nothing matches a vendor's file to a Run afterwards. A repository cannot redirect it: Claude Code refuses exporter settings from a repository's `.claude/settings.json`. What each Agent kind exports is the vendor's choice and changes with its releases, and Codex exports the arguments and output of its tool calls without being asked, which the Outpost has to leave out of Telemetry. A Pi that has not registered the extension exports nothing, which nothing yet detects: its Usage is to be unknown, with the reason, once the Factory sums Usage.

## Revisit when

A vendor drops or changes its export.
