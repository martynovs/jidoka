# Factory and Outposts

## The Factory delegates running Agents to Outposts

#### `adr-0001`

The Factory tracks each Project on its Forge with the adopter's token. It runs no Agents and does no work on Hosts. Users run [Outposts](../access/outposts.md) that connect out to the Factory and start Agents through terminal drivers. Agents run under a separate operating system account. Only the Outpost holds the [Forge keys](./forges.md#adr-0017).

Driving terminals centrally would simplify deployment but force the Factory to reach every Host, even behind firewalls, and hold credentials for every machine. Revisit if a deployment must run Agents on machines where Users cannot run an Outpost.

## iroh and irpc carry the link between the Factory and an Outpost

#### `adr-0005`

An Outpost initiates authenticated irpc calls over iroh, directly or through a self-hosted `iroh-relay` that sees only ciphertext. The Factory accepts only [registered endpoint ids](../access/outposts.md#outpost-registration), except to redeem an Enrolment code. Outposts need no sign-in. Agents call MCP on the Outpost's loopback address. The Outpost relays typed calls over the Link.

Tailscale would put each Outpost on a private network whose reach depends on policy. A WebSocket over HTTPS would need a public Outpost endpoint at the Factory. The Link grants access to one protocol without an extra inbound port or container privileges. The transport crate carries bytes without interpreting messages, so a replacement need not change the domain or protocol. Revisit if n0 breaks its 1.x compatibility promise or if relay failures or NAT traversal problems affect production.

## An Outpost is enrolled with a one-time code

#### `adr-0019`

Only a signed-in User with a passkey, never a Manager, can create an Enrolment code in the UI. The Factory shows the code (at least 128 random bits) once, stores only a hash and sets an expiry. The User or a Factory admin may cancel it. An unknown endpoint gets one [Link](./outposts.md#adr-0005) call: redeem. The Factory rejects malformed codes immediately and compares well-formed codes in constant time. In one transaction it consumes a known, unspent, unexpired code, registers the handshake-proven endpoint id under the issuing User and records the Event. It rejects registered ids and grants nothing else. After a lost reply the Outpost reconnects normally.

Unlike [manual registration](../access/outposts.md#outpost-registration), a code avoids copying back each machine's endpoint id. Generating the key in advance would require transferring its private half. Anyone holding an unspent code can enrol until it expires, so a reusable code would turn leaked configuration into lasting access. A global rate limit can delay legitimate attempts. Failed attempts produce secret-free Events and hourly counts for Factory admins.

A lost endpoint key requires a new registration and removal of the old one. With the same key, [admin recovery](../access/outposts.md#recovery-and-upgrades) is needed only if the Factory has acknowledged an Event missing from the restored store. Revisit if unknown endpoints cannot connect or another program needs enrolment.

## Commands are recorded when decided and claimed from the Factory before any effect

#### `adr-0009`

The Factory records each Command in the transaction that decides it and delivers it by cursor. Replacing a Worker atomically voids its unclaimed Commands. Before any effect, the Outpost must obtain a [claim](../events/recovery.md#command-claims) from the Factory. The Factory records refusals for voided Commands or superseded Workers. The Outpost commits the Command id, stored effects and cursor together so that repeated delivery cannot repeat the effect.

With a direct RPC, the Factory could crash after committing its decision but before sending the call. A lost reply would still require the Outpost to recognise retries. Draining the Command log before acting cannot catch a replacement decided just after the last read. A claim costs a round trip but checks the Factory's current Worker directly, so no generation counter per issue and Role is needed.

Unlike the [model's atomic start](../development/models.md#follow-one-guarantee), opening a terminal is external. The Outpost records the planned start with the Command id first and retries under the same terminal name to avoid starting a second Agent.

A claim cannot stop an Agent already running. Until reconciliation stops it, the Outpost may still [push](./forges.md#adr-0017) for a Worker it believes current, only to the issue branch and with a lease on the last head it saw.

Only acknowledged Commands past the retention period are eligible for pruning. Revisit if modelling proves too costly or history cannot be bounded.
