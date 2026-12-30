# Jidoka

Jidoka runs coding Agents on machines you control. The **Factory** tracks issues on the Forge and
decides what work comes next. An **Outpost** runs the Agents on its Hosts and reports what happened.
When a decision needs a person, the Factory puts it in an Inbox.

## Start here

- [Set up a Factory and enrol an Outpost](./self-hosting.md). Build the binaries, put the Factory behind TLS and connect your first Project.
- [Follow an issue through a Pipeline](./work.md). See how a Worker gets its Brief, prepares a Worktree and reports a Step done.
- [Find out why work stopped](./events.md). Trace a Wait or Failure and see who can answer a Handoff.
- [Manage identity and Access](./access.md). Learn how Sign-in, Project Access and Manager Authorization fit together.
- [Contribute to Jidoka](./development/environment.md). Set up mise, find the right crate and run checks through wrq.

## Explore the system

Read the [architecture](./architecture.md) or explore the [interactive C4 viewer](./c4/).
The [API contracts](./api.md) describe the Factory HTTP API and the calls an Outpost makes over its Link.

The [decision records](./adr/README.md) explain the tradeoffs and the [research notes](./research/README.md)
preserve the evidence behind them. The [Glossary](./glossary.md) defines Jidoka's terms.

## Deferred, on purpose

- Pipeline shortcuts that end a Pipeline early, beyond Triage's proposal to drop an issue, which a person decides.
- The exact Steps of each Pipeline kind (dev, architecting, planning, sync, UI design); they are configured per Project.
- Where a Session goes from the Outpost that collects it ([ADR 0020](./adr/agents.md#adr-0020)), who may read it and how long it is kept; today the Factory tracks only where a Session lives.
- Moving a Session to another Host; a new Session starts from the branch on the Forge instead.
