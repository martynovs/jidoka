# Docs

The vocabulary is [`CONTEXT.md`](../CONTEXT.md). Behavior is in [events](./events.md) (what happens to an Event, a Failure and a Message), [work](./work.md) (issues, Pipelines, Jobs, placement, Sessions, configuration) and [access](./access.md) (identity and Access). The shape of the code is in [architecture](./architecture.md). Decisions with their reasons are in [`adr/`](./adr), and what they were judged on is in [`research/`](./research).

## Deferred, on purpose

- Pipeline shortcuts that end a Pipeline early, beyond Triage's proposal to drop an issue, which a person decides.
- The exact Steps of each Pipeline kind (dev, architecting, planning, sync, UI design); they are configured per Project.
- Where a Session goes from the Outpost that collects it ([ADR 0020](./adr/0020-the-outpost-collects-each-session-from-the-agents-own-files.md)), who may read it and how long it is kept; today the Factory tracks only where a Session lives.
- Moving a Session to another Host; a new Session starts from the branch on the Forge instead.
