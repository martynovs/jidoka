# Architecture

The terms are in [`CONTEXT.md`](../CONTEXT.md). This is the shape of the code to build; none of it exists yet except the placeholder crate `crates/jidoka`, which goes when the first of these arrives.

## Rules

- **Layers, checked.** Every crate declares a `layer` in its manifest metadata, from the lowest: `domain`, `protocol`, `transport`, `services`, `process`, `tooling`. A crate depends only on its own layer or a lower one, and nothing outside `tooling` depends on `tooling`, except as a dev-dependency of a test. `just layers check` fails when a crate depends on a higher layer, and is to run in `just gate` once the recipe exists; it is built on `cargo metadata` and `jq`, and can be ported from the one in the ruex repository (`just/handbook/layers.sh` and `layers.jq`).
- **Naming.** A directory under `crates/` is its package name without the `jidoka-` prefix. Packages of the Outpost side are `jidoka-outpost-*`, in directories `outpost-*`. The two programs are built by `factory-cli` and `outpost-cli`.
- **Sans-IO.** State machines are pure and live in `domain` and `protocol`; I/O is behind ports (traits) implemented by shells, and each machine gets a Quint model with a replay ([ADR 0006](./adr/0006-state-machines-are-sans-io-and-model-replayed.md)).
- **Protocol is not transport.** `protocol` says what the messages mean; `transport` only carries bytes and knows nothing of the messages, so the stack can change without touching the rest ([ADR 0005](./adr/0005-iroh-and-irpc-carry-the-outpost-link.md)).
- **State and Events together.** The Factory and every Outpost each keep their own state and Events in their own database, SQLite or Postgres, and write a change of state and its Events in one transaction, by the code that applies a `step`. They reconcile by Event stream cursors ([ADR 0007](./adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).
- **Both engines.** Each store has a SQLite engine and a Postgres engine from the start, held to one answer by a conformance suite: Postgres for a deployment in Docker, Kubernetes or AWS, SQLite for a local run and for tests.
- **The web UI** is React with Mantine, TanStack Router and Query, built with Vite and bun, outside the Rust workspace. Its typed client is generated from the OpenAPI document that the Rust `contract` crate produces from the TypeSpec contract ([the research](./research/ui-libraries.md)).
- **Tools come from mise.** The Agents on a Host and each Project's own tools are provisioned by mise, honoring the repository's `mise.toml` in full ([ADR 0011](./adr/0011-mise-provisions-agents-and-project-tools.md)); mise is also meant to provision the tools of CI.
- **Two binaries.** The Factory and the Outpost are separate programs because an Outpost runs on a User's machine, a different trust domain; it links none of the Factory's store, auth or Forge-tracking code.
- **Crates arrive with their code,** never ahead of it.

## Crates

| Directory | Package | Layer | What it holds |
|---|---|---|---|
| `domain` | `jidoka-domain` | domain | The pure state machines and rules: Pipeline routing, Failure grouping, the Command lifecycle (record, claim, void), Worker slots and supersession, Wait accounting, placement, Brief and configuration layering |
| `protocol` | `jidoka-protocol` | protocol | The Factory–Outpost irpc service and message types, Event stream cursors and reconcile rules, MCP tool schemas |
| `contract` | `jidoka-contract` | protocol | The UI API contract |
| `transport` | `jidoka-transport` | transport | iroh: the connection between the Factory and an Outpost, carrying the irpc service that `protocol` defines; it knows nothing of the messages |
| `store`, `store-sqlite`, `store-pg` | `jidoka-store*` | services | The Factory's store port, and its SQLite and Postgres engines |
| `forge`, `forge-github`, `forge-gitlab`, `forge-forgejo` | `jidoka-forge*` | services | The Forge port: read issues and merge requests, create an issue, comment, labels, dependencies, close, merge, Forge events; one adapter per Forge, Forgejo and Gitea sharing one |
| `auth` | `jidoka-auth` | services | OIDC sign-in for the UI API, and the Access check for the UI API and for calls that arrive over an Outpost's link |
| `outpost-store`, `outpost-store-sqlite`, `outpost-store-pg` | `jidoka-outpost-store*` | services | The Outpost's own store port and engines: its Workers, Worktrees, Sessions and Events |
| `outpost-driver` | `jidoka-outpost-driver` | services | The terminal-driver port, and the Orca, herdr and Rex adapters |
| `outpost-agentkind` | `jidoka-outpost-agentkind` | services | How each kind of Agent is observed and told to report |
| `factory-cli` | `jidoka-factory-cli` | process | The Factory: UI API, scheduling, wiring |
| `outpost-cli` | `jidoka-outpost-cli` | process | The Outpost: the link, the MCP endpoint, the SSH reverse forwards, drivers, git work |
| `testkit`, `store-conformance`, `outpost-store-conformance`, `forge-conformance` | `jidoka-testkit`, `jidoka-store-conformance`, `jidoka-outpost-store-conformance`, `jidoka-forge-conformance` | tooling | Fakes, and each port's tests written once and run on every engine or Forge |

Both sides use the `forge` port: the Factory with the adopter's token to track and label, the Outpost with its own credentials for git and a mechanical merge. The polling and the diff of two snapshots into Events are the Factory's alone.

## Not decided yet

- The Manager's authentication through its Outpost ([access](./access.md)): whether the Factory limits what an Outpost may assert for its owner (a standing cap, off by default, enabled per Project, below admin, set in the Factory UI), and a hands-on test that passkeys work on the Outpost's `localhost` page and that Claude Code, Codex and Pi complete MCP OAuth against a local authorization server; a passphrase is the fallback if a passkey does not work.
- How the Agent's bearer reaches it on a Host and is protected there: where the file lives, when it is removed or rotated, and the mechanism for each of Claude Code, Codex and Pi ([the MCP research](./research/agent-mcp-auth.md), [Pi](./research/pi-agent.md)). The endpoint serves both MCP eras: Pi negotiates `2025-03-26` to `2025-11-25`, and Claude Code and Codex are reported to speak `2026-07-28` over HTTP.
- How an Outpost drives its terminal drivers (Orca, herdr and Rex): the operations the `outpost-driver` port needs, and how an Agent's state is observed. It is part of the core skeleton, so it comes before anything is built on it; this is being researched.
- Who is authoritative for what when the two streams are reconciled, beyond supersession and Commands ([ADR 0009](./adr/0009-commands-are-recorded-and-claimed-before-any-effect.md)).
- The `forge` port's exact capabilities, drawn from what the three Forges share ([the research](./research/forge-apis.md)). What differs is an optional capability that the adapter probes per Project; a missing one answers a typed "unavailable" and is a Failure that can be suppressed, never a failed call.
- The web UI's remaining choices: how it is served (a separate container or the Factory), how live updates are read (a hand-written reader of server-sent events), and a phone-width test for overflow and touch targets.
