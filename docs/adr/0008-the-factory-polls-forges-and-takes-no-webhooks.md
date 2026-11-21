# The Factory polls Forges and takes no webhooks

The Factory learns of changes on a Forge only by polling each adopted Project, and the Factory turns the difference between two snapshots, read through the `forge` port, into Events. It serves nothing beyond the API of the UI and the registered Outpost link, so it has no inbound route for a Forge, no webhook secrets to verify, and nothing more exposed to attack; this follows from the goal of keeping the blast radius small.

## Considered Options

Webhooks are faster and use fewer API calls, but each needs an inbound route and a signature check, a missed delivery loses a change unless polling backs it up, and a Forge on a private network may not reach the Factory at all. Polling with a webhook only as a hint to poll sooner was also considered; it still needs the route, so it was dropped. The cost of polling is latency and API calls, and a rate limit on a Forge that has one.

## Revisit when

The latency of polling hurts the work, or a Forge's rate limits make it impractical.
