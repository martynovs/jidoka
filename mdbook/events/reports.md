# Reporting Events

An Agent uses its [Outpost's tools](../access/agents.md#agent-tools-and-authentication) to send a Decision request to the Coordinator's Inbox or a Handoff to the human Inbox. The sending is recorded as an Event.

## Outpost observations

An Outpost reports the Events it observes in its Agents (a crash, an exit without done, a `context_overflow`, a typed LLM-provider fault, a `wrq job` start or finish observed through its loopback `wrq` proxy or wrapper, a CI result from a run an Agent started, waiting for human input in any form including pre-first-turn startup dialogs) and the faults and live pressure vitals of its Hosts (disk full, network lost, available RAM, free disk, CPU load).

Each Agent kind is integrated by its Outpost, which decides what it can observe; Outpost-local hooks and watchers carry the Run id so late signals from a prior Run are dropped. The Factory sees only the Events that arrive, each with the timestamp of when it happened on the Host.

An Outpost keeps its own record of its Events and reconciles it with the Factory's by Event stream cursors, so Events from a period without a link arrive late but are timed correctly ([ADR 0007](../adr/pipelines.md#adr-0007)).

## Factory observations

The Factory itself notices a Forge it cannot reach, an Outpost that stopped connecting, and an Agent that went silent. It learns of changes on a Forge only by polling each adopted Project's Forge; the difference between two snapshots becomes Events, including `checks_awaiting_approval` when an outside-contributor check suite reports `ACTION_REQUIRED`.

## Event types

Event types include: working, done, exited, context_overflow, provider_auth_failed, provider_outage, provider_refusal, usage, Message sent, enrolment made, redeemed, refused, expired or cancelled, CI result, checks_awaiting_approval, wrq started or finished, waiting for human input, crash, disk full, network lost, Forge unreachable, Outpost disconnected, action taken.

A Failure is not an Event but the record of one fault: the Events that report it, or the Factory opening it itself, as it does for silence.

## Handoff or Decision request

A UI review is a Handoff by design: the Coordinator can do nothing with it, so it goes to the human Inbox, where a person or their Manager has to look. An Agent waiting for human input that it did not plan for is a Decision request, which the Outpost sends on the Agent's behalf when it observes the wait; the Coordinator tries to resolve it first.

So is an Agent that exits cleanly without having said it is done and without having sent a Message (a reply to an Input counts as a Message sent, and ends a Job off its Step with its own Cause): the Outpost sends the Decision request. An exit after a Decision request or a Handoff is not that. A crash and silence are Failures, not Decision requests.

## Refused reports

The Outpost refuses a report that does not follow its Role's format, such as a done with a missing field, an unknown category, an unanswered Finding or an unanswered Input. It also relays and counts the Factory's [Evidence refusals](../work/pipeline.md#evidence-from-wrq). Each refusal tells the Agent what to correct.

After as many refusals in one Run as its Role allows (a setting of the Role in the layers described in [work](../work/briefs.md), 3 by default), the Outpost accepts no more and sends the Coordinator a Decision request in the Agent's name, with the last refused report and its errors.
