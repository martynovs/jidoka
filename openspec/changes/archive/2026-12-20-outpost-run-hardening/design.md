# Design: Outpost Run Hardening

## Context

`docs/events.md`, `docs/work.md`, ADR 0014, ADR 0017, ADR 0018, and ADR 0020 define the Outpost/Factory boundary: the Factory's sans-IO state machines consume only typed Events, never raw Telemetry or Sessions, and the Outpost isolates credentials and runs all repository commands as the Agents' user.

## Decisions

- **`wrq` loopback proxy over MCP:** Repository scripts (such as `just ci gate`) invoke `wrq` directly, so MCP is not the right boundary. A loopback HTTP proxy on the Outpost authenticated by the Agent's bearer token mirrors ADR 0014's OTel receiver, isolates `wrq`'s credential, auto-tags `(Project, issue, Worker, Worktree)`, and emits structured start/finish Events. While `wrq` talks over a Docker context, a thin `wrq` binary wrapper on `PATH` provides the same start/finish Events as a fallback.
- **Spin-loop breaker stays Outpost-local until escalation:** Running the SHA-256 streak tracker inside the Outpost's Session file tailer keeps raw tool outputs off the Factory link (ADR 0020) and nudging via the terminal driver reaches a spinning Agent that is not polling its Inbox.
- **Teardown commands in `.jidoka/` from default branch:** Relying on Agents to register cleanup commands is brittle; declaring them in `.jidoka/` (loaded from the Mirror's default branch, run as the Agents' user) paired with a birth-time-verified `lsof`/`/proc` sweep covers both planned scaffolding and stray child processes.
