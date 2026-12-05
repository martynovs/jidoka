# iroh and irpc carry the link between the Factory and an Outpost

The Factory runs in a container whose only public surface is the API of the UI, so an Outpost connects out to it with iroh, and the two speak irpc over that connection, through a self-hosted `iroh-relay`. A User registers an Outpost's endpoint id in the UI, and the Factory accepts a connection only from a registered id (or one that redeems an enrolment code and does nothing else, [ADR 0019](./0019-an-outpost-is-enrolled-with-a-one-time-code.md)), so an Outpost needs no sign-in of its own; the Factory has no endpoint for Agents either: the MCP endpoint is the Outpost's, which an Agent on the Outpost's machine reaches on its loopback address, and the Outpost relays typed calls to the Factory over this link, so the Factory sees only registered Outposts, apart from one that is enrolling. The transport is one thin crate that carries bytes and knows nothing of the messages, so the stack can be replaced without touching the domain or the protocol.

## Considered Options

Tailscale (a sidecar, tsnet or Headscale) gives an Outpost a network position governed by a policy file whose default in a new tailnet allows everything, and its Rust library is a preview, while the stable embedding is Go only. A WebSocket over HTTPS needs a public endpoint for Outposts, which the Factory does not have. iroh gives an Outpost one authenticated application connection to one protocol, a relay that sees only ciphertext, and a Factory container that needs no inbound port or extra privileges. The cost is a young stack (iroh 1.0 shipped 2026-06-15 and irpc 1.0.0 on 2026-11-09), so the findings, with sources and open relay issues, are in [the research](../research/factory-outpost-transport.md).

## Revisit when

n0 breaks its 1.x promise, or its open relay and NAT-traversal problems hurt in production.
