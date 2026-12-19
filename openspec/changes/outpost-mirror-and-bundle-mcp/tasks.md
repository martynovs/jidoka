# Tasks: Outpost Mirror, Forge Key Isolation, and Bundle `push`/`sync` MCP Tools

Tracked in GitHub issue `#4`.

## 1. Domain & Brief
- [x] 1.1 Add `"push"` and `"sync"` to `jidoka_domain::agent::tools_of(false)` and update any tests asserting the exact tool list.
- [x] 1.2 Update `crates/factory-cli/src/brief.rs` to instruct Workers to use `sync` (`refs/forge/<branch>`) and `push` instead of `git push origin`.

## 2. Outpost Mirror & Hardened Git
- [x] 2.1 Implement `crates/outpost-cli/src/mirror.rs` (`Mirrors`, per-Project lock, hardened `git`, SSH key + `known_hosts` `GIT_SSH_COMMAND` + `HostKeyMismatch` detection, remote-less Clone/Worktree bootstrap from bundle, bounded `push` with `transfer.fsckObjects=true` + `--force-with-lease`, and `sync` into `refs/forge/*`, with optional `sudo -n -u <agent_user> -H`).
- [x] 2.2 Add `--agent-user` (`JIDOKA_OUTPOST_AGENT_USER`) and `--max-bundle-bytes` (`JIDOKA_OUTPOST_MAX_BUNDLE_BYTES`, default 64 MiB) to `crates/outpost-cli/src/app.rs`.

## 3. Outpost MCP `push` / `sync` & Auto-push on `done`
- [x] 3.1 Add `push` and `sync` tools and per-Worker `WorkerGit` bindings to `crates/outpost-cli/src/mcp.rs` and `crates/outpost-cli/src/app.rs` (`serve_mcp`).
- [x] 3.2 Wire `WorkerGit` registration/cleanup in `crates/outpost-cli/src/sync.rs` and auto-push before recording `agent_done` on `done`, recording `push_refused`, `sync_refused`, and `forge_host_key_mismatch` Events on refusal/mismatch.

## 4. Tests and verification
- [x] 4.1 Add unit & integration tests with real local `git` bare upstreams covering hardened Mirror, remote-less Clone, bundle `push`, oversized bundle refusal, lease refusal + `sync` into `refs/forge/*`, `HostKeyMismatch` classification, MCP `push`/`sync` + auto-push on `done`, and updated `brief.rs`.
- [x] 4.2 Verify `openspec validate --all` and `just ci gate` on `wrq`.
