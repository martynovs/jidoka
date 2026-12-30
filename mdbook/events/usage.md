# Time and Usage

## Time

An issue's time is split between Jobs and Waits. Each Wait names what held up progress. To account for that time, Outposts report the wrq jobs they observe and requests for human input, whether in a terminal, a web UI or an Inbox.

An Agent's Job ends at the last working Event the Outpost reported, not when the Factory notices the trouble, so a crash or silence is not counted as work. The Wait that follows includes the delay in noticing it. A person's Job runs from the Handoff until they or their Manager mark the Step done.

A Wait or a delay that an open Failure causes is linked to it: while a Failure is open, the Factory records each Job it stopped or delayed and each Wait it lengthened, with the time lost, against the Failure. A retrospective then adds that time up by Cause, Project and Role, so a Failure has a cost and not only a count.

## Usage

Agents send a record of each model call, tagged with their Worker, to the Outpost's [OpenTelemetry receiver](../access/agents.md#opentelemetry-receiver). The receiver extracts Usage and discards the rest of the payload.

The Outpost reports the Usage of each model call as an Event, and the Factory accounts it to the Run's Job, and through the Job to its issue, Role and Project, next to the Job's time. A Run that exported no Usage has unknown Usage with the reason, never zero.

### Telemetry

[ADR 0014](../adr/agents.md#adr-0014) describes the planned store for turns, tool calls and timings. You cannot retrieve prompts or replies from the Factory's Usage records.

### Session records

The Outpost keeps each Session in its own store, read from the files in which the Agent records it, tool output and edits included, whether or not the Agent exports anything ([ADR 0020](../adr/agents.md#adr-0020)). It is for analysis and no decision of the Factory reads it; what it holds is not redacted, so it stays on the Outpost until what may leave and who may read it are decided.

### Retention and retrospectives

The Factory tracks Usage without enforcing a limit. The collected data will inform any future limits.

Events, with the Causes and the action Events of Failures, are kept as long as the Factory's database and never pruned: they are the record that retrospectives learn from, including offline analyses such as a Miss Deriver (scanning for Coordinator decisions that did not escalate, followed within 24 hours on the same issue by a Failure, revert, or human Input) and a Session refusal-friction miner over collected Sessions (ranking refused MCP calls and refused `done` reports by follow-up recovery turns). Pruning them, if it ever comes, is a decision of its own.

### wrq metrics

The Factory [verifies Evidence](../work/pipeline.md#evidence-from-wrq) for the wrq jobs named by the Agent. Collecting durations and queue times for every wrq job in a Project is a separate goal.
