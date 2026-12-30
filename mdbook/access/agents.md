# Agent authentication and Telemetry

## OpenTelemetry receiver

The Outpost's receiver of OpenTelemetry (`/v1/logs` of the same address) takes no bearer, because an exporter would hold it in its environment or settings, where the Outpost keeps none of the MCP endpoint's. It counts only the model calls that name a Worker whose Agent holds a bearer now, caps what one post can say, and keeps nothing of the account or the machine that an exporter adds; it has no limit on how many posts come, so any process that reaches the address can post Usage for a running Worker, and fill the Outpost's Events, as fast as it likes ([ADR 0014](../adr/agents.md#adr-0014)).

## Agent tools and authentication

The MCP endpoint is the Outpost's, not the Factory's. An Agent reaches it on the loopback address of the machine it shares with the Outpost, and the Outpost turns each tool call into a typed call to the Factory over its registered link.

The Factory checks that the Worker is the current one for its issue and Role (the Coordinator's, for its Project), that it belongs to that Outpost, and that the tool is one of its Role's; it records every refusal; `push` and `sync`, which are the Outpost's own, are the exception, and the Outpost reports their refusals as Events.

### Bearers

An Agent authenticates with a bearer that the Outpost mints for each Run of the Agent and the Agent sends on every request, in both MCP protocol eras (the revision 2026-07-28 has no `initialize` and no session id, and Pi still uses them). It is bound to the Worker and its Role's tools, and the Outpost revokes it when the Agent is restarted or closed or the Worker ends.

The Outpost writes the short-lived bearer to a file outside the Worktree, readable only by the Agents' user. Claude Code and Codex use a header helper to read it. For Pi, the Outpost generates an extension for the Run that calls the helper for the `Authorization` value. A repository MCP server with the same name can [interfere with this setup](../research/README.md#mcp-server-conflicts).

The Outpost rewrites the file before the bearer expires, the Agent runs the helper again after a refusal, where its client does, and the file is removed when the Worker ends. No bearer is in an argument or the environment. Another process of the same user can read the file, which is accepted. The tools an Agent holds are granted per Role: a small common set, with tools added only to the Roles that need them.
