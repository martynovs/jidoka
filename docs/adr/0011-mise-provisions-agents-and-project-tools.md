# Mise provisions the Agents and each Project's tools, and the repository's configuration is honored in full

Mise installs the binaries on a Host: the Agents (Claude Code, Codex, Pi) from a toolchain and lock file that the Outpost owns outside every Worktree and renders from the Factory's configuration, and each Project's tools from the `mise.toml` in its repository, on demand before the Agent starts, so nothing is installed per Project in advance and the tools stay in sync as the repository's versions change. The Outpost honors the repository's configuration in full, its `[env]`, hooks, templates, scripts and source-building tools included, and trusts the Worktrees of the Projects it serves: a Project's own tools and code are trusted, because adopting a Project means an admin vouches for it and an Outpost serves only the Projects it lists, so the Outpost does not guard against them, except that it runs the install as the Agents' user with none of its own secrets ([work](../work.md#configuration-and-briefs)). Agents are started by the absolute path of the pinned binary, not by a name that the repository's `[tools]` could shadow. The same `mise.toml` is intended to drive CI.

## Considered Options

Ignoring the repository's configuration altogether, or running mise in safe mode with a per-Project trust switch, keeps a repository's code from running at launch, but it defeats the purpose or adds a setting for a threat that is not guarded against anyway, since the Agent runs the Project's build scripts and tests. Honoring the configuration in full keeps the on-demand tools and the sync with the repository.

## Consequences

An install failure is a Failure of the Host, never a silent fall-through to the `PATH`. Mise cannot hide a secret from the Agent, so it carries only values the Agent may read (the credential file's path, ports, flags that turn each Agent's updater off). It takes checksums for the three Agents from a service run by mise's author at the first lock, with no vendor signature to check ([the research](../research/mise.md)).

## Revisit when

Hosts refuse mise's installers, or an Outpost's owner needs to serve a Project whose code they do not trust.
