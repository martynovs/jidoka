# `agy` (the Antigravity CLI) as a jidoka Agent: launch, MCP endpoint, what is unverified

Research date 2026-12-18. Terms are in [`CONTEXT.md`](../../CONTEXT.md); the other kinds are in [agent-mcp-additive-injection](./agent-mcp-additive-injection.md) and [pi-agent](./pi-agent.md). Every claim is **documented** (read in the docs below) or **unverified**: `agy` is not installed on the machine this was written on, and it needs a Google sign-in, so nothing here was run.

Sources: <https://antigravity.google/docs/cli/reference/> (flags, `settings.json` keys), <https://antigravity.google/docs/cli/headless/> (print mode, permissions, authentication), <https://antigravity.google/docs/cli/mcp/> (MCP configuration), <https://antigravity.google/docs/customization-discovery/> (`.agents/` discovery).

## How the Outpost starts it

```
agy --dangerously-skip-permissions --add-dir <config dir> --settings '{"trustedWorkspaces":["<Worktree>","<config dir>"]}' -i "<first prompt>"
```

| Choice | Why | Status |
|---|---|---|
| `-i`, not `-p` | The other kinds are TUIs in a terminal window the driver watches; `-p` ends after one turn. `-i` runs the first prompt and goes on interactively. | documented |
| The Brief in the first prompt | No option appends to the system prompt. | documented (absent) |
| `--dangerously-skip-permissions` | "Auto-approve all tool permission requests": the stance of every kind. Whether it covers MCP tools (the docs say unconfigured MCP tools default to Ask) | flag documented; MCP coverage **unverified** |
| `--settings` with `trustedWorkspaces` | Inline JSON that overrides `settings.json` for the session and is never saved: the analogue of Codex's `-c projects=…`. Whether it suppresses the trust dialog in a new Worktree | key documented; effect **unverified** (the trust page is not served) |
| No `--continue` | Which conversation it picks ("the most recent") is not said to be the one of the directory; two Workers of a user could pick up each other's. A run that resumes starts afresh with a prompt to read the Brief again. | decision |
| No environment | No variable for telemetry, updates or MCP is documented. | documented (absent) |

## The MCP endpoint

`agy` has no flag, no variable and no header helper for MCP: only `mcp_config.json` (keys `serverUrl`, `headers`) in `~/.gemini/config/` (shared by every Worker of the user), in `<workspace>/.agents/` (inside the Worktree) or in a plugin, and the docs give no rule for merging them. The Outpost writes `<work dir>/<terminal>.agy/.agents/mcp_config.json` (mode 0600, outside every Worktree, as the `.bearer` file is), with the bearer as a literal, and passes the directory with `--add-dir`. It does not start the Agent when a `.agents/mcp_config.json` of the Worktree or a directory above it, or the user's, already defines `jidoka`. The file is removed when the Agent ends.

## Unverified, for the owner to check with a real `agy`

1. `--add-dir` makes `agy` read `<dir>/.agents/mcp_config.json` (the docs say `.agents/` is scanned in the workspace folder and each parent folder up to the repository root, not in an added folder). If not, the fallback is the Worktree's own `.agents/mcp_config.json`, excluded through the clone's `info/exclude`, which puts a bearer inside the Worktree. The signal of a miss is that the Outpost's endpoint receives no `initialize`.
2. `trustedWorkspaces` stops the trust dialog in a new git worktree.
3. `--dangerously-skip-permissions` covers the MCP tools of `jidoka`.
4. What `-c` selects, and whether `--continue` takes the conversation of the directory it runs in.
5. `-i` with a long prompt through the terminal driver.

## Known gaps

- **The bearer is not renewed.** `refresh_bearers` rewrites only the `.bearer` file, so an `agy` that runs through a restart of its Outpost keeps a revoked bearer in its file.
- **No status channel.** `agy` documents no OSC 7501, only OSC 9;4 progress bars, so the Outpost reports no `worker_status` for it and an `agy` Worker that makes no MCP call for the silent limit is reported silent, as any kind that does not report.
- **Usage is unknown.** The docs describe OpenTelemetry for the SDK only; the CLI's "Enable Telemetry" is an account setting. Its Usage is unknown, with that reason ([events](../events.md#usage)).
- **`read_only`** is not enforced for any kind; `agy` has `--mode plan` and `permissions` rules for it.
