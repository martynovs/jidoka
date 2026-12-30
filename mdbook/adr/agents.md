# Agent environment

## Mise provisions the Agents and each Project's tools, and the repository's configuration is honored in full

#### `adr-0011`

The Outpost uses mise to install the Factory's Agent pins from a toolchain and lock file outside all Worktrees. It starts each binary by absolute path so a Project cannot shadow it. Before launch, mise installs [Project tools](../work/tools.md) as the Agents' user, without Outpost secrets. Installation failure is a Host Failure, never a fallback to `PATH`.

Ignoring `mise.toml` would let installed tools drift from the repository's versions. Safe mode or a separate trust switch would restrict launch scripts but not the same Project's builds and tests. An admin vouches for the code at adoption and the Outpost lists the Projects it trusts. That trust covers `[env]`, hooks, templates, scripts and source builds. Put only values the Agent may read in mise's environment.

For Claude Code, Codex and Pi, the [first lock](../research/README.md#mise-locks) trusts checksums from mise's author, not vendor signatures. Revisit if Hosts reject mise's installers or an owner must serve untrusted code.

## Agents report Usage and Telemetry over OpenTelemetry to their Outpost

#### `adr-0014`

Agents must export Usage and Telemetry to the Outpost's [loopback OpenTelemetry receiver](../access/agents.md#opentelemetry-receiver), tagged by Worker. Missing Usage is unknown with a reason, never zero. The design calls for forwarding Telemetry by cursor to a separate Factory store that no decision reads. It allows prompts and replies but excludes tool arguments, output and edits.

The receiver currently records only [Usage](../events/usage.md#usage). Claude Code and Codex use built-in exporters. Pi uses Jidoka's separately installed `@martynovs/pi-token-usage-otel`.

Inferring Usage from [Session files](./agents.md#adr-0020) would require matching records in private formats to Runs after the fact. Exporters tag calls at the source. The [third-party Pi exporter tested](../research/README.md#agent-token-counts) missed subagent calls, so Jidoka supplies its own. Revisit if a vendor changes or drops its export.

## The Outpost collects each Session from the Agent's own files, into its own store

#### `adr-0020`

The Outpost reads each Agent's Session files as they grow, matches them to the Worker and stores the whole Session locally for analysis, including tool output and edits. It does not reconstruct Sessions from [OpenTelemetry](./agents.md#adr-0014), which remains the live source for Usage and timings. Tool output is unredacted and may contain secrets. [Session records](../events/usage.md#session-records) must stay on the machine until we decide what may leave and who may read it. Retention and pruning remain separate decisions.

Exports may truncate text or miss earlier turns. Reading files instead costs a reader per Agent kind. Revisit if a standard export covers the whole conversation, including tool output, or file formats change too quickly to follow.
