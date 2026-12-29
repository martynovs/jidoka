# Design

## Context

`outpost-cli/src/app.rs` constructs both `WorkerGit` and `Worktrees`. `sync.rs::directory` starts Workers through `Worktrees::ready`, which clones and fetches `origin`, then registers a binding used only by the MCP Git tools. `mirror.rs::bootstrap_clone` proves the bundle path in tests but does not feed that startup seam. The current teardown path compares against `origin/HEAD`. ADR 0017 and `docs/access.md` require separate OS users for the Outpost and its Agents.

## Goals / Non-Goals

- Give startup, MCP Git operations and teardown one binding for the Project, Mirror, Clone, Worktree and issue branch. Keep Forge identity and credentials out of the Clone and Agent commands.
- Preserve the current Host layout and Worktree/Session associations. Do not build a Worktree store only to maintain a second notion of which Worktree a Worker holds.
- Do not add a credential to an Agent, introduce per-Worker user isolation, move Sessions between Hosts, or install Agents via mise.

## Decisions

1. **Prepare the Mirror from Factory routing, not repository files.** Use the confirmed Forge SSH endpoint and host keys associated with the Project and the existing Outpost identity. Generate the Forge key under the Outpost's OS user and send only its public half over the authenticated link. At the Forge seam, reconcile deploy-key registration by Project, Outpost and public key before recording readiness. Store the Forge key identity so that Factory removal can be retried after losing routing or the link. Verify routing and the owner's write Access at registration and again before publishing readiness; unsupported or failed registration must be visible and cannot fall back to HTTPS or a personal login. Reuse the existing host-key mismatch Failure; do not learn new host keys from a failed connection.
2. **Make `Worktrees::ready` consume Mirror history.** Refresh the bare Mirror once for a preparation, resolving the issue branch and actual Forge default branch from one trustworthy fetch. Import the refs through a bundle into a per-Host, per-Project Clone, under `refs/forge/*`. Use a separate binding for each Worker and preserve the existing Role branches and fresh Worktree naming. Do not use the test bootstrap unchanged: it checks out a branch in its target and does not own the linked Worktree lifecycle. Remove the direct clone/fetch path rather than keep it as a fallback. Distinguish authoritative missing issue branch from failure to fetch; only the former permits a new Worktree to start from the default branch.
3. **Separate OS identities at the launch seam.** The Outpost user owns its private key, Mirror and protected state. The Agents' user owns the Clone and Worktrees and runs their Git commands, terminal driver and Agent. Use the same Agents' user for driver probing, opening, observing and adopting terminal windows. Pass only the Agent environment it needs. Keep bundle staging in Outpost-controlled storage and exchange contents as data, not through an Agent-controlled output path written by the Outpost. Validate the existing supported driver paths with distinct users; if a configured driver cannot run for the Agents' user, refuse to claim worker capability rather than use the Outpost's OS identity.
4. **Preserve continuity, including on upgrade.** Keep the existing Session references, resume from an isolated existing Worktree when a refresh fails, and leave divergences or dirty state untouched. For a fresh Worktree, require verified refs and make a sibling. Convert a legacy Clone only when none of its Worktrees is active: retain local refs and Worktree state, replace the direct Forge configuration and obsolete tracking refs without deleting local commits, and verify the resulting ownership before launch. If ownership or conversion cannot be verified, preserve it and report the required action.
5. **Make cleanup a consumer of Mirror state.** `WorkerGit` continues performing leased pushes, bounded bundle import and `sync` for the bound Worktree. Retirement and periodic sweep use the Mirror's verified current default tip and reconcile `refs/forge/*` without needing `origin`. Resolve swept Worktrees to their Project from Outpost-owned mapping, not from Git configuration supplied by the Agents' user. Share preparation/retirement exclusion for each Clone and recheck terminal and binding state before removal. Compare ancestry or squash equivalence against that verified tip; preserve Worktrees when fetch, identity, activity, cleanup or Leftovers checks are uncertain. Keep Forge writes in the Mirror and existing cleanup commands under the Agents' user.

## Risks / Trade-offs

- A Forge credential that can poll issues but not register deploy keys is insufficient for Worker startup. Report the missing Forge capability or insufficient credential scope while leaving issue polling available.
- Migration must preserve local branches even when there is no reliable mapping to a Project. Leave ambiguous Clones untouched instead of trying to infer a Project from their writable configuration.
- Serializing per-Project Mirror operations and per-Clone Git changes keeps shared refs coherent. Do not serialize unrelated Projects or leave locks held while Agents run.

## Migration Plan

1. Configure the Agents' OS user and terminal driver, and confirm the Forge host keys and deploy-key capability for the Project. Deploy the Factory and Outpost versions that exchange the new Project routing data before enabling Worker placement on that Outpost.
2. Let existing terminals finish or stop them deliberately; convert inactive Clones in place only after recording which Project owns them. Preserve unsupported or unmapped Clones for manual migration. Start one Worker on a private Project before enabling the other Projects on that Outpost.
3. On rollback, stop new placement for the affected Outpost and preserve its Clones and Worktrees. Do not restore a direct Forge `origin` or provide a Forge credential to the Agents' user.
