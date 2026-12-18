# Plan: add `agy` (Antigravity CLI) as an Agent kind

**Read this first.** The planner could not read issue #3 (no `gh` login, private repo). This plan comes from its title, "Add agy (Antigravity CLI) as a
first-class Agent kind", the code, and the Antigravity docs (cited below). If the issue body or a comment says something that contradicts this, the issue wins.

"First-class" is taken to mean what Codex and Pi have today: a kind the Factory accepts in a Role's configuration, an Outpost that advertises it
and starts it with its Brief and the Outpost's MCP endpoint, and the docs that say so. It is **not** taken to include Usage, Telemetry, Session
collection, `read_only` enforcement or mise provisioning: none of those is built for any kind yet (`docs/architecture.md`, "Not built").

## What the change touches (the writer and the caller of each)

A kind is one `AgentKind` variant. Everything on the Factory side derives from `AgentKind::ALL` and `from_name`, so one variant reaches it without
more code (callers: `factory-cli/src/service.rs:245` validates what an Outpost advertises, `layers.rs:229` resolves a Role's `kind`,
`ui/config.rs:101` validates `RoleView.kind`). The Outpost side needs the real work: `agent::command` (called by `sync.rs::launch`) and `ADVERTISED`
(called by `sync.rs::advertise`).

