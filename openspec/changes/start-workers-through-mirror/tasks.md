# Tasks

## 1. Project routing and Forge keys

- [x] 1.1 Add confirmed Forge SSH endpoint and host key configuration to Project adoption/settings. Persist it in both Factory stores and send it only to an eligible Outpost for that Project. Verify unconfirmed host keys and cross-Project or no-longer-eligible Outposts cannot read the routing data or start a Worker for that Project.
- [x] 1.2 Wire per-Project Forge key creation in the Outpost, authenticated public-key submission, and Factory reconciliation of deploy-key registration and revocation. Test missing credential scope, a lost registration reply, key and Project separation, and revocation on unregistration or loss of write Access while disconnected. Document the required Forge credential scope and confirmed host keys in the self-hosting guide.

## 2. Live Worker startup and bundle exchange

- [x] 2.1 Switch Worker startup in `sync.rs` and `worktree.rs` to the existing Mirror/bundle seam, with per-Clone exclusion and Outpost-owned staging. Test through a Worker start Command against a Git fixture: a published issue branch, no issue branch on a Project with a non-`main` default, and missing authoritative refs. Verify the Clone has no configured Git remote and the Agents' user makes no Forge connection.
- [x] 2.2 Enforce the separate Agents' OS user consistently for terminal driver probes and operations, Agent launch and Git in Clones. Confirm the Agent cannot read Outpost-owned state and the launch environment does not expose Outpost credentials. Exercise restart and terminal adoption with the configured driver under separate users, and refuse Worker capability when that configuration is absent or unusable. Document the OS user and driver setup.
- [x] 2.3 Reconstruct the same Worker binding on restart and use it for `sync`, `push` and automatic push on `done`. Extend startup-to-MCP coverage for pushed SHA capture, stale leases, a superseded Worker, oversized bundle refusal, and an unchanged head on `done`. Verify resumed Sessions and dirty or divergent Worktrees are preserved, and a fresh Worktree requires a successful Mirror refresh.
- [x] 2.4 Convert identified inactive legacy Clones without deleting local branches, Worktrees, Leftovers or Session references. Verify active or ambiguous Clones are preserved and refused for new starts, and that retry after interrupted migration is safe. Document migration and rollback without reintroducing direct Forge credentials.

## 3. Mirror-based retirement

- [x] 3.1 Resolve retired and swept Worktrees through Outpost-owned Project bindings. Replace `origin/HEAD` and direct fetch in retirement and sweeps with the verified Mirror default tip. Test through a Worker close and a later Outpost pass: squash-merged and deleted issue branch is cleaned, but a dirty, divergent, active, unmapped or unverified Worktree is preserved, including when a start overlaps a sweep. Update the Worktree cleanup documentation.

## 4. Integration verification

- [x] 4.1 On a disposable private Forge Project with a credential-free Agents' user and Orca, enrol the Outpost, start a Worker, push and sync a branch, restart the Outpost, retire a merged Worktree, and revoke the Forge key. Verify only the Mirror needs Forge Git access. Run the affected Factory routing, Forge conformance, Outpost startup, Worktree, Mirror, MCP and teardown test binaries via `just ci test`.
