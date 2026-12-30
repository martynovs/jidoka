# API contracts

Changing an operation? See [API contracts and code generation](./development/api.md).

[Open the API reference](./api/) and choose **UI API** or **Outpost Link** to search operations and inspect their request and response types. The viewer reads OpenAPI 3 files generated from the same TypeSpec sources as the Rust code. It sends no requests to a Factory.

| Contract | TypeSpec source | OpenAPI 3 |
| --- | --- | --- |
| [UI API](./api/#contract) | [`api/contract/main.tsp`](https://github.com/martynovs/jidoka/blob/main/api/contract/main.tsp) | [contract.json](./api/contract.json) |
| [Outpost Link](./api/#protocol) | [`api/protocol/main.tsp`](https://github.com/martynovs/jidoka/blob/main/api/protocol/main.tsp) | [protocol.json](./api/protocol.json) |

## UI API

The browser calls `/api/` on the [Factory's HTTPS origin](./self-hosting/factory.md). The `__Host-signin` cookie identifies the browser's Sign-in. For a Project operation, the Factory checks the User's [Access](./access/users.md#project-access) to that Project.

## Outpost Link

The Outpost calls the Factory using [irpc over iroh](./adr/outposts.md#adr-0005). **The methods and paths in this OpenAPI file are not HTTP endpoints.** The Factory identifies the Outpost by its registered endpoint id. An unregistered Outpost can only redeem a [one-time Enrolment code](./adr/outposts.md#adr-0019).

A Manager calls its Outpost over MCP. The Outpost forwards those calls over the Link under the [owner's Authorization](./adr/access.md#adr-0012).
