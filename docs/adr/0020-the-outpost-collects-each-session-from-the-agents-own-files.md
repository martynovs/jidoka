# The Outpost collects each Session from the Agent's own files, into its own store

The Outpost reads the files in which each kind of Agent records its Sessions on the machine it runs on, as they grow, and keeps each Session whole, with the text of what its tools read and the edits it made, in the Outpost's own store, to be analysed. Those files are the record of a Session. OpenTelemetry stays the live source of Usage and of the turns and tool calls of a Run and how long each took ([ADR 0014](./0014-agents-report-usage-and-telemetry-over-opentelemetry.md)); it is not the whole record of what was said, and a Session is not rebuilt from it.

## Considered Options

Carrying the conversation in the Agents' exports, with the content switches they have, needs no reader for each kind of Agent, but what each carries is its vendor's choice: Claude Code cuts what it carries at a set length, Pi has only what its extension writes, Codex exports the arguments and output of its tool calls by default but is not known to keep to a length, and nothing that happened before an export was on is in it. Reading the files alone might also give the Usage and the timings, which no research has checked for Claude Code or Codex, and it would still leave a call to be matched to its Worker, which the export is tagged with at the source.

## Consequences

A reader of the files of each kind of Agent is part of the Outpost, over formats that are private to each Agent and change with its releases. A file has to be matched to the Worker whose Session it holds. What a Session holds of its tools' output is not redacted by anything the Outpost does, so it can hold a secret that a tool read, and where it goes from the Outpost's store, and who may read it, are decided before it leaves the machine (an open item in [docs](../README.md)). The Outpost's store grows with every Session, and keeping and pruning it is its own decision.

## Revisit when

An Agent kind exports its whole conversation, tool output included, as a standard of OpenTelemetry does, or a release of an Agent changes its files faster than a reader can follow.
