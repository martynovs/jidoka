# Commands are recorded when decided and claimed from the Factory before any effect

The Factory records each Command in the same transaction that decides it and carries it to the Outpost by cursor over the link, never by a request, which is used only to read or for the Outpost's own calls. The Factory records which Worker is current for each issue and Role, and for the Project in the Coordinator's case, and superseding a Worker makes the replacement current and voids the old Worker's unclaimed Commands in one transaction. An Outpost applies no Command, "start a Worker" included, until it asks the Factory for a claim and the Factory grants it from its own store, so a Command read hours later by a returning Outpost is refused, and the refusal is recorded; the Outpost also dedupes by Command id in the same transaction as its effects and cursor, and the Factory prunes acknowledged Commands after a configured retention.

## Considered Options

Native irpc calls need no log, but they leave a window in which a decision is committed and the call is never made, and a retry after an unknown outcome duplicates unless the Outpost dedupes anyway; the research ([command delivery](../research/command-delivery.md), [liveness and placement](../research/outpost-liveness-and-placement.md)) found that the Outpost's dedupe and its record of intent are needed under every option. A counter of generations per issue and Role was dropped: the Factory is the one authority and is asked at the moment of the effect, so recording the current Worker is enough. Reading the whole log to its end before acting removes most stale Commands but not one decided just after, which the claim closes.

## Consequences

An extra round trip per Worker start. Starting an Agent cannot join the Outpost's database transaction: the Outpost records its intent with the Command id before it opens the terminal, and a retry opens the terminal under the same name, which starts no second Agent ([the driver port](../architecture.md)); the Quint model treats the start and its record as one step. The claim cannot stop an Agent that is already running on a Host, which is stopped when the Outpost reconciles; the Outpost pushes only for the Worker it knows to be current ([ADR 0017](./0017-the-outpost-holds-the-forge-keys-and-pushes-for-its-agents.md)), so a push for a superseded Worker is refused once the Outpost has reconciled, and one made before that lands, on an issue's own branch, which is not eliminated; a push over the branch is a lease on the head the Outpost last saw, so it cannot overwrite a commit that Outpost has not seen.

## Revisit when

Modelling the Command lifecycle proves heavier than the failure analysis suggests, or the history of Commands cannot be bounded.
