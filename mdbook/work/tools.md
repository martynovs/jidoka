# Tools

Mise provisions the binaries on a Host ([ADR 0011](../adr/agents.md#adr-0011)). Outside every Worktree, the Outpost renders and locks a toolchain from the Factory's [Agent pins](../self-hosting/outpost.md). It starts each Agent by its verified absolute path, not by a name that the Project's `PATH` could resolve to a different program.

## Project tools

A Project's own tools come from the `mise.toml` in its repository, installed on demand before the Agent starts, so nothing is installed per Project in advance and the tools follow the repository's versions.

The Outpost honors that configuration in full, its `[env]`, hooks, templates, scripts and source-building tools included. It trusts the Worktrees, tools and code of the Projects it serves: an admin vouches for a Project at adoption, and an Outpost serves only the Projects it lists.

The one precaution is to run the install as the Agents' user, through the driver, in the Worker's own terminal before the Agent starts, with none of the Outpost's secrets. An Agent can write that configuration on its branch. The next Worker's install would otherwise run it as the user that holds the Forge keys.

## CLI checks and installation failures

When the Outpost provisions an Agent's binary on a Host, and when it starts and finds a version it has not checked, it reads the CLI's `--help`, running it as the Agents' user since that user can write the binary, and checks that every flag it will pass (including any flag required to enforce `read_only` Roles) is listed, and keeps the result for that binary's version.

A flag that is missing is a Failure of the Host naming the Agent kind and the flag, and the Outpost starts no Worker with that Agent there, rather than starting it without the flag, which could leave a permission prompt that no one answers. The Failure ends when the Outpost provisions a version that has every flag, which a person brings about by changing the toolchain in the configuration that the Factory renders it from.

An install that fails is a Failure of the Host naming the tool and, if one file is to blame, that Project's file, never a silent fall-through to whatever is on `PATH`. What was installed, its versions and how long it took are Events, so the time before an Agent starts is accounted for.
