# How a coding Agent authenticates to the Factory's MCP endpoint

Research date 2026-11-21. Terms are in [`CONTEXT.md`](../../CONTEXT.md); the topology is in [access](../access.md), [ADR 0005](../adr/0005-iroh-and-irpc-carry-the-outpost-link.md) and [ADR 0009](../adr/0009-commands-are-recorded-and-claimed-before-any-effect.md). Claims are cited or marked **measured** (an experiment run here, logs in `tmp/agent-mcp-auth-spike/`), **inference** (my reasoning) or **unverified**.

| Subject | Version and date |
|---|---|
| MCP specification | latest `2026-07-28` (GitHub release 2026-07-28; RC 2026-05-29); earlier `2025-11-25`, `2025-06-18`, `2025-03-26`, `2024-11-05` ([releases](https://github.com/modelcontextprotocol/modelcontextprotocol/releases)) |
| Claude Code | 2.1.330, published to npm 2026-11-20, also the version run here ([registry](https://registry.npmjs.org/@anthropic-ai/claude-code/latest)); docs read 2026-11-21 at <https://code.claude.com/docs/en/mcp.md> |
| Codex CLI | 0.167.0 installed here; latest release `rust-v0.171.0`, 2026-11-20 ([releases](https://github.com/openai/codex/releases)); docs read 2026-11-21 at <https://developers.openai.com/codex/mcp.md>; source `openai/codex` main at `586bd4b` (2026-11-21), cloned to `tmp/agent-mcp-auth-spike/codex-src` |
| RFCs | 9449 DPoP (Sept 2023), 8705 mTLS-bound tokens (Feb 2020), 9700 OAuth Security BCP (Jan 2025), 8707 Resource Indicators (Feb 2020), 7800 PoP key semantics (Apr 2016), 8693 Token Exchange (Jan 2020), 9068 JWT access tokens (Oct 2021) |
| Host used for measurements | macOS 26.5.2 (Darwin 25.5.0), SIP enabled |

## Summary

**Recommendation (inference): option (c) with the credential held by the Outpost, which is option (b) realised through (c).** The Agent's MCP configuration names only a stdio command, `outpost mcp-bridge`, that holds no secret and copies newline-delimited JSON-RPC to a per-Worker unix socket. The Outpost's proxy accepts a connection only from a process in that Worker's process tree (peer credentials plus ancestry), keeps the Worker's token in its own memory, and attaches it, with `worker_id`, `gen` and the claim id, to every call it sends over the link; the Factory checks the token, the current `gen` and the Role's tools, and records every refusal.

Why:

1. **Off-host theft is already worthless.** The Factory has no endpoint for Outposts, so a token copied off the Host reaches nothing ([ADR 0005](../adr/0005-iroh-and-irpc-carry-the-outpost-link.md)). The credible attackers are the Agent itself and *another Worker's Agent on the same Host as the same OS user* (lateral movement: a developer Agent marking a reviewer's Step "approved").
2. **Same user means nothing readable by the Agent is secret from another Agent.** An environment variable, a file, argv and a loopback port are all open to a same-user process (section 3). Only a credential that never leaves the Outpost's memory, behind a socket that checks who connects, resists a second Agent.
3. **Both Agents can do it today with no file in the worktree.** Claude Code takes `--mcp-config` (file or JSON string) with `--strict-mcp-config`; Codex takes `-c mcp_servers.<id>.command=...` per run. I ran both against a stub stdio server (section 2). Neither supports a unix-socket HTTP transport, so a bridge is needed.

Conditions that change it: an Agent that supports only HTTP (use a loopback listener with a short-lived bearer from a header helper, 5a-3); a driver that cannot tell the Outpost which processes belong to a Worker (ancestry then needs a launch shim; if that fails too, fall back to 5a-3 and accept same-user lateral movement); Agents run under a separate OS user or container (then a plain per-Worker token over the socket is enough); a third-party Agent that can only do OAuth (option d, but only against a local authorization server the Outpost runs).

## Comparison of the four options (inference)

Threats: **exfil** = the Agent (or a prompt injection in it) reads its credential and sends it away; **lateral** = another Worker's Agent on the same Host as the same user; **stale** = a superseded Worker.

| | (a) Factory token in the Agent's MCP configuration | (b) per-Worker unix-socket proxy injecting the credential | (c) stdio `outpost mcp` started by the Agent | (d) full MCP OAuth flow |
|---|---|---|---|---|
| Can the Agent exfiltrate a Factory credential? | Yes in every placement (env, file, argv, or at best process memory with a helper). Harmless off-host, but a copy is usable on-host. | No: it never holds one. It can use its own socket, which is its own Worker's authority. | No if the bridge is a dumb pipe (recommended). If the bridge holds the token (env/fd/file) it is as (a). | Yes: tokens sit in the Agent's credential store (keychain or file), shared by every run of that user. |
| Second local process (lateral) | Reads the token from env/file/argv (3), calls as that Worker. Loopback port has no peer identity. | Cannot connect: socket checks peer uid plus ancestry (3). Same-user code that is not in the tree is refused. | Same as (b) when the bridge talks to (b)'s socket. | Reads the shared store; one Worker's token serves all. |
| Superseded Worker | Factory refuses (token bound to `gen`, ADR 0009); a copy used elsewhere on the Host is checked only there. | Factory refuses, and the Outpost closes the socket when it learns of the supersession. | Same as (b); also the bridge exits when the socket closes. | Factory refuses on `gen`; refresh tokens must be revoked too. |
| Rotation on restart | New token into new env/file: restart the Agent anyway. | Outpost swaps the token in memory; the Agent is untouched. | Same as (b); the bridge is stateless and restartable. | New login per Worker; no automation without a local authorization server. |
| Agent support today | Claude Code and Codex, native HTTP. | **Neither**: no unix-socket HTTP (measured, Claude Code; Codex config has only `stdio` and `streamable_http`). Needs (c). | Claude Code and Codex, native stdio. | Browser consent flow in both (`/mcp`, `codex mcp login`); no documented client-credentials grant. |
| Test | Scan env, argv, files for a canary token (will fail by design). | Fake processes inside and outside the tree; assert refusal and a recorded Event. | Run real Claude Code and Codex against a stub Factory, as in section 2. | Needs a local authorization server to test; heavy. |

## 1. What the MCP specification says

- **Authorization is optional, and defined only for HTTP.** "Authorization is **OPTIONAL** for MCP implementations. When supported: Implementations using an HTTP-based transport **SHOULD** conform to this specification. Implementations using an STDIO transport **SHOULD NOT** follow this specification, and instead retrieve credentials from the environment. Implementations using alternative transports **MUST** follow established security best practices for their protocol." Same wording in `2025-11-25` and `2026-07-28` ([2026-07-28 authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization); source `docs/specification/2026-07-28/basic/authorization/index.mdx`; [2025-11-25](https://modelcontextprotocol.io/specification/2025-11-25/basic/authorization)). The `index` page adds that "clients and servers **MAY** negotiate their own custom authentication and authorization strategies" (`2026-07-28/basic/index.mdx`, "Auth").
- **When OAuth 2.1 and protected-resource metadata apply.** Only to an HTTP server that wants spec-conformant clients: the server "**MUST** implement OAuth 2.0 Protected Resource Metadata ([RFC 9728])", must validate that tokens "were issued specifically for them as the intended audience" (RFC 8707), and "**MUST NOT** accept or transit any other tokens"; clients send `Authorization: Bearer` "in every HTTP request" and never in the query string ([authorization](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization), "Access Token Usage", "Token Handling"). Authorization servers "**SHOULD** issue short-lived access tokens" ([security considerations](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations), "Token Theft"). `2026-07-28` deprecates Dynamic Client Registration in favour of Client ID Metadata Documents ([changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog)).
- **Streamable HTTP on a local machine.** Servers "**MUST** validate the `Origin` header" (DNS rebinding), "**SHOULD** bind only to localhost", and "**SHOULD** implement proper authentication for all connections" ([streamable-http](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http), "Security & Endpoint").
- **stdio.** The client launches the server as a subprocess; newline-delimited JSON-RPC on stdin/stdout ([stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)). No credential mechanism is defined beyond "from the environment".
- **Unix sockets.** There is no standard unix-socket transport, but custom transports are allowed and "that run over a reliable bidirectional byte stream (e.g., Unix domain sockets or TCP) **SHOULD** reuse the stdio framing" ([transports overview](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports), "Custom Transports"). A bridge that copies stdio lines to a unix socket is therefore spec-shaped.
- **Local servers.** Security Best Practices: local servers "SHOULD implement measures to prevent unauthorized usage from malicious processes: use the stdio transport to limit access to just the MCP client; restrict access if using an HTTP transport, such as require an authorization token, or use unix domain sockets or other IPC mechanisms with restricted access" ([security best practices](https://modelcontextprotocol.io/docs/2026-07-28/tutorials/security/security_best_practices), "Local MCP Server Compromise"). Token passthrough ("accepts tokens ... and passes them through to the downstream API") is forbidden; the proxy here does not do that, because the token it attaches was issued by the Factory for the Factory (inference).
- **What `2026-07-28` changes that matters here.** No protocol sessions and no `Mcp-Session-Id`; no `initialize` handshake; every request carries protocol version and capabilities in `_meta`; `tools/list` "**MAY** vary by the authorization presented on the request ... since credentials are per-request input, not connection state" and results carry `cacheScope` (`private` for per-caller lists) ([changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog), [tools](https://modelcontextprotocol.io/specification/2026-07-28/server/tools), [caching](https://modelcontextprotocol.io/specification/2026-07-28/server/utilities/caching)). So per-Role tool lists keyed by the credential on each request are allowed, and a stateless bridge that restarts at will ("Unexpected Termination": the client restarts a stdio server) loses nothing.
- **Extensions.** `ext-auth` has an OAuth client-credentials extension for machine-to-machine use on HTTP transports, with `private_key_jwt` (RFC 7523) recommended ([ext-auth, 2026-07-28](https://github.com/modelcontextprotocol/ext-auth/blob/main/specification/stable/oauth-client-credentials/2026-07-28/oauth-client-credentials.mdx)). I found no client support for it in Claude Code or Codex (unverified, absence in the docs and a source search for `client_credentials` in Codex's `rmcp-client`, which only names a client-id/secret struct).

## 2. How each Agent configures an MCP server and its credential

### Claude Code 2.1.330

| Mechanism | Documented behaviour | Where the credential is visible |
|---|---|---|
| `--mcp-config <files-or-JSON-strings>` with `--strict-mcp-config` | "Load MCP servers from JSON files or strings"; strict skips `.mcp.json`, `~/.claude.json`, plugins ([CLI reference](https://code.claude.com/docs/en/cli-reference.md)). Project `.mcp.json` servers need interactive approval ([MCP](https://code.claude.com/docs/en/mcp.md), "Project scope"); `-p` runs load them unasked. Whether `--mcp-config` triggers a prompt interactively: unverified. | Nothing in the worktree. A JSON *string* puts its content in argv; a *file* outside the worktree is readable by the user. |
| `headers` (static) | Literal values in the config. | File or argv. |
| `${VAR}` expansion in `command`, `args`, `env`, `url`, `headers` | Documented for `.mcp.json`; **measured** to work in `--mcp-config` too (args and env). Credential-like names (`ANTHROPIC_*`, `AWS_*`, `NPM_TOKEN`, `HTTPS_PROXY`) read as empty in remote `url`/`headers` ([MCP](https://code.claude.com/docs/en/mcp.md), "Credential variables that read as empty"); a name of our own is fine. | The environment of the `claude` process. |
| `headersHelper` | Command run "fresh on each connection" and re-run after a 401/403; 10 s limit; output JSON headers; "Dynamic headers override any static `headers`"; for `--mcp-config` servers the helper keeps credential-like env vars (only project and plugin servers have them removed) ([MCP](https://code.claude.com/docs/en/mcp.md), "Use dynamic headers"). | The token lives only in Claude's memory and the helper's stdout; the command line holds no secret. Any same-user process can run the helper too. |
| stdio `command`/`args`/`env` | Spawned as a child of `claude` (**measured**: parent comm `claude`). The child inherits the whole environment (**measured**: 82 variables, including a canary set only in the parent) unless `CLAUDE_CODE_MCP_ALLOWLIST_ENV=1`; `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1` strips credential-named variables from stdio servers and Bash ([env vars](https://code.claude.com/docs/en/env-vars.md)). | Whatever the config puts in `env`/`args`, plus the inherited environment. |
| OAuth | `/mcp` or `claude mcp login <name>`, browser consent; tokens "stored securely" (macOS keychain, else a credentials file); `claude -p` cannot run the flow ([MCP](https://code.claude.com/docs/en/mcp.md), "Authenticate with remote MCP servers"). A configured `Authorization` header disables the OAuth fallback. | Keychain or `~/.claude/.credentials.json`, shared across runs; not per Worker. |
| Unix socket HTTP | Not documented (types: stdio, `http`, `sse`, `ws`). **Measured**: with a real listener on a unix socket, `unix://`, `http+unix://` and a `socketPath` field produced no connection. | n/a |
| Tool approval | Needs `--allowedTools 'mcp__jidoka__*'` (or a rule) to run unattended ([permissions](https://code.claude.com/docs/en/permissions.md)). | n/a |

Sandbox: off by default; when on it "covers shell commands only. Claude's file tools, MCP servers, and hooks run outside it", sandboxed commands inherit Claude's environment, read "most of the machine", and are blocked from unix sockets unless allowed (`network.allowUnixSockets` on macOS, seccomp filter on Linux/WSL2) ([sandboxing](https://code.claude.com/docs/en/sandboxing.md), [settings](https://code.claude.com/docs/en/settings-reference.md)). On Linux, `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB` also gives Bash a separate PID namespace so it cannot read host `/proc` environments (env vars doc).

### Codex 0.167.0 (docs and source as of 2026-11-21)

| Mechanism | Documented behaviour | Where the credential is visible |
|---|---|---|
| `-c key=value` / `--config` (TOML) | Highest precedence; dotted keys (`mcp_servers.x.command`). **Measured**: `codex mcp list -c ...` parses stdio and HTTP entries from `-c` alone, with `CODEX_HOME` pointing at an empty directory, and a full `codex exec` loaded a `-c`-defined stdio server and called it. | Nothing in the worktree. argv holds whatever `-c` carries. |
| `.codex/config.toml` | Loaded "only when the project is trusted"; cannot override provider/auth keys ([config](https://developers.openai.com/codex/config-advanced.md)). | A file in the worktree: avoid. |
| `bearer_token_env_var`, `env_http_headers` | HTTP only; names an environment variable of the `codex` process ([MCP](https://developers.openai.com/codex/mcp.md); `McpServerTransportConfig` in `codex-rs/config/src/mcp_types.rs`). | The `codex` process environment. |
| `http_headers`, `http_headers_helper` | Static headers; or a local command printing a JSON object, "may be visible to local process inspection; do not embed credentials" (source comment). The helper's output is cached per connection and refreshed once after a 401/403 if it changed. Explicit bearer tokens and OAuth credentials take precedence over a helper-provided `Authorization`. | Helper: memory only, as in Claude Code. |
| stdio `command`/`args`/`env`/`env_vars` | **Measured**: the child received 11 variables, not the parent's environment; source confirms an allowlist (`HOME`, `PATH`, `USER`, `LANG`, `TERM`, `TMPDIR`, `TZ`, ...) plus `env` and `env_vars` (`rmcp-client/src/utils.rs`). Parent comm `codex`. | Only what the config names. A safer default than Claude Code's. |
| OAuth | `codex mcp login`, CIMD or DCR, loopback callback; credentials in the Codex store (`mcp_oauth_credentials_store`), shared per `CODEX_HOME`. | Not per Worker. |
| Unix socket HTTP | Not in config: transports are `stdio` and `streamable_http` only (`mcp_types.rs`). | n/a |
| Tool approval | `mcp_servers.<id>.default_tools_approval_mode = "approve"` per server; `enabled_tools`/`disabled_tools` allow lists. | n/a |
| Shell environment | `shell_environment_policy.inherit` defaults to `all`, and `ignore_default_excludes` defaults to `true`, so names with `KEY`, `SECRET`, `TOKEN` are *not* removed ([config](https://developers.openai.com/codex/config-advanced.md), "Shell environment policy"; `ShellEnvironmentPolicyInherit` default in `codex-rs/protocol/src/config_types.rs`). | A token in the `codex` environment is in the Agent's shell by default. |

### What the Outpost can use to start an Agent with one specific credential

- **No file in the worktree, nothing secret in argv, nothing secret in the Agent's environment:** Claude Code `--strict-mcp-config --mcp-config '<json with a stdio bridge>'`; Codex `-c mcp_servers.jidoka.command=... -c mcp_servers.jidoka.args=[...]`. The terminal drivers can start a program from an argument list with extra environment ([terminal drivers](./terminal-drivers.md), "Open a terminal"). The JSON/`-c` text is non-secret (a binary path and a socket path).
- **Credential in the Agent's environment:** Claude `${VAR}` in `headers`; Codex `bearer_token_env_var`. Visible to `ps eww`/`/proc` and inherited by the Agent's shell unless scrubbed.
- **Credential in a file:** Claude `headers` in a `--mcp-config` file; Codex `http_headers` in `config.toml`. A file in the worktree is also at risk of being committed.
- **Credential in argv:** a JSON string for `--mcp-config` or `-c ...http_headers=...`: visible to any same-user `ps`.
- **Credential only in the Agent's memory:** `headersHelper` / `http_headers_helper`. The helper must itself prove who it is to the Outpost, which is the same ancestry check as for a bridge, so a helper only helps when the Agent must use HTTP.

## 3. Threat model on a shared host (same OS user)

The Agent (and every process its shell tool starts) runs as the same user as the Outpost and as every other Worker's Agent. [Terminal drivers](./terminal-drivers.md) say the same: "Nothing here is an isolation boundary. All four run Agents as the user."

| Placement | Another same-user process | The Agent itself | Evidence |
|---|---|---|---|
| **Environment variable** | Reads it. macOS: `ps eww -p <pid>` shows the environment. **Measured**: visible for a Python child and for an ad-hoc-signed copy of `sleep`; *not* visible for Apple's platform binary `/bin/sleep`. Our Outpost and Agent binaries are not platform binaries. Linux: `/proc/<pid>/environ` is governed by `PTRACE_MODE_READ_FSCREDS` (same uid, process dumpable); Yama `ptrace_scope` restricts `PTRACE_MODE_ATTACH` checks, not read-mode ones ([proc_pid_environ(5)](https://man7.org/linux/man-pages/man5/proc_pid_environ.5.html), [ptrace(2)](https://man7.org/linux/man-pages/man2/ptrace.2.html)). | Inherits it into its shell (Claude Code sandbox doc: environment "inherited from Claude Code"; Codex default policy above). **Measured**: from this session's own Bash tool, `ps eww -p <claude pid>` returned the parent's environment. | experiments `exp2.log`; man pages |
| **Config file** (mode 0600) | Reads it: a mode cannot separate two processes of one uid. | Reads it with its shell or file tools unless the Agent's sandbox denies the path (Claude Code's sandbox is off by default; when on, its read policy is "most of the machine" and `denyRead` is optional). In the worktree it can also be committed. | sandboxing doc |
| **argv** | Reads it with `ps`. **Measured** (`ps -o command=`). Linux `/proc/<pid>/cmdline` is world-readable under the default `hidepid=0` ([proc(5)](https://man7.org/linux/man-pages/man5/proc.5.html)). | Same. | |
| **Loopback TCP port** | Any local process, any user, can connect; the only barrier is a token. The kernel gives no peer pid or uid for TCP (inference). DNS rebinding from a browser needs the `Origin` check ([streamable-http](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/streamable-http)). | Connects. | |
| **Unix socket, pathname** | Linux: connecting "requires write permission on that socket" and the directory's permissions apply ([unix(7)](https://man7.org/linux/man-pages/man7/unix.7.html)); a same-uid process passes both, so mode 0600 in a 0700 directory excludes other *users* only. Abstract sockets ignore permissions: do not use them. The server can ask who connected: Linux `SO_PEERCRED` (pid, uid, gid at `connect`); macOS `LOCAL_PEERCRED` (uid and groups; macOS `unix(4)` man page), `LOCAL_PEERPID` and `LOCAL_PEERTOKEN` (in `<sys/un.h>`, not in the man page). **Measured on macOS 26.5.2**: uid 501, the peer pid, and an audit token with a `pidversion` (guards against pid reuse); walking `ps -o ppid` from the peer pid reached the server's own pid through an intermediate `sh`. So the Outpost can learn pid, exe path, parents and tty of the connector; it cannot learn what code runs inside it. macOS `sun_path` is 104 bytes: keep the path short. | Connects if its sandbox allows it. With Claude Code's sandbox on, shell commands are blocked from unix sockets by default; MCP clients and stdio servers are outside the sandbox. A sandboxed Agent therefore cannot reach the socket from its shell, while its own MCP bridge can. | exp1.log |
| **Inherited file descriptor** | Hidden from env and argv. Whether a same-user process can reach another's descriptors: Linux `/proc/<pid>/fd` (inference: same ptrace-read check), macOS (unverified). | Holds it, and its children inherit it unless close-on-exec. Not available to us anyway: the drivers start the Agent, so the Outpost is not its parent ([terminal drivers](./terminal-drivers.md)). | |
| **Outpost process memory** | Linux: `PTRACE_MODE_ATTACH` is needed, restricted by Yama to descendants by default (`ptrace_scope` 1, [ptrace(2)](https://man7.org/linux/man-pages/man2/ptrace.2.html)); the Outpost is not an Agent's ancestor (the driver is). macOS: reading another process's memory needs `task_for_pid` rights (unverified for an unsigned local build). | Same. | |

Consequences (inference):

- A Factory credential in any of env, file or argv is open to every other Agent on the Host. The ancestry-checked socket is the one placement a second Agent cannot use, and the in-memory token the one it cannot read.
- Process ancestry has soft spots: a background process that double-forks is re-parented and fails the check (it fails closed), and a pid is only meaningful at that instant (use the macOS audit token, or compare the Linux process start time from `/proc/<pid>/stat` immediately; `SO_PEERPIDFD` is not in man-pages 6.19, unverified).
- The Outpost's own identity is the larger asset: its iroh secret key ([ADR 0005](../adr/0005-iroh-and-irpc-carry-the-outpost-link.md); the key must be persisted for a stable endpoint id) is a file the same user can read. An Agent with an unsandboxed shell that reads it can speak as the Outpost for every Worker placed on that Outpost. Mitigations are outside this question (a sandbox `denyRead` for the Outpost's state directory, the OS keychain, a separate user); the per-Worker token does not help against it. Keep the key out of the Agent's reach, and bind each Worker to its Outpost's endpoint id so one stolen key exposes only that Outpost's Workers.

## 4. Token designs that limit a stolen credential

| Design | Protects against | Does not protect against | Needs from the client |
|---|---|---|---|
| **Short expiry and refresh** | Late use of a copied token. The MCP spec says authorization servers "SHOULD issue short-lived access tokens" ([security considerations](https://modelcontextprotocol.io/specification/2026-07-28/basic/authorization/security-considerations)). | Use during the window. | Refresh logic: Claude re-runs `headersHelper` on 401/403; Codex refreshes helper headers once. Fine for the Outpost-held token (the Outpost refreshes over the link). |
| **Binding to Worker, issue, Role, `gen`** (claims fixed at minting; Factory compares to the current Worker) | Use after supersession, use on another issue or Role, use for tools outside the Role. The Factory already records the current Worker ([ADR 0009](../adr/0009-commands-are-recorded-and-claimed-before-any-effect.md)); `gen` is a fencing token ([liveness research](./outpost-liveness-and-placement.md), 4.2). | A second Agent presenting Worker A's token while A is current. | Nothing: the Factory checks. |
| **One-time exchange of a bootstrap token for a session** (OAuth-style token exchange, [RFC 8693](https://www.rfc-editor.org/rfc/rfc8693)) | Replay of the bootstrap value; detects duplication (a second use is a signal). | Theft of the session credential. | A party that holds the bootstrap and performs the exchange: the Outpost, not the Agent. |
| **DPoP** ([RFC 9449](https://www.rfc-editor.org/rfc/rfc9449), Sept 2023) | Replay of a token without its private key, detected by `jti`/`ath` and optionally server nonces. | Code in the client's context: "If an adversary is able to run code in the client's execution context, the security of DPoP is no longer guaranteed" (11.4); pre-generated proofs unless server nonces are used (11.2). Same-user Agent code that can read the key file is that adversary. | A signing key and a proof per request. **Neither Claude Code nor Codex documents DPoP for MCP** (absent from their docs; Codex source search found nothing relevant). Only the Outpost proxy could do it. |
| **mTLS-bound tokens** ([RFC 8705](https://www.rfc-editor.org/rfc/rfc8705), Feb 2020) | Replay without the client certificate key. | Same-user theft of the key file. | A TLS client certificate; Claude Code has `CLAUDE_CODE_CLIENT_CERT/KEY` (applied to MCP sign-in requests per [network config](https://code.claude.com/docs/en/network-config.md); for MCP data requests unverified); Codex has no documented MCP client certificate. |
| **The iroh link as the sender constraint** (inference) | The link already proves the Outpost's Ed25519 endpoint id per connection ([transport research](./factory-outpost-transport.md), 4); a token recorded against that endpoint id behaves like an RFC 8705 certificate-bound token with no extra protocol. | Anything done by whoever holds the Outpost's key. | Nothing from the Agent. |
| **Macaroons / Biscuit attenuation** ([macaroons paper](https://research.google/pubs/macaroons-cookies-with-contextual-caveats-for-decentralized-authorization-in-the-cloud/); [Eclipse Biscuit](https://doc.biscuitsec.org/getting-started/introduction), `biscuit-auth` 6.0.0, 2026-11-17) | Lets a holder narrow a token offline (add caveats: one tool, one hour). | Still bearer: the narrowed token is as stealable as the wide one. | Offline attenuation has no user here, because the Factory mints per Worker and nobody delegates. **Not worth it** (inference); revisit if a Worker must hand sub-agents a narrower credential. |
| **Opaque reference token versus JWT** ([RFC 9068](https://www.rfc-editor.org/rfc/rfc9068)) | A reference token stored hashed at the Factory is revocable at once and carries no claims to leak; there is one verifier, so a JWT buys nothing (inference). | | |

DPoP and mTLS are the right tools when the token must leave the machine of the key. Here the token never needs to leave the Outpost, and the sender constraint that matters (is this the Outpost?) is the iroh handshake. The remaining problem is not token theft from the wire but *which local process may ask the Outpost to use the token*, and that is decided by the socket's peer check.

## 5. Design options for jidoka (inference)

### 5a. (a) The Factory's token in the Agent's MCP configuration

Three placements, in decreasing exposure.

1. **Static header or file** (Claude `headers` in a `--mcp-config` file; Codex `http_headers`): readable by every same-user process, and by the Agent. The token is a bearer. Rotation = a new file and an Agent restart.
2. **Environment** (Claude `${JIDOKA_WORKER_TOKEN}`, Codex `bearer_token_env_var`): readable through `ps eww` and `/proc`, and by the Agent's shell (Claude's scrub strips names with `TOKEN`; Codex's default does not; on macOS the scrub does not stop `ps eww -p <claude pid>`).
3. **Short-lived bearer from a header helper over a loopback HTTP listener** (Claude `headersHelper`, Codex `http_headers_helper`). The token exists only in the Agent's memory, lives about a minute, and the helper asks the Outpost over a unix socket (ancestry-checked). The Agent can still read it from its own memory (or log it) and use it for its minute; the loopback port is open to every local process, so the token is the only barrier.

Exfiltrate: yes (1, 2), within a minute (3). Second local process: reads it in 1 and 2; in 3 it can connect to the port, so the token is the only barrier for its minute. Superseded Worker: the Factory refuses by `gen`; the proxy can also refuse once it is told. Rotation: restart, or helper re-run on 401/403. Support: both Agents. Test: canary scan fails by design for 1 and 2.

### 5b. (b) A per-Worker proxy on a unix socket injecting the credential

The Outpost owns one socket per Worker in a 0700 directory it creates (`$XDG_RUNTIME_DIR/jidoka/<outpost>/<worker>.sock` on Linux; a short path under the per-user temporary directory on macOS), and authenticates each connection by peer credentials: same uid, then the connecting process descends from the Worker's tree root (see 7). It holds the token, attaches it per call, and drops the connection when the Worker is superseded or closed. The Agent never holds a Factory credential. **Neither Agent can connect to a unix socket by itself**, so this needs (c).

### 5c. (c) A stdio `outpost mcp` subprocess started by the Agent

The Agent starts `outpost mcp-bridge --socket <path>` as its MCP server (a child of the Agent, so it passes the ancestry check). Two variants:

- **Thin (recommended):** the bridge reads stdin lines, writes them to the socket, and copies replies back. It has no secret. It follows the spec's advice to reuse stdio framing for socket transports. Because `2026-07-28` is stateless, restarting it needs no handshake state. With an older revision the proxy must answer `initialize` itself (the bridge stays dumb); Claude Code probes `server/discover` and falls back to `initialize` (**measured**: the stub saw `server/discover`, `initialize`, `notifications/initialized`, `tools/list`).
- **Thick:** the bridge holds the token from env or a file. Equivalent to (a).

An inherited descriptor in place of a path is not possible when a driver starts the Agent.

Exfiltrate: nothing but the socket path (not a secret). Second local process: connects, is refused by the peer check (a refusal the Outpost reports as an Event). Superseded: the Factory refuses, and the Outpost closes the socket. Rotation on restart: swap the token in the Outpost; the bridge and the Agent are unaffected. Support: Claude Code and Codex, verified with a stub (section 2). Test: see 7.

### 5d. (d) A full MCP OAuth flow

The Factory (or a local authorization server in the Outpost) would be an authorization server, advertise protected-resource metadata, and issue per-Worker tokens by the authorization-code flow with PKCE. Against it: it needs a browser step per Worker, which neither headless `claude -p` nor an unattended Worker has; stored tokens are keyed per server and shared across runs, not per Worker (Claude keychain or credentials file; Codex store per `CODEX_HOME`; per-Worker config directories would break Session resume); and nothing in the spec requires it for an Outpost link that is not HTTP-exposed ("alternative transports MUST follow established security best practices"). Use it only when a third-party Agent can speak nothing else, and then against a loopback authorization server run by the Outpost that auto-approves only for the Worker's process tree.

## 6. Refusal and audit (inference unless cited)

ADR 0009 says a refused claim "is recorded" and [events](../events.md) says a superseded Worker's reports and Messages are refused; the liveness research adds "late facts are recorded, not applied" with a `refused` mark. Extend that to every MCP call.

**Identifiers the proxy attaches to every call** (the token itself is secret and never logged):

| Field | Source |
|---|---|
| `token` (secret) and `token_id` (first 8 bytes of its SHA-256) | Factory-minted; `token_id` is the only form that is logged |
| `worker_id`, `issue`, `role`, `gen` | Factory, at placement; `(issue, Role, gen)` is the Worker ([liveness research](./outpost-liveness-and-placement.md), 4.2) |
| `command_id` and `claim_id` that started this Worker | ADR 0009 claim |
| `link_session`, `endpoint_id` | The link (Factory-assigned, authenticated by iroh) |
| `call_id` (proxy-generated), the JSON-RPC `id`, `tool` | Proxy and request |
| `peer` : pid, process start time, exe path, ancestry verdict, tty | Proxy's socket check (local evidence, so the Factory can show why a call was local-refused) |
| `host_time` of receipt | Proxy clock; Factory adds its own receipt time |

**Factory checks, in order**, each failing with a distinct reason: (1) link's `endpoint_id` is registered and equals the Outpost recorded for `worker_id`; (2) `token_id` known and not revoked or expired; (3) `gen` equals the current Worker's for `(issue, Role)` (else *superseded*); (4) the Worker is not closed; (5) the tool is granted to the Role (the same function that builds `tools/list`); (6) arguments valid for the schema, and the issue in the arguments, if any, matches the token's issue; (7) rate limit.

**Record for every refusal**: reason, the identifiers above (as presented, plus the current `gen`), tool name, a hash of the arguments (not the content), caller endpoint, timestamps. Repeated refusals of one reason from one Worker coalesce into one Event with a count and a last-seen time, so a looping superseded Agent cannot flood the stream. They are Events, not Failures; a spike of refusals from a *current* Worker (an Agent probing tools it lacks) is worth a Notice to the Coordinator, a policy to set later. The Outpost records its own local refusals (peer check failed, socket dropped) in its store and reports them by cursor ([ADR 0007](../adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).

**What the Agent is told**: a JSON-RPC error in the implementation-defined range `-32000` to `-32019` ([changelog](https://modelcontextprotocol.io/specification/2026-07-28/changelog), error code allocation) with a short reason: "Worker superseded: stop" for a superseded Worker (so a confused Agent exits instead of retrying), "tool not available for your Role" otherwise. Do not return the current `gen`, other Worker ids, or which check failed beyond those.

Traceability follows: every accepted call carries `worker_id`, `gen`, `claim_id`, so a Step's done outcome, a Decision request or a Handoff can be tied to the Worker and the Command that started it, and the time between them measured ([events](../events.md), "Time").

## 7. Recommended design (inference)

**Parts**

- Factory: mints a Worker token when it grants the claim; MCP endpoint is served only through the link (second ALPN or the forwarder of the transport research, 4.6); verifies; records refusals.
- Outpost: the proxy (`outpost-cli`), the socket per Worker, the peer check; also the process that writes the per-launch hook configuration and listens on a local socket for Agent hooks ([terminal drivers](./terminal-drivers.md), observation recommendation) can share the same socket directory and peer check.
- `outpost mcp-bridge`: part of the Outpost binary; no state, no secret.

**Token**

- Opaque, 256 random bits, base64url. The Factory stores only its SHA-256, next to `{worker_id, issue, role, gen, outpost_endpoint_id, claim_id, command_id, tool_grant_version, minted_at, expires_at, state}`, protected as ADR 0010 requires of any stored secret (a hash needs no envelope encryption).
- Minted per claim; a restart in the same Worker gets a new one (`gen` unchanged), which revokes the old.
- **Lifetime:** an absolute cap equal to the Worker's possible life (Role timeout plus margin; configurable per Role in the existing layers) and a lease of about 15 minutes that the Outpost renews over the link while the Worker lives. A missed renewal lapses the token, which fails closed if the Outpost is partitioned.
- **Use:** the Outpost exchanges the bootstrap value once for an in-memory session at attach time. Reuse of the bootstrap is refused and recorded as a duplicate start.
- **Binding:** to the Outpost's endpoint id (the iroh handshake), the Worker and `gen`; not to a `link_session`, since irpc reconnects lazily and a connection binding would refuse honest calls after every reconnect.

**Who proves what**

1. Agent to bridge: stdio child of the Agent; nothing to prove.
2. Bridge to Outpost: unix socket in a 0700 directory; the Outpost checks uid equals its own, then the peer's ancestry or tty against the Worker's registered tree root (below), using the audit token on macOS and a start-time check on Linux.
3. Outpost to Factory: the iroh endpoint id plus the token and identifiers per call.
4. Factory: the checks in section 6.

**Worker tree root.** The Outpost needs "this pid (or tty) is the Agent for Worker W". Candidates: the driver reports it (hc reports a `foreground {pid}` event; Rex, Orca and herdr: unverified, see [terminal drivers](./terminal-drivers.md)); the Outpost runs the Agent through `outpost agent-shim --worker W -- claude ...`, which registers its own pid over the socket with a launch nonce that is valid once, is checked against the driver's terminal record, and is passed to nothing but that shim. This is the open design point.

**Agent invocations** (names are placeholders)

- Claude Code: `claude --strict-mcp-config --mcp-config '{"mcpServers":{"jidoka":{"command":"outpost","args":["mcp-bridge","--socket","<path>"]}}}' --allowedTools 'mcp__jidoka__*'`.
- Codex: `codex -c 'mcp_servers.jidoka.command="outpost"' -c 'mcp_servers.jidoka.args=["mcp-bridge","--socket","<path>"]' -c 'mcp_servers.jidoka.default_tools_approval_mode="approve"'`.

Nothing is written into the worktree or the Agent's home configuration. A repository's own `.mcp.json` (Claude Code; `--strict-mcp-config` excludes it) or trusted `.codex/config.toml` (Codex; no strict flag found, unverified) can still add servers of their own, but not change `jidoka`'s credential, which is not in any file. Separately, set `CLAUDE_CODE_SUBPROCESS_ENV_SCRUB=1` and Codex's `shell_environment_policy` so that a Forge token in the Outpost's environment does not reach the Agent's shell (outside this question).

**Tests**

- Unit (sans-IO, [ADR 0006](../adr/0006-state-machines-are-sans-io-and-model-replayed.md)): the token lifecycle (issued, exchanged, renewed, lapsed, revoked, superseded) and the check order, in the Quint model and its replay.
- Peer check: a fake client in the tree is accepted; a process outside it, a re-parented process and a stale pid are refused, and each refusal is recorded.
- Secret scan: start a real Agent against a stub Factory and assert the token bytes appear in no file under the worktree, no argv and no environment (`ps eww`) of the Agent, bridge or shim.
- End to end per Agent kind: the stub-server runs in `tmp/agent-mcp-auth-spike/scripts/` show the shape; replace the stub with the real bridge and a fake Factory, and run on each Agent version the Outpost supports.
- Supersession: bump `gen` at the Factory, assert the next call is refused with "superseded" and an Event, and the socket closes.

## 8. Not verified

- Whether an interactive Claude Code session shows a one-time approval prompt for a server given only by `--mcp-config` (the docs describe it for `.mcp.json`; `-p` loaded it unasked here).
- Which of Rex, Orca and herdr expose the Agent's pid or tty to a client (`hc` has a `foreground` event); the shim design depends on it.
- Codex's supported MCP protocol revision (rmcp pinned to 3.6.0 in `codex-rs/Cargo.toml`); Claude Code's v2 runtime documents `2026-07-28`.
- Whether Codex's sandbox covers stdio MCP servers (Claude Code's documented not to).
- Reading another same-user process's descriptors or memory on macOS (`task_for_pid` for an unsigned local build), and `SO_PEERPIDFD` on Linux.
- Whether Claude Code applies `CLAUDE_CODE_CLIENT_CERT` to MCP data requests, not only sign-in.
- Linux behaviour in general: all measurements are on macOS; Linux claims come from man pages.
- Interactive Codex: only `codex exec` and `codex mcp list` were run.

## 9. Experiments run (all under `tmp/agent-mcp-auth-spike/`, no secrets; canary values are fake)

- `scripts/exp1.py` / `exp1.log`: unix socket peer credentials and ancestry; `ps -o command` shows argv.
- `scripts/exp2.py` / `exp2.log`: `ps eww` shows a same-user child's environment for non-platform binaries, not for `/bin/sleep`.
- `scripts/stub_mcp.py` with `claude -p ... --strict-mcp-config --mcp-config run/mcp.json` (Claude Code 2.1.330, model `haiku`, one short prompt) and `codex exec ... -c mcp_servers.stub...` (Codex 0.167.0, one short prompt): parent process, environment inheritance, `${VAR}` expansion, protocol messages seen. These made two small model calls.
- `scripts/unix_http_probe.py` with `claude -p ... --mcp-config run/mcp-unix2.json`: no connection arrived for `unix://`, `http+unix://` or `socketPath`.
- `codex mcp list -c ...` with an empty `CODEX_HOME`: `-c` defines stdio and HTTP servers.
