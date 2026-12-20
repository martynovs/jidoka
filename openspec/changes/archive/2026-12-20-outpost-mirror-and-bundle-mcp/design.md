# Design: Outpost Mirror, Forge Key Isolation, and Bundle `push`/`sync` MCP Tools

Tracked in GitHub issue `#4`. Implements [ADR 0017](../../../../docs/adr/0017-the-outpost-holds-the-forge-keys-and-pushes-for-its-agents.md).

## Context

- `crates/outpost-cli/src/worktree.rs` currently runs plain `git clone <url>` directly into the Agent's directory, leaving an `origin` remote and relying on ambient credentials.
- `crates/outpost-cli/src/mcp.rs` serves `done`, `ask`, `inbox`, `requests`, `answer`, `decide`, `escalate`, `notice`.
- `crates/factory-cli/src/brief.rs` currently tells Agents to run `git fetch` and `git push origin HEAD:<branch>`.

## Decisions

- **Hardened `git` wrapper (`crates/outpost-cli/src/mirror.rs`):** Every Outpost-side `git` invocation clears the environment (`env_clear()`), keeps only `PATH`, sets `GIT_CONFIG_NOSYSTEM=1`, `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_TERMINAL_PROMPT=0`, and passes `-c core.hooksPath=/dev/null -c core.fsmonitor=false -c credential.helper=`. Forge operations set `GIT_ALLOW_PROTOCOL=ssh` (or `file` for local/test upstream repositories); bundle imports set `GIT_ALLOW_PROTOCOL=file` and `-c transfer.fsckObjects=true`.
- **Per-Project serialization:** `Mirrors` holds a `Mutex<BTreeMap<String, Arc<Mutex<()>>>>` so fetch, bundle import, and push for a single Project never race.
- **SSH keys & `known_hosts`:** `ensure_ssh_key(dir)` generates a `0600` Ed25519 key via `ssh-keygen` if absent and returns the public key. `ssh_command(key, known_hosts)` builds the exact `GIT_SSH_COMMAND` from ADR 0017 (`StrictHostKeyChecking=yes`, `IdentitiesOnly=yes`, `BatchMode=yes`, `-F /dev/null`, `GlobalKnownHostsFile=/dev/null`). Stderr matching `host key verification failed` or `remote host identification has changed` maps to `MirrorError::HostKeyMismatch`.
- **Optional `--agent-user` (`JIDOKA_OUTPOST_AGENT_USER`):** When set, Agent-side git commands (`git bundle create`, `git fetch <bundle>`, clone/worktree creation) run via `sudo -n -u <agent_user> -H -- git ...`; when unset (single-user dev/test), they run `git` directly so `just ci gate` tests the full bundle round-trip with real `git` and zero `sudo` dependency.
- **Bounded bundle reading & known-tip filtering:** `Mirror::push` first checks whether the Worktree's `HEAD` already equals the Mirror's tip for `<branch>` (returning the current head as an up-to-date no-op so reviewers or post-push `done` calls succeed). Otherwise it filters Mirror tips to those present in the Clone, spawns `git bundle create - HEAD ^<known-tips...>`, and reads stdout via `std::io::Read::take(max_bundle_bytes + 1)` into a private Outpost temp file; exceeding `max_bundle_bytes` (default 64 MiB, configurable via `--max-bundle-bytes`) kills the child and returns `MirrorError::BundleTooLarge`. Upstream pushes use plain `git push --force-with-lease=<branch>:<expected>` with no `-o` push options.
- **`sync` into `refs/forge/*`:** Fetches Forge into the Mirror, computes missing commits against the Clone's refs (succeeding as a no-op if already up to date), streams a bundle into a temp file in the Agents' area, runs `git fetch <bundle> +refs/heads/*:refs/forge/*` as the Agents' user, and always removes the temp bundle file.
- **Auto-push on `done` and `push`/`sync` MCP tools:** `mcp::Shared` holds an optional `Arc<WorkerGit>` registry mapping active `WorkerId -> WorkerBinding { project, worktree, branch, url }` registered by `sync.rs` when opening a Worker and removed on `revoke`. `push` and `sync` look up the calling Worker's binding; `done` pushes before recording `agent_done` when a binding is present (if push fails, `done` refuses and records `push_refused`).
