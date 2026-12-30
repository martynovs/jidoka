# Forge access

The Factory serves only the API of the UI, and no endpoint for a Forge or an Agent: it polls Forges and takes no webhooks ([ADR 0008](../adr/forges.md#adr-0008)).

The Factory keeps the tokens it holds envelope-encrypted, and never shows or logs one: the API shows the last four characters and a way to replace it ([ADR 0010](../adr/access.md#adr-0010)).

## Writes to the Forge API

The Factory works on a Forge with the token the adopter supplied for the Project, so its changes carry the name of the account behind that token. It is the only writer to a Forge's API: Agents hold no Forge credential: they read the Forge, and ask for any write, through the tools of their Role, and the Outpost pushes their commits ([ADR 0016](../adr/forges.md#adr-0016)).

## Forge keys and pushes

The Outpost, not its Agents, holds the Forge keys ([ADR 0017](../adr/forges.md#adr-0017)). An Agent has `git` for its own work, no remote and no Forge credential, and the Outpost pushes for it from a Mirror it owns, only to the Agent's issue branch and only for the current Worker; the mechanism is in [ADR 0017](../adr/forges.md#adr-0017) and [work](../work/sessions.md).

An Agent reads the Forge through the tools of its Role, which the Factory answers with the Project's token, so no credential for the Forge's API is on a machine of Agents.

The default branch, and any branch the Project names as protected, refuse pushes from the Forge key, so a change reaches them only by the Factory's merge: the Factory sets the rules at adoption where the Forge allows, and a Project without them has a Failure that can be suppressed.

The rule that an Agent writes nothing to a Forge holds on a machine where no personal Forge login is left for an Agent to use. An adopter who wants the Factory's own writes attributed to it supplies a token of a bot account made for the repository; otherwise the Factory works under the adopter's own name (the Outpost's pushes carry the identity of its deploy key).
