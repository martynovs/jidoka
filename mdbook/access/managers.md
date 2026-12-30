# Manager Authorization

A Manager runs on the owner's own machine, so it reaches the MCP endpoint of an Outpost that runs there too, with no Hosts and no Agents of its own (a Manager on a machine with no such Outpost has no way in; none is designed): the Outpost is how the Manager reaches the Factory, and the Agents' Outposts are on their own machines.

## Consent and passkey approval

The Manager authenticates to that endpoint with MCP OAuth against a local authorization server of the Outpost, which approves nothing itself: it sends the owner's browser to a consent page in the Factory UI, which shows the Outpost, the Projects and the duration.

The owner, signed in, approves with a passkey that they enrolled in the Factory UI, bound to the Factory's origin, in a ceremony that the Factory binds to that request in its store, so that tap can approve that request alone, once, before it expires.

The Factory verifies it and issues a short-lived token, bound to that request and to the Outpost, which the Outpost's authorization server hands to the client once. The Outpost mints none ([ADR 0012](../adr/access.md#adr-0012)).

## Checking Manager calls

The Outpost relays the token with each call. The Factory checks the token, the approved Projects and the owner's current [Access](./users.md#project-access). It records the Manager alongside the owner on each action.

Losing Access to one Project blocks calls to that Project. It does not revoke the token for other approved Projects. If Access returns while the Authorization is still valid, the Manager can use the same token again.

## Limits of the approval

Run a Manager on a separate Outpost with `--manager-only` and bind its MCP endpoint to loopback. The Factory does not enforce that separation. An Outpost declares its own Hosts, so check the Outpost on the consent page before approving a request.

A compromised Outpost can start a request but cannot approve it. It can use a token it sees until the owner ends the Authorization or the approved duration expires. A new Authorization requires another passkey tap.