| Crate / file | Change |
|---|---|
| `crates/domain/src/agent.rs` | Variant `Agy` (doc: Antigravity CLI), added to `ALL` (length 4), `name()` = `"agy"`. `default_kind` is unchanged. |
| `crates/outpost-cli/src/agent.rs` | `Agy` arm in `started` and in `command`'s resume branch; add to `ADVERTISED`; a pure `agy_mcp_config(url, bearer)` and a `agy_settings(...)` builder, like `pi_extension`. |
| `crates/outpost-cli/src/sync.rs` | In `launch`: for `Agy`, write the MCP config file (private, outside the Worktree) as the Pi extension is written; refuse the start when a config the repository or the user owns already defines `jidoka` (below). Remove the file in `revoke`. |
| `crates/outpost-cli/src/agent.rs` `Launch` | One new field for the directory that holds the Agy config (like `extension`). |
| `api/contract/main.tsp`, `api/protocol/main.tsp` | The two doc comments that list ``claude-code`, `codex` or `pi` `` get `agy`; then `just api` so `crates/{contract,protocol}/src/generated/types.rs` match (the gate's `api-check` fails when stale). |
| `CONTEXT.md` | **Agent**: "Its program is its Agent kind: Claude Code, Codex, Pi or the Antigravity CLI (`agy`)." |
| `docs/research/agy-agent.md` (new) | What was found of `agy`, with the sources below and each claim marked documented / unverified, in the form of `pi-agent.md`. This is where the open questions live, so the code comments stay short. |
| `docs/events.md` (line 93), `docs/adr/0014-…` (para. 1 and Consequences) | One sentence each: `agy` documents no OpenTelemetry export, so its Usage is unknown, with that reason. Do not rewrite the ADR; append the sentence. |
| `docs/architecture.md` (line 78 and the Usage paragraph, line 100), `docs/self-hosting.md` ("What has not been run") | Say how `agy` is started (flags below), that the owner runs `agy login` once as the Agents' user, and that `agy` has not been run for real. |

Not touched on purpose: `factory-cli` (no kind-specific code), the store (kinds are strings), `outpost-driver`, `otlp.rs`, mise provisioning
(ADR 0011 is not built), and the Quint models (a kind is not modeled).

## How `agy` is started

From the docs (https://antigravity.google/docs/cli/reference/, `/headless/`, `/mcp/`, `/customization-discovery/`):

```
agy --dangerously-skip-permissions
    --add-dir <config dir>                (the Outpost's, outside the Worktree)
    --settings '{"trustedWorkspaces":["<Worktree>","<config dir>"]}'
    -i "Your Brief is in <file>: read it first, and follow it."
```

- **Interactive, not `-p`.** The other kinds run as TUIs in a terminal window the driver watches; `-p` exits after one turn and would end the Worker
  after its first turn. `-i` runs an initial prompt interactively and goes on with the session. `agy` documents no positional prompt, so the
  `-i` pair is last, where `command` pops and replaces the first prompt on a resume.
- **The Brief goes in the first prompt**, as for Codex: `agy` documents no system-prompt-append option.
- **No permission prompt:** `--dangerously-skip-permissions` ("auto-approve all tool permission requests"), the same stance as the other kinds
  (`docs/architecture.md` line 78).
- **Trust:** `--settings` takes an inline JSON object that overrides `settings.json` for the session and "is never saved", and `trustedWorkspaces`
  is a `settings.json` key. This is the analogue of Codex's `-c projects=…`. Whether it suppresses the trust dialog is **unverified** (the CLI's
  trust behaviour is not documented; the trust page 404s).
- **MCP endpoint:** the docs give `agy` no flag and no environment variable for MCP, and no header helper: only `mcp_config.json`, in
  `~/.gemini/config/` (shared by every Worker of the user: no), in `<workspace>/.agents/` (inside the repository's Worktree: no), or in a plugin.
  The plan: the Outpost writes `<work_dir>/<terminal_name>.agy/.agents/mcp_config.json` (mode 0600, outside every Worktree, like `.bearer`) and
  passes the directory with `--add-dir`:
  ```json
  {"mcpServers":{"jidoka":{"serverUrl":"<mcp_url>","headers":{"Authorization":"Bearer <bearer>"}}}}
  ```
  The bearer is a literal in that file because `agy` has no helper (the other kinds run `bearer_helper`); it is in no argument list and no
  environment variable and no file of the repository. `header --file` is not used for this kind.
- **Resume:** start fresh. Do **not** pass `--continue` unless a hands-on check shows that "the most recent conversation" is the one of the
  directory the Agent runs in. If it is the user's latest anywhere, two Workers of one user would pick up each other's conversation, which is
  worse than losing context. So the resume prompt is the Codex one ("Your Brief is in …: it may have changed since you last read it, read it
  again, and go on from where the Worktree stands"), with the same arguments as a start.
- **Telemetry/env:** none documented (the CLI's "Enable Telemetry" is an account toggle; OTel is documented for the SDK only). No `OTEL_*`
  variable is set, and `OTEL_RESOURCE_ATTRIBUTES` is not needed. No update-check switch is documented, so none is set.

## Refusing a start that the repository could capture

`agy` does not say how global, workspace and plugin MCP configs merge (the docs say so themselves), so a repository's `.agents/mcp_config.json`
(or the user's `~/.gemini/config/mcp_config.json`) that defines `jidoka` could shadow or merge with ours, as a Codex `config.toml` can. Do what
Codex has: `agent::agy_config_files(cwd)` lists `.agents/mcp_config.json` in `cwd` and each ancestor and the user's `~/.gemini/config/mcp_config.json`;
`defines_jidoka`-like reading (JSON, `mcpServers.jidoka`) returns the first file that has it; `launch` refuses the start with the file named, as
for Codex. Reuse `defines_jidoka`'s shape; do not generalize it for two users.

## Tests (each fails before the change)

1. `crates/domain/tests/agent.rs`: `from_name("agy")` is `Agy`; every name in `ALL` round-trips (this test already loops over `ALL`, so it
   covers `agy` once the variant exists; add the one assertion `AgentKind::Agy.name() == "agy"`).
2. `crates/outpost-cli/tests/agent.rs`:
   - `agy_gets_the_endpoint_from_a_config_dir_the_brief_in_its_prompt_and_no_bearer`: `argv[0] == "agy"`; `--dangerously-skip-permissions`,
     `--add-dir <dir>` and `--settings` with `trustedWorkspaces` holding the Worktree; the last argument names the Brief file; `argv` and `env`
     hold no `Bearer` and no bearer; `env` has no `OTEL_*`.
   - `agy_resumes_without_continue_and_says_to_read_the_brief_again`: a resumed launch has no `--continue`/`-c` and a last argument that names the Brief.
   - `agy_mcp_config_names_the_endpoint_and_the_bearer_header` (pure function; parse the JSON with `serde_json`, assert `serverUrl` and `headers`).
   - `agy_config_files_lists_the_workspace_levels_and_the_users_and_a_defined_jidoka_is_found` (temp dir with a file defining `jidoka`, one that
     does not, one that is not JSON, one that is missing).
3. `crates/outpost-cli/tests/skeleton.rs:1900`: the kinds the Factory holds of an Outpost become `["agy","claude-code","codex","pi"]`
   (check the store's order when the test runs: it sorts by name). Add a skeleton-level test, next to the Codex refusal if there is one, that a
   Worker of kind `agy` whose Worktree has an `.agents/mcp_config.json` defining `jidoka` is refused, and that one without it starts `agy`
   with the config file written at the path in `--add-dir` and removed again when the Worker ends (`revoke`).
4. `crates/factory-cli/tests/layers.rs` (next to the Codex case, line ~104): a Role configured `kind = "agy"` resolves to `AgentKind::Agy`;
   `ui/config.rs`'s refusal message lists `agy` (assert on the existing test's text if there is one).

`just ci check`, `just ci test 'package(jidoka-domain) | package(jidoka-outpost-cli) | package(jidoka-factory-cli)'` while working, `just ci gate`
before done. The gate's coverage floor (90% per function) applies to the new functions, so the tests above must reach every branch of
`agy_config_files`/the defines check, including the unreadable and the non-JSON file.

## What I am unsure of

1. **The MCP injection is the least certain part.** Documented: the file names and keys (`serverUrl`, `headers`). Not documented: that `--add-dir`
   makes the CLI read `<dir>/.agents/mcp_config.json` (the docs say `.agents/` is scanned "in your workspace folder and each parent folder up to the
   repository root", which an added folder may or may not be). **Fallback if the hands-on check says no:** write the file into the Worktree's
   `.agents/mcp_config.json` and add it to the clone's `info/exclude` (a git worktree shares it), keeping the same refusal. That puts a bearer file
   inside the Worktree, so prefer the first and decide with the owner. If neither can be verified, the developer should `ask` rather than ship an
   endpoint the Agent may never see: our endpoint receiving no `initialize` is the signal (as in `agent-mcp-additive-injection.md`).
2. **Nobody on this machine can run `agy`** (not installed, and it needs a Google sign-in), so every "unverified" above is unverified by the developer
   too. The owner has to run the hands-on checks, which the research note lists: (a) `--add-dir` loads that dir's `mcp_config.json`; (b) `--settings`
   `trustedWorkspaces` stops the trust dialog in a new git worktree; (c) `--dangerously-skip-permissions` also covers MCP tools (docs: "unconfigured
   MCP tools default to Ask"); (d) what `-c` selects; (e) `-i` with a long prompt in the terminal driver (`hc`); (f) the bearer in the file survives
   `refresh_bearers` — it does **not**: `refresh_bearers` rewrites only the `.bearer` file, so a restarted Outpost leaves a running `agy` with a
   revoked bearer. Documented as a known gap, not built (smallest change); it needs `give_bearer` to know the kind.
3. **No status channel.** `agy` documents no OSC 7501, only OSC 9;4 progress bars (`AGY_CLI_OSC94`). The Outpost sees `worker_status` only from OSC
   7501, and `silence.rs` counts `worker_started`/`worker_status` as working, so an `agy` Worker that makes no MCP call for the silent limit
   (30 minutes by default) is reported silent. Same for any kind that does not report; say it in the research note, do not build around it (a
   custom `statusLine`/hooks route is a separate change, and `hooks.json` is itself a repository-visible file).
4. **Usage is unknown** for `agy`, with the reason, as `CONTEXT.md` says. Nothing sums Usage yet, so no code says so; the docs do.
5. **`read_only` Roles:** the docs name `--mode plan` and `permissions` rules, but `read_only` enforcement is not built for any kind; not part of this.
6. **A kind named `agy`, not `antigravity`:** the name is the program's, as `codex` and `pi` are; `claude-code` is the exception because its program
   is `claude`. If the issue wants another name, `name()` is the only place (plus the two doc comments and `CONTEXT.md`).

## Order of work

1. Domain variant + its test → `just ci test`. 2. `agent.rs` (`command`, `ADVERTISED`, builders) + tests. 3. `sync.rs` (`launch`, `revoke`) + skeleton
tests. 4. The two `.tsp` comments, `just api`, `just ci check`. 5. `CONTEXT.md`, the research note and the doc sentences. 6. `just ci gate`; take
`.jidoka/plan.md` out in the last commit; push.

## Sources

- https://antigravity.google/docs/cli/reference/ (flags, `settings.json` keys, subcommands)
- https://antigravity.google/docs/cli/headless/ (print mode, permissions, auth: "Headless mode uses your cached credentials")
- https://antigravity.google/docs/cli/mcp/ (MCP config locations and keys, `serverUrl`, `headers`, no helper, no merge rules)
- https://antigravity.google/docs/customization-discovery/ (`.agents/` discovery, no relocation of `~/.gemini`)
