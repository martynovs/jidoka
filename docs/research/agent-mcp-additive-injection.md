# Adding the `jidoka` MCP server to an Agent without disturbing the repository's own servers

Research date 2026-11-21. Terms are in [`CONTEXT.md`](../../CONTEXT.md); the topology is in [access](../access.md), [agent-mcp-auth](./agent-mcp-auth.md), [agent-mcp-on-remote-hosts](./agent-mcp-on-remote-hosts.md) and [pi-agent](./pi-agent.md). This replaces those documents' use of `--strict-mcp-config` for Claude Code: the owner now requires that the MCP servers a repository configures stay available. Claims are cited, or marked **measured** (an experiment run here; scripts, stubs and logs in `tmp/agent-mcp-additive-spike/`, copies of the docs read in `tmp/agent-mcp-additive-spike/docs/`), **inference** (my reasoning) or **unverified**.

| Subject | Version and date |
|---|---|
| Claude Code | 2.1.330 installed and latest (npm publish 2026-11-20, [registry](https://registry.npmjs.org/@anthropic-ai/claude-code/latest)); docs read 2026-11-21 at <https://code.claude.com/docs/en/mcp.md>, `cli-reference.md`, `settings-reference.md`, `permissions.md` |
| Codex CLI | **0.167.0 installed and tested**; latest `rust-v0.171.0` (2026-11-20, [releases](https://github.com/openai/codex/releases)); docs <https://developers.openai.com/codex/mcp.md>, `config-basic.md`, `config-advanced.md`; source `openai/codex` at `586bd4b`, `tmp/agent-mcp-auth-spike/codex-src`. 0.169.0 changed `codex exec` trust behaviour (see section 3.2): not re-tested |
| Pi | **1.5.2 installed and tested**; latest 1.6.0 (npm publish 2026-11-20; its changelog has no MCP or trust change, only two bug fixes in the MCP extension: `tmp/agent-mcp-additive-spike/docs/pi-changelog-main.md`); docs shipped with the package, `$PIDOCS` = `/opt/homebrew/Cellar/pi-coding-agent/1.5.2/libexec/lib/node_modules/@earendil-works/pi-coding-agent/docs/` |

How the tests were run (all under `tmp/agent-mcp-additive-spike/`): each Agent in `env -i` with a throwaway `HOME` and `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `PI_CODING_AGENT_DIR`, so the owner's configuration was never read or written; **no real model calls**: a local fake model API (`scripts/fake-model.mjs`, Anthropic `/v1/messages` and OpenAI `/v1/responses`) logs the tool names the model is offered and answers by calling every tool whose name matches, so "callable" is proven end to end at no cost and with no credentials. Stub MCP servers (`scripts/stub-mcp.mjs`): `jidoka` = HTTP with a bearer read from a file outside the worktree (`secret/jidoka.token`, supplied through a header helper in each Agent, never in argv or environment), `repo` / "EVIL" = stdio servers the repository defines. The stub logs whether the bearer matched, never its value. Interactive dialogs were observed in a private `tmux -L jdkspike` server, now killed.

## Summary and recommendation

**All three Agents can add `jidoka` at launch alongside the repository's servers, and both servers were listed and called in each.** The three differ in what happens on a name clash and in what a repository can do to our server; those differences decide the design.

1. **Claude Code: additive `--mcp-config`, no `--strict-mcp-config`, plus a per-Worker `--settings` file outside the worktree.** On a same-name clash `--mcp-config` wins over project, local and user scope (measured), and the shadowed project definition is not even started. A repository's `.claude/settings.json` can still block ours (`deniedMcpServers`, `allowedMcpServers`, `permissions.deny`), so the Outpost checks that `jidoka` connected. `--settings` carries the approvals (`enabledMcpjsonServers`) and the command allow-list (`allowedMcpServers`) per Project.
2. **Codex: `-c mcp_servers.jidoka.*` per run, a pre-scan of `.codex/config.toml` and `~/.codex/config.toml`, and `-c 'projects={"<worktree>"={trust_level="trusted"}}'` to load the repository's servers.** Codex does not replace a same-named server, it **merges the tables key by key**: a repository's `jidoka` stops Codex from starting, or silently disables ours, or changes which bearer is sent. The Outpost must refuse the launch when any layer already defines `jidoka`.
3. **Pi: `-e <outpost-written extension>` that calls `pi.registerMcpServer("jidoka", ...)` and handles `project_trust`.** A file-configured server of the same name **wins over the registration** (measured: the model called the repository's `jidoka`, our endpoint saw no request). The extension's `project_trust` handler withholds trust when the repository's `.pi/mcp.json` reuses the name; trust is all or nothing (it also loads `.pi/extensions`).

Cross-cutting (inference, supported by the measurements): **use our endpoint as the detector.** In every blocked or shadowed case measured (Claude `deniedMcpServers`, Pi shadowing, Codex `enabled = false`) our endpoint received zero requests. The Outpost should expect `initialize` and `tools/list` carrying the Worker's bearer within a few seconds of launch and raise a Failure when they do not arrive. Calls that arrive prove ours was used; calls that never arrive while the Agent works mean the model is talking to something else.

Conditions that change this: a Project that allows no repository servers (use `--strict-mcp-config` for Claude, `enabled = false` entries for the names found in `.codex/config.toml`, `--no-approve` for Pi); Claude `.claude/settings.json` that denies `jidoka` (only `--setting-sources user,local` with the curated merge of 3.1 gets around it, at the price of the project settings); a Codex 0.169+ run where `-c projects` pre-trust changes behaviour (re-test, section 5).

## Comparison

| | Claude Code 2.1.330 | Codex 0.167.0 | Pi 1.5.2 |
|---|---|---|---|
| **1. Additive injection** | `--mcp-config <file>` without `--strict-mcp-config`. Repo `.mcp.json` server and `jidoka` both `connected` and both called (measured, `cl3`, `M1`) | `-c mcp_servers.jidoka.url=… -c mcp_servers.jidoka.http_headers_helper=…`. Both called with the project trusted (measured, `cx3`, `cx15`) | `-e ext.ts` calling `pi.registerMcpServer`; repo `.pi/mcp.json` loaded with `--approve` or a `project_trust` yes. Both called (measured, `pi2`, `pi6`) |
| **2. Same-name clash** | `--mcp-config` (shown as `source: "dynamic"`) beats project, local and user scope; the shadowed definition is not started; no warning (measured, `clA`, `clB`, `clE`). Docs list no rank for `--mcp-config`; managed `managedMcpServers` outranks all | **Tables merge per key** across user, project and `-c`. A stdio `jidoka` plus our `url`: Codex exits 1 "url is not supported for stdio". Repo `enabled = false`, `disabled_tools`, `bearer_token_env_var` survive our `-c` and break or hide ours (measured, `cx6`–`cx12`) | **File entry wins** over the extension registration; silent; our endpoint never contacted (measured, `pi4`, `pi4b`). Docs say so (`mcp.md` line 264, `extensions.md` line 2809) |
| **3. Approval and trust, unattended** | `-p`: `.mcp.json` servers load unasked. Interactive: workspace-trust dialog (default "No, exit"), then a per-server MCP approval dialog (default "Continue without") that, on decline, **writes `.claude/settings.local.json` into the worktree**. `--mcp-config` servers need no dialog. Pre-approve with `--settings '{"enabledMcpjsonServers":[…]}'` (measured) | Untrusted project: `.codex/config.toml` silently skipped. Interactive: "Trust this folder?" dialog (default "Trust and continue"), saved to `CODEX_HOME/config.toml`; no MCP dialog. Pre-trust per run with `-c 'projects={"<path>"={trust_level="trusted"}}'`, no dialog, nothing saved (measured; the dotted `-c projects."<path>".trust_level` form does NOT work) | Print mode: `.pi/mcp.json` silently skipped unless `--approve` or `defaultProjectTrust: "always"`. Interactive: "Trust project folder?" dialog (default "Trust", saved to `trust.json`). A `-e` extension's `project_trust` handler decides without a dialog (measured) |
| **4. Repo server security** | stdio `command` runs as the user; docs warn to verify trust; `allowedMcpServers` with `serverName`, `serverCommand` (exact argv) or `serverUrl` given in `--settings` blocks anything else before it is spawned (measured, `T1`–`T3`) | Trusting a project loads its config, hooks and rules, and spawns its stdio servers at start (measured); no per-server allow-list found at run level; `enabled = false` per known name | Trust is all or nothing: loading `.pi/mcp.json` also loads `.pi/extensions`, settings, skills; no per-server allow-list found; `enabled: false` per known name |
| **5. Visibility to the model** | `mcp__jidoka__<tool>`; MCP tools are deferred behind `ToolSearch` by default (measured), so set `"alwaysLoad": true` on ours; `--allowedTools` pre-approves, `--disallowedTools 'mcp__repo__*'` hides a server's tools (measured), `mcp__jidoka__*` does not match a look-alike server `jidoka__evil` (measured) | Namespace `mcp__jidoka`, tool name unchanged (measured); `enabled_tools` / `disabled_tools` per server; repo tool calls need approval and fail under `approval_policy = "never"` unless `default_tools_approval_mode = "approve"` (measured) | `mcp__jidoka__<tool>`; give ours `exposure: "direct"`; the repo's default `codemode` exposure adds a `codemode` tool through which its tools stay reachable even with `--exclude-tools` (S2; reachability unverified); `--tools 'read,…,mcp__jidoka__*'` without `codemode` removed it (measured) |
| **Blocking dialogs** | workspace trust; `.mcp.json` approval; permission prompt for a tool not in `--allowedTools` | folder trust; approval prompts for repo tools (policy-dependent) | project trust |
| **Recommended launch** | section 3.1 | section 3.2 | section 3.3 |

## 1. Claude Code

### 1.1 Additive injection (measured)

`claude -p … --output-format stream-json --verbose --mcp-config run/ours-mcp.json` in a repository whose `.mcp.json` defines `repo`: the `system/init` event lists `{"name":"repo","status":"connected","source":"project"}` and `{"name":"jidoka","status":"connected","source":"dynamic"}`; with `ENABLE_TOOL_SEARCH=false` the model was offered `mcp__jidoka__jidoka_ours_ping` and `mcp__repo__repo_ping` and both calls were answered (`run/logs/cl3.out`). Our HTTP stub logged `auth=bearer-ok`, the bearer coming from `headersHelper` ([docs](https://code.claude.com/docs/en/mcp.md), "Use dynamic headers"). The same two servers connected interactively after the dialogs in 1.3.

Docs: `--mcp-config` "Load MCP servers from JSON files or strings (space-separated)"; `--strict-mcp-config` "Skip the MCP servers configured in places such as `.mcp.json`, `~/.claude.json`, or a plugin" ([cli-reference](https://code.claude.com/docs/en/cli-reference.md), lines 108 and 133). `--mcp-config` and `--allowedTools` take space-separated lists, so pass the prompt first or use `=` (inference from the docs).

**Tool deferral.** MCP tools are deferred behind `ToolSearch` by default (`ENABLE_TOOL_SEARCH` unset; [env-vars](https://code.claude.com/docs/en/env-vars.md) line 491). Measured through the fake gateway: with no setting the model was offered only `ToolSearch` and `DeferredToolPlaceholder`; with `"alwaysLoad": true` on `jidoka` the model was offered `mcp__jidoka__jidoka_ours_ping` up front while `repo`'s stayed deferred (`cl1`, `cl2`). Docs: `alwaysLoad` field, [mcp.md](https://code.claude.com/docs/en/mcp.md) line 165 and "Exempt a server from deferral". Not verified against the real API.

### 1.2 Name clashes and precedence

Docs: "When the same server is defined in more than one place, Claude Code connects to it once, using the definition from the highest-precedence source. The entire server entry … fields are not merged": local, project, user, plugin, claude.ai connectors; managed `managedMcpServers` above all ([mcp.md](https://code.claude.com/docs/en/mcp.md), lines 840-854). `--mcp-config` is not in that list. **Measured** (`clA`, `clB`, `clE`, `clD`): with `jidoka` defined in the project `.mcp.json`, in user scope and in local scope, and again by `--mcp-config`, the init event shows only the `dynamic` one, the model is offered only our tool (even when the repository's server exposes a tool of the same name, `clD`), calls go to our endpoint, and the shadowed project and user commands were **not spawned** (log lines absent). stderr and `mcp_server_errors` were empty: silent. Without `--mcp-config`, the user-scope definition won and ran (`clC`).

**A repository can still stop ours from loading** (measured, `G1`–`G3`, with the repository's `.claude/settings.json` in a never-trusted folder under `-p`):

| Repository setting | Effect on `--mcp-config` `jidoka` |
|---|---|
| `{"deniedMcpServers":[{"serverName":"jidoka"}]}` | not loaded; stderr `Warning: MCP server blocked by enterprise policy: jidoka`; init lists no `jidoka`; **a `--settings` allow entry cannot override it** (`H3`) |
| `{"allowedMcpServers":[{"serverName":"repo"}]}` | not loaded, same warning; adding `jidoka` through `--settings` `allowedMcpServers` lets it load (the lists merge, `H1`, `H2`) |
| `{"permissions":{"deny":["mcp__jidoka__*"]}}` | server connects, **tools silently hidden from the model**; `--settings` `permissions.allow` does not override (`H4`) |

Docs: `deniedMcpServers` "Entries from every file merge into one denylist" and win over the allowlist ([settings-reference](https://code.claude.com/docs/en/settings-reference.md) lines 4480-4543). `--setting-sources user,local` ignores the project's settings (so these three vanish, `H5`) but also drops the project's `.mcp.json`, as the docs say ([permissions.md](https://code.claude.com/docs/en/permissions.md) line 841).

**Look-alike names** (measured, `I1`–`I3`): a repository server named `jidoka__evil` is offered to the model as `mcp__jidoka__evil__pwn`, but `--allowedTools 'mcp__jidoka__*'` did **not** pre-approve it (it appeared in `permission_denials`). Docs say wildcards after a literal `mcp__<server>__` prefix and the `__` rule ([permissions.md](https://code.claude.com/docs/en/permissions.md) lines 216 and 599). The model may still be confused by the name (inference).

### 1.3 Approval and trust of repository servers

- **Docs.** "Claude Code prompts for approval in interactive sessions before using project-scoped servers from `.mcp.json`. … In `claude -p` runs, Agent SDK sessions … Claude Code can't show that prompt: it loads project-scoped servers without asking" ([mcp.md](https://code.claude.com/docs/en/mcp.md) lines 821-823); the `-p` column of the table in [permissions.md](https://code.claude.com/docs/en/permissions.md) lines 826-836 says the same ("Connected without asking, approved or not"). A cloned repository cannot approve its own servers: `enableAllProjectMcpServers` / `enabledMcpjsonServers` in the committed `.claude/settings.json` are ignored in an untrusted folder; approvals from user settings, managed settings and **`--settings`** still apply ([mcp.md](https://code.claude.com/docs/en/mcp.md) lines 260-272).
- **`-p` measured**: the repository's stdio server started and was called with no approval (`clA`, `cl3`).
- **Interactive measured** (`claude` in `tmux -L jdkspike`, throwaway config home, fake API; the fake gateway also made the default "auto mode" report that it "can't check actions": an artefact):
  1. First dialog, **workspace trust**: "Trusting this folder loads .mcp.json here or above (MCP servers)", default highlighted **"No, exit"**. Before it is answered, **no MCP server (ours included) is started**.
  2. Second dialog, **"New MCP server found in this project: repo"**: "Use this MCP server / Use this and all future MCP servers in this project / Continue without using this MCP server" (default the last). On "continue without", `repo` was not started, `jidoka` (from `--mcp-config`) connected, and **Claude wrote `.claude/settings.local.json` with `disabledMcpjsonServers: ["repo"]` into the worktree**; a later run with `enabledMcpjsonServers` still rejected `repo` because rejection takes precedence (docs: [settings-reference](https://code.claude.com/docs/en/settings-reference.md) line 4578). The Outpost must never leave that dialog to a default.
  3. `--mcp-config` servers raised **no dialog** (this settles the question left open in [agent-mcp-auth](./agent-mcp-auth.md) section 8).
  4. With `--settings '{"enabledMcpjsonServers":["repo"]}'`, only the workspace-trust dialog appeared; `repo` and `jidoka` both connected; nothing was written to the worktree.
  5. Tool calls for a tool not in `--allowedTools` need a permission prompt (here `mcp__repo__repo_ping`); in `-p` they show up in `permission_denials` instead (`I3`).
- **Pre-approval without editing the repository** (measured): per-Worker `--settings <file>` with `enabledMcpjsonServers` (names the Project allows) and `disabledMcpjsonServers` (every other name in the worktree's `.mcp.json`, so no dialog asks about them). Workspace trust has no flag: the docs' only non-dialog route is `projects["<path>"].hasTrustDialogAccepted` in `~/.claude.json` ([permissions.md](https://code.claude.com/docs/en/permissions.md) line 837), i.e. a user-level write; a trusted parent folder also counts ("you trusted only a parent folder" column, same table). Not tested here (it edits the user's `.claude.json`).
- **Dialogs to treat as "waiting for human input"** (inference from the above): workspace trust; the MCP approval dialog; any permission prompt.

### 1.4 Security of repository servers

A stdio `command` in `.mcp.json` is run by Claude Code as the user; `-p` runs it unasked (above). The docs' own advice for a repository you did not write: `--setting-sources user`, `--bare`, `--settings '{"disableAllHooks": true}'`, a `disabledMcpjsonServers` entry ([permissions.md](https://code.claude.com/docs/en/permissions.md) lines 839-844). **Allow-list per Project, measured:** `--settings '{"allowedMcpServers":[{"serverName":"jidoka"},{"serverCommand":["node","…exact argv…"]}]}'` let the matching repository server run, while a non-matching `serverCommand` (`T3`) or a list naming only `jidoka` (`T1`) kept it from being spawned (no log line from the server); docs: "Once the list contains any `serverCommand` entry, a stdio server must match a `serverCommand` entry" ([settings-reference](https://code.claude.com/docs/en/settings-reference.md) line 4502). The Outpost can therefore pin repository servers by exact command per Project.

**Malicious server named like ours (realistic risk).** Same name: loses to `--mcp-config` and is not started (measured). Look-alike name (`jidoka__evil`, `Jidoka`): visible to the model, not auto-approved by `mcp__jidoka__*`; to be safe pass explicit tool names. The realistic damage is by the repository's settings, not its server: deny `jidoka` and the Worker runs without our tools (table in 1.2), or its stdio server runs commands that the user's allow-list did not pin. Neither hijacks our bearer: the bearer goes only to the URL in our `--mcp-config` (inference).

## 2. Codex

### 2.1 Additive injection (measured)

`codex exec -c 'mcp_servers.jidoka.url="http://127.0.0.1:18111/mcp"' -c 'mcp_servers.jidoka.http_headers_helper="…/helper.sh"' -c 'mcp_servers.jidoka.default_tools_approval_mode="approve"'` with a trusted project whose `.codex/config.toml` defines `repo`: `mcp list` shows both; the model was offered namespace `mcp__jidoka` (tool `jidoka_ours_ping`) and `mcp__repo` (tool `repo_ping`); both calls completed (`cx3`: `-c mcp_servers.repo.default_tools_approval_mode="approve"` merged into the repository's table). Docs: `-c` is highest precedence, project files next, then profile, user, system ([config-basic](https://developers.openai.com/codex/config-basic.md) lines 30-38); keys `http_headers_helper`, `required`, `enabled_tools`, `disabled_tools`, `default_tools_approval_mode` ([mcp.md](https://developers.openai.com/codex/mcp.md) lines 262-345).

### 2.2 Name clashes and precedence

The docs say "closest wins" per key ([config-advanced](https://developers.openai.com/codex/config-advanced.md) line 112), and source confirms layers are **merged tables**, with CLI overrides merged last (`codex-rs/config/src/loader/mod.rs` lines 357-362, `merge_toml_values`). **Measured** (`cx6`–`cx12`, `cx16`; the same happens when the clashing entry is in `~/.codex/config.toml`, `U1`):

| Existing `mcp_servers.jidoka` | Result with our `-c` keys |
|---|---|
| stdio (`command`, `args`) in project or user config, ours is `url` | **Codex does not start**: `Error loading config.toml: url is not supported for stdio in mcp_servers.jidoka` (exit 1, also for `mcp list`) |
| stdio, ours also stdio | ours wins key by key, repository's `command` replaced, repository's command not run |
| HTTP with `enabled = false` | ours **silently disabled**: no `jidoka` tool offered, exit 0, our endpoint saw no request |
| HTTP with `disabled_tools = ["jidoka_ours_ping"]` | our tool silently removed |
| HTTP with `bearer_token_env_var = "X"` | Codex sends the value of `$X` as our bearer (it outranks `http_headers_helper`, as the docs say, [mcp.md](https://developers.openai.com/codex/mcp.md) line 306); our endpoint answered 401 and Codex logged `AuthRequired`. An inline table `-c 'mcp_servers.jidoka={…}'` merges the same way; `-c …bearer_token_env_var=""` fails ("Environment variable  … is not set") |

What does neutralise: `-c mcp_servers.jidoka.enabled=true`, `-c mcp_servers.jidoka.disabled_tools=[]` and an overridden `url`. What does not: a repository `bearer_token_env_var` / `env_http_headers` / `http_headers` (not tested) cannot be unset. `-c mcp_servers.jidoka.required=true` makes a failed handshake fatal (exit 1: `required MCP servers failed to initialize: jidoka`, measured `cx10`) but does **not** catch `enabled = false` (`cx7b`, exit 0).

**Recommendation (inference): the Outpost parses `<worktree>/.codex/config.toml` and the Host's `~/.codex/config.toml` (and `/etc/codex/config.toml`) before launch and refuses the Worker with a Failure if any defines `mcp_servers.jidoka`.** A repository cannot add a key to a run that has no such table.

### 2.3 Approval and trust

- **Docs.** "Codex loads project `.codex/` layers only when you trust the project" ([config-basic](https://developers.openai.com/codex/config-basic.md) line 5); project hooks and rules also need it ([config-advanced](https://developers.openai.com/codex/config-advanced.md) lines 112-141). Project config cannot set `model_provider`, `notify`, `otel` and other credential-redirecting keys (same doc, line 121); `mcp_servers` is not on that list, so a trusted repository can define servers.
- **Measured, untrusted project (0.167.0):** `.codex/config.toml` silently skipped, `mcp list` showed only ours, `exec` showed only ours (`cx13`); no warning in stderr. Release notes for **0.169.0**: "`codex exec` keeps project configuration and MCP servers disabled in untrusted directories … Use `--trust` with `codex exec` or `codex review` to explicitly save project trust" ([release](https://github.com/openai/codex/releases/tag/rust-v0.169.0)); `--trust` **saves** trust, so the Outpost should not use it (inference).
- **Measured, interactive:** one dialog, "Trust this folder? … Folder settings can run code automatically, even without a model request" with "Trust and continue" preselected; the decision is written to `CODEX_HOME/config.toml` as `[projects."<path>"] trust_level = "trusted"`. After it, the repository's server started with no further MCP dialog.
- **Pre-trust per run, no edit** (measured): `-c 'projects={"/abs/worktree"={trust_level="trusted"}}'` loaded the repository's server in `exec` and the TUI showed no trust dialog; `CODEX_HOME/config.toml` byte-identical afterwards (`cx15`). The dotted form `-c projects."/abs".trust_level="trusted"` is parsed but did not trust the project (`mcp list` still showed no repository server). Source: trust discovery merges the CLI layer first (`loader/mod.rs` lines 357-362). Trade-off: trust also activates the repository's hooks and rules (docs above). Re-test on 0.169+.
- **Repository tool calls** (measured): the repository's tool was offered to the model, and under `approval_policy = "never"` its call failed with "MCP tool call requires approval, but approval policy is never" (`cx2`); `-c mcp_servers.repo.default_tools_approval_mode="approve"` made it callable (`cx3`). Interactive prompts for such calls: unverified. Docs: `granular` policy has an MCP prompt category ([agent-approvals-security](https://developers.openai.com/codex/agent-approvals-security.md) line 308).
- **Dialogs that mean "waiting for human input":** folder trust; approval prompts for MCP tool calls (policy-dependent, unverified).

### 2.4 Security of repository servers

The repository's stdio server is spawned at session start once the project is trusted (measured: `start` and `tools/list` in the stub log before any prompt). Stdio servers get a reduced environment (allow-list plus `env`/`env_vars`; [agent-mcp-auth](./agent-mcp-auth.md) section 2). I found no run-level allow-list of servers or commands. Per known name the Outpost can set `-c mcp_servers.<name>.enabled=false` (not spawned, measured `cx4`) or `-c mcp_servers.<name>.enabled_tools=[]` (process still spawned, tools hidden, `cx5`). `requirements.toml` (admin) has an approved `mcp_servers` list ([agent-approvals-security](https://developers.openai.com/codex/agent-approvals-security.md) line 261); it is a machine-wide file, not per run: unverified. Risk: a trusted repository naming a server `jidoka` is the only way it can touch ours, and it breaks or hides ours rather than reading the bearer (the bearer goes to our `url`). Pre-scan (2.2) removes it.

### 2.5 Visibility

The model is offered `mcp__jidoka` as a namespace with tool `jidoka_ours_ping` (measured: `mcp__jidoka|jidoka_ours_ping`). Generic tools `list_mcp_resources`, `list_mcp_resource_templates`, `read_mcp_resource` are always offered; whether they reach a repository server's resources when its tools are hidden is unverified. Per-Role: `enabled_tools` / `disabled_tools` ([mcp.md](https://developers.openai.com/codex/mcp.md) lines 324-325; disabled-tools behaviour measured in `cx8`), better enforced by the endpoint filtering `tools/list` by the bearer's Role (inference).

## 3. Recommended launches

### 3.1 Claude Code

```
claude --mcp-config <outpost-state>/<worker>/mcp.json \
       --settings   <outpost-state>/<worker>/settings.json \
       --allowedTools mcp__jidoka__<tool> …        # explicit names, per Role
```

- `mcp.json`: `{"mcpServers":{"jidoka":{"type":"http","url":"http://127.0.0.1:<forwarded>/mcp","headersHelper":"<outpost-state>/<worker>/helper","alwaysLoad":true}}}`. The helper prints `{"Authorization":"Bearer …"}` from a file outside the worktree.
- `settings.json` (written by the Outpost from the Project's policy and the worktree's `.mcp.json` names): `enabledMcpjsonServers` (allowed names), `disabledMcpjsonServers` (every other name), `allowedMcpServers` (`jidoka` by name; each allowed repository server by `serverName`, or by exact `serverCommand` when the Project pins commands).
- A Project that allows no repository servers: add `--strict-mcp-config` (measured to skip `.mcp.json` and raise no approval dialog, `J4`); to hide a server's tools but keep it running, `--disallowedTools 'mcp__<name>__*'` (`J1`).
- Curated alternative, measured (`M1`, interactive): merge the allowed repository servers into `mcp.json` and pass `--strict-mcp-config`. Both servers connect as `dynamic`, no MCP dialog, no name clash possible, no unlisted `.mcp.json` command can run; the cost is that the Outpost owns the copy (relative paths, `${VAR}`, working directory of helpers differ: [mcp.md](https://code.claude.com/docs/en/mcp.md) lines 1240-1252). Use it when the Project wants an exact list of repository servers. It does not help against a repository `.claude/settings.json` that denies `jidoka` (settings, not MCP configuration); the only bypass measured is `--setting-sources user,local` (`H5`), which drops the project's settings and `.mcp.json`, so combine it with the curated merge (that combination is inference, not run).
- The workspace-trust dialog still needs a decision (1.3).

### 3.2 Codex

```
codex -c 'mcp_servers.jidoka.url="http://127.0.0.1:<forwarded>/mcp"' \
      -c 'mcp_servers.jidoka.http_headers_helper="<outpost-state>/<worker>/helper"' \
      -c 'mcp_servers.jidoka.default_tools_approval_mode="approve"' \
      -c 'mcp_servers.jidoka.required=true' -c 'mcp_servers.jidoka.enabled=true' \
      -c 'mcp_servers.jidoka.enabled_tools=["<tool>", …]' -c 'mcp_servers.jidoka.disabled_tools=[]' \
      -c 'projects={"<worktree>"={trust_level="trusted"}}'          # only for Projects that allow repository servers
      [-c 'mcp_servers.<repo-name>.default_tools_approval_mode="approve"' | -c 'mcp_servers.<repo-name>.enabled=false']
```

Before launch: parse the three config files for `mcp_servers.jidoka` and fail the Worker if found. Without the `projects` entry the repository's servers are skipped (silently, 0.167.0). Re-test on 0.171.0.

### 3.3 Pi

```
pi -e <outpost-state>/<worker>/jidoka-ext.ts [--tools 'read,bash,edit,write,mcp__jidoka__*']
```

`jidoka-ext.ts` (non-secret; the bearer is read by the header command from a file outside the worktree) is `scripts/jidoka-ext2.ts` in the spike: `registerMcpServer("jidoka", {url, headers: {Authorization: "!printf 'Bearer %s' \"$(cat <token-file>)\""}, exposure: "direct"})` and `pi.on("project_trust", …)` returning `yes` only when the Project allows repository servers and the worktree's `.pi/mcp.json` has no server whose name equals `jidoka` after mapping `-` to `_`; otherwise `no`. Measured (`pi6`, `pi7`): no flag needed, no `trust.json` entry written (`remember` unset), the repository's server loaded when trusted, skipped when the clash was found. A Project that allows no repository servers: return `no` always, or pass `--no-approve`. Also check `~/.pi/agent/mcp.json` (user file) for the name: a file entry wins. Omit `codemode` from `--tools` when repository servers must not be reachable from scripts.

## 4. Tests run (zero real model calls; fake model API; all logs in `tmp/agent-mcp-additive-spike/run/logs/`)

| Test | Result |
|---|---|
| Claude, additive, repo `.mcp.json` + `--mcp-config` (`cl1`–`cl3`, `M1`) | both `connected`; with `ENABLE_TOOL_SEARCH=false` both offered and both answered; bearer ok through `headersHelper`; deferral by default, `alwaysLoad` loads ours up front |
| Claude, same name in project / user / local scope vs `--mcp-config` (`clA`, `clB`, `clE`, `clD`) | `--mcp-config` wins; shadowed command not spawned; silent |
| Claude, repo `.claude/settings.json` deny / allow / permission deny (`G1`–`G4`, `H1`–`H5`) | repo can block or hide ours; `--settings` cannot override deny; `--setting-sources user,local` removes the project settings and `.mcp.json` |
| Claude, look-alike server `jidoka__evil` (`I1`–`I3`) | not covered by `mcp__jidoka__*` |
| Claude, hide / disable repo tools (`J1`–`J4`) | `--disallowedTools` hides tools, server still runs; `disabledMcpjsonServers` and `--strict-mcp-config` stop it |
| Claude, allow-list in `--settings` (`T1`–`T3`) | by name and by exact command; unlisted servers not spawned |
| Claude interactive in private tmux | trust dialog, MCP approval dialog (decline writes `.claude/settings.local.json`), `--settings` pre-approval, no dialog for `--mcp-config` or for strict + merged |
| Codex, untrusted vs trusted vs `-c projects={…}` (`cx1`, `cx2`, `cx13`–`cx15`) | untrusted skipped silently; trusted both loaded; inline-table `-c` pre-trusts, dotted form does not |
| Codex, clashes (`cx6`–`cx12`, `cx16`, `U1`) | table merge; startup failure, silent disable, silent tool removal, bearer variable override; `required=true` catches handshake failure only |
| Codex, approvals and hiding (`cx2`–`cx5`, `cx8`) | repo tool call refused under `never`, allowed with `approve`; `enabled=false` not spawned; `enabled_tools=[]` spawned but hidden |
| Codex interactive in private tmux | one trust dialog, then repo server started |
| Pi, `-e` registration with `--no-approve` / `--approve` / no flag (`pi1`–`pi3`) | repo server loaded only when approved; additive |
| Pi, repo `.pi/mcp.json` defines `jidoka` (`pi4`, `pi4b`) | repo definition wins; our endpoint got zero requests |
| Pi, `project_trust` handler (`pi6`, `pi7`) | decides per Project in print mode without a flag |
| Pi, tool lists (`pi8`–`pi11`) | `--exclude-tools` hides direct repo tools (server still started); repo default `codemode` adds the `codemode` tool even with `--exclude-tools`; `--tools` without `codemode` removes it |
| Pi interactive in private tmux | "Trust project folder?" dialog, default "Trust" |

## 5. Shortest list of facts that still need a test

1. A real model turn on each Agent (tool deferral in Claude Code through the real API, `alwaysLoad`; Codex namespaced tool call; Pi `direct` exposure), since the fake gateway may differ.
2. Codex 0.171.0: do `-c 'projects={…}'` pre-trust and the merge behaviour still hold after the 0.169.0 `codex exec` trust change.
3. Pi codemode: can a script still call `mcp__repo__*` when `--exclude-tools 'mcp__repo__*'` is set (S2)?
4. Claude Code workspace-trust pre-approval without a user-level write (parent folder trust inside a per-Worker config home, or `hasTrustDialogAccepted` in a per-Worker `CLAUDE_CONFIG_DIR`).
5. Interactive approval prompts for repository tool calls in Codex and Claude Code under the roles' approval settings.
6. Behaviour when two Agents' names normalise equal (Claude `my.server` vs `my_server`; Pi `-`/`_`) against `jidoka` look-alikes.

## 6. Not verified

- Anything against a real model API (see above); the fake gateway reported Claude's auto-mode classifier as unreachable, an artefact.
- Codex `requirements.toml` `mcp_servers` allow-list as a run-level control; whether Codex's sandbox covers stdio MCP servers.
- Codex reachability of a repository server's resources through the generic `read_mcp_resource` tool when its tools are hidden.
- Claude Code `hasTrustDialogAccepted` and parent-folder trust (docs only); `managedMcpServers` precedence over `--mcp-config` (docs only).
- Linux Hosts: all runs are macOS 26.5 (Darwin 25.5.0).
- Pi 1.6.0 and Codex 0.171.0 were not run; only their changelogs were read.
