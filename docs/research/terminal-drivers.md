# Driving Agents in terminals: Rex, Orca and herdr behind `outpost-driver`

Researched 2026-11-21 from primary sources: each tool's own help, docs and source, the Agents' official docs and source, one hands-on spike against a throwaway Rex session, and the owner's earlier integration (bosun). Every claim carries a URL, a command, or a local path. "Unverified" marks what I could not confirm; "inference" marks my reasoning on top of a cited fact. Versions are those installed on this machine unless a newer one is named.

Context read first: [`CONTEXT.md`](../../CONTEXT.md), [events](../events.md), [work](../work.md), [architecture](../architecture.md), ADRs [0001](../adr/0001-factory-delegates-agent-work-to-outposts.md), [0005](../adr/0005-iroh-and-irpc-carry-the-outpost-link.md), [0007](../adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md), [0009](../adr/0009-commands-are-recorded-and-claimed-before-any-effect.md).

**Naming trap.** "herdr" on this machine is two programs. `herdr` 0.9.5 (`~/.local/bin/herdr`, Apache-2.0, <https://github.com/herdrdev/herdr>) is a terminal workspace manager with a TUI, a socket API and screen-based Agent detection. `hc` / `herdr-core` 0.1.20 (`~/.local/bin/hc`, a symlink into `~/.local/share/herdr-core/current/Contents/MacOS/herdr-core`, Apache-2.0, <https://github.com/herdrdev/herdr-core>; 0.1.21 was tagged 2026-11-12) is a headless terminal runtime that "draws nothing". Bosun drove `hc`, not `herdr`, and its docs say "the herdr UI is a separate app and gets no Runner" (`/Users/sergey/Projects/bosun/GLOSSARY.md:304`). The stable `herdr` docs never mention herdr-core (`rg -n -i 'herdr-core' tmp/terminal-drivers-spike/herdr-docs/llms-full.txt` finds nothing). How the two relate inside Herdr.app was unverified when this was written. It was later settled that `hc` is the herdr server and that there is no separate `herdr` to drive, so the adapter is `hc` alone; the "herdr 0.9.5" columns below describe the other interface and are kept as the evidence they were. This document still compares them as two drivers, "herdr 0.9.5" and "hc".

## 1. Summary

**Recommended first adapter: `hc` (herdr-core).** Reasons, each from the evidence below:

1. It was designed for this job. Terminals are started from an argument vector (no shell, no typing, so a multi-kilobyte Brief has no line-length limit), carry arbitrary `key=value` labels and a unique name, are addressed permanently (`t7`, `box/t7`), and survive a restart of the core (section 5.4). That gives the Outpost replay-safe placement and adoption after its own restart.
2. Its state change stream has a `seq`, a heartbeat and a `missed` notification that carries a fresh snapshot, which maps onto the Outpost's cursor-and-reconcile rule (ADR 0007). Exit codes and signals arrive as data.
3. It runs commands and reads and writes files on a machine with no terminal (`machine.exec`, `file.*`), so git and Worktree work on a remote Host needs no helper terminal. Bosun's Orca Runner needed exactly that helper and called it the hardest part.
4. Agent status is read only from OSC 7501, "never from the screen". Claude Code and Codex both emit OSC 7501 themselves (section 7; Codex per its source on `main`), so no per-Agent screen rules or installed integrations are needed.
5. Bosun designed and spiked a Runner for it (2026-11-11 to 2026-11-13) with a vendored OpenRPC file and a fake core, so the integration shape is known.

Costs: a 0.x preview whose API "only grows" by test, not by promise of 1.0; the user installs `hc` (and on each remote machine); no Worktree concept; its status is whatever the program reports, so the Outpost needs a watchdog for stuck `working`.

**Second: Rex** (verified by spike here: `rex wait` returns the exit status, OSC 7501 records and a block event stream are readable). Its weaker points: a server restart ends every program, no non-terminal exec, no labels beyond one string, no documented wire protocol (the CLI is the client). **Third: Orca**, as an adapter for owners who already live in its UI: the richest feature set (Orca-managed worktrees, agent launch, hooks), but the most coupled to a GUI app, a daily-release cadence, and an internal RPC bosun had to vendor and pin. **`herdr` 0.9.5** is last: it reads Claude Code and Codex state from the screen, kills processes on a server restart, and rejects long typed commands on macOS.

### Minimal `outpost-driver` port (plain language)

Smallest set every adapter can honour. Each is an operation on one Host (a machine the driver reaches).

1. **Probe.** Say which driver and version this is, whether it is reachable, and which Hosts (machines) it can reach.
2. **Open a terminal.** In a given directory, run a program from an argument list (not a shell line) with extra environment, in the background, tagged with the Outpost's own labels (Worker, Job, Command id). Return a durable terminal address. Opening with a name or label already in use returns the existing terminal or says so, so a retry after an unknown outcome cannot start a second Agent.
3. **List terminals.** Return address, labels, directory, whether the program is alive and its exit status if not. The Outpost filters by its own labels to adopt after a restart and to find leftovers.
4. **Send input.** Paste text and submit it; press named keys (enter, esc, ctrl+c). A multi-kilobyte text goes in as one paste, not typed.
5. **Read.** Return the terminal's current screen, and the last N lines of scrollback.
6. **Observe.** Deliver terminal events: program exited (status or signal), program-reported status changed (state, kind, message), and a way to take a fresh snapshot to reconcile after a missed stretch. Plus a one-shot "get status and process" for polling.
7. **Interrupt and close.** Press the stop key and report the effect; end the program; remove the terminal record.

Everything else is an optional capability the adapter advertises and the Outpost probes: run a command on a Host without a terminal (argv, cwd, env, stdin, timeout, exit status; `hc` yes, Rex and Orca no); read and write files on a Host; create and remove a Worktree through the tool (Orca, herdr 0.9.5; the Outpost otherwise runs `git worktree` itself); launch an Agent natively (Orca, herdr 0.9.5); send only if the Agent is idle and not blocked (`hc send --if idle`, `herdr agent prompt`, Orca's preflight); terminals outliving the tool's restart (`hc`, Orca; not Rex or herdr 0.9.5); idempotent open by operation id (Orca, hc by unique name); reach other machines (all four); show-to-a-human (an attach line). Worktree creation and cleanup are git operations; they are not in the minimal port, because the Outpost can always run git on its own machine (inference). They enter the port only as the optional "run a command on a Host" capability when the Host is a remote machine.

**Mapping the Factory's Commands (inference).** Place a Worker = run git for the Worktree, open a terminal with the Agent argv and labels, observe. Ask for a report = send input guarded by "Agent is idle", then take the text from the Agent's own Stop hook (`last_assistant_message`, both Agents) rather than the screen. Restart = interrupt, close, open with resume arguments. Stop a superseded Worker = interrupt then close by label. Clean up a Worktree = list terminals with that cwd (refuse if foreign), close owned ones, `git worktree remove`.

**Observation recommendation (inference, section 7).** Do not make Agent state a driver feature. Use the Agent's own channels: Claude Code and Codex hooks (written per launch by the Outpost, posting to a local socket of the Outpost) for turn and permission events and the final message; OSC 7501 read through the driver as the second channel and for dialogs hooks cannot see (folder trust, login); the process exit status for crashes. Then every driver needs only the minimal port.

### Three caveats that matter most

1. `herdr` 0.9.5 is not the program bosun used; choose and name the adapter `herdr-core`/`hc` deliberately. Its stable docs and binary describe screen-based detection and process loss on server restart.
2. Nothing here is an isolation boundary. All four run Agents as the user, and `hc` and Rex say so themselves. Narrowing exists only by putting the Host elsewhere (a container or VM as an `hc --via` machine, Rex shared-server account, Orca per-workspace environments) and is optional.
3. Status can be wrong in both directions: Claude Code before 2.1.326 reported nothing while the folder-trust dialog was open; an interrupted turn or API error can leave `working`; a silent Agent is not a crashed one. The port needs a time-based watchdog on top of events.

## 2. Comparison table

Columns: Rex 0.1.0-preview.21 (API revision 18), Orca 1.4.263, herdr 0.9.5, hc (herdr-core) 0.1.20. Evidence is in sections 3 to 6.

| Topic | Rex | Orca | herdr 0.9.5 | hc 0.1.20 |
|---|---|---|---|---|
| **1. Surface from Rust** | CLI with `--json`; server API over the local Unix socket, self-documenting (`rex api list/describe/call`, JSON Schema per method); `rex events --json` NDJSON. Wire protocol not documented; the CLI is the documented client. Closed source, beta. Revision range negotiated (`api: revision 18 (supports 0 to 18)`); channels snapshot/preview/stable. | CLI with `--json`, 340 commands, machine-readable schema (`orca agent-context --json`, schema v1). Internal runtime RPC (protocol 3, accepts clients from 2) over local socket or WebSocket; not documented as a public API. MIT source. About one release a day (1.4.269 on 2026-11-21). App must be running (`orca open`) or `orca serve`. | Newline-delimited JSON over a Unix socket, JSON Schema from the binary (`herdr api schema --json`), CLI wrappers print JSON. Apache-2.0. Stable 0.9.5 (2026-10-14); client and server negotiate an "endpoint generation" and capabilities. | JSON-RPC 2.0 NDJSON over a Unix socket, or over stdio with `hc connect`; OpenRPC (`hc schema`, 32 methods). "The API only grows", enforced by a test against `released.openrpc.json`; status "preview (protocol generation 1, version 0.x)". Apache-2.0. |
| **2. Operations** | See table 2a. Terminal, wait, events, capture, send. No worktree, no exec without a terminal. | See 2a. Worktrees and Agent launch are first class; exec without a terminal is not. | See 2a. Workspace, tab, pane, worktree, agent. | See 2a. Terminal, exec, file, events; no worktree. |
| **3. Agent observability** | OSC 7501 records (`program_status`), `child_exited` event with exit code. Measured. | Hooks installed into the Agent's user config (Claude, Codex) plus OSC 7501 fallback; `agent list --state`. | Screen manifests for Claude and Codex; hooks only report session ids; any process may call `pane report-agent`. | OSC 7501 only; `status`, `turn`, `reported`; exit code and signal on `finished`. |
| **4. Remote hosts** | `-S label` or `ssh://user@host[:port][/socket]` (uses the system `ssh`); built-in Tailscale (identifies callers); plain HTTP only with `--allow-anonymous`. One CLI reaches many hosts. | SSH targets registered in Orca (`--host ssh:<id>`, `orca host list` shows them) and paired Orca runtimes (`orca environment add --pairing-code`, `--environment`). `orca serve` for a headless peer. | Saved SSH machines (`herdr machine add`), `herdr --machine <label> <command>`, auth through OpenSSH. | `hc machine add user@host` (SSH, or any `--via` command that carries stdio), `--on machine`; remote needs `hc` (copy with consent or `--install`). |
| **5. Failure behaviour** | Outpost or CLI dies: server keeps terminals. Server stop, restart, or (shared mode) package upgrade ends every program; layouts are saved. Linux personal server dies at logout unless linger. | App restart: terminals keep running under a terminal daemon, handles go stale and are re-found (bosun). Machine restart ends them; "Sleep" keeps resumable records. | Detach keeps processes; server restart ends them and restores layout, then resumes Claude/Codex via their session ids. `--handoff` is experimental. | Holder processes own terminals; core restart or update leaves programs running; `keep` replaces a lost program with a shell. Reboot ends programs. |
| **6. Isolation** | None by default: caller trusted by how it connects. Shared server runs programs as the `rex` account; login server as each OS account. | Agents run as the user in Orca terminals; Orca writes hooks into global Agent config. Optional per-workspace VM/container recipes; Linux per-terminal process and memory ceilings. | None. A wrapper can hide the Agent from detection (`HERDR_AGENT`). | None; "not a sandbox or a permission broker". A machine can be a container or VM via `--via`. |
| **7. Forced optional capabilities** | No labels beyond one string; no exec; programs die with server. | No exec without terminal; own worktree registry; internal RPC. | Screen-based state; typed command limit on macOS; process loss on restart. | No worktree; status only if the program reports. |

### 2a. Operations

| Operation | Rex | Orca | herdr 0.9.5 | hc |
|---|---|---|---|---|
| Worktree for a branch | none (use git) | `worktree create --name --branch --base-branch --repo --host`, Orca-managed | `worktree create/open/remove`, creates a workspace; remove never deletes the branch | none (`exec git ...`) |
| Open terminal in a directory | `rex run -c DIR --label L --focus=false --json -- CMD...` (argv with `--shell=none`) | `terminal create --worktree W --command TEXT` (typed into the shell) | `pane split --cwd`, then `pane run` (typed) | `terminal.run {argv, cwd, env, name, labels, on, no_parent, wait:false}` |
| Start an Agent with a long Brief | argv (`-- claude "<brief>"`), or `rex send` with the text on stdin | `agent launch --prompt`, `worktree create --agent --prompt`, `orchestration worker-start --spec-file -` (stdin); result says whether the prompt was `journaled` or `handed-to-terminal` | `agent start NAME --kind K --pane P -- args` (typed; macOS rejects over the canonical line limit), then `agent prompt` (bracketed paste) | argv, or `hc send` (paste) |
| Send text, keys | `rex send` (text arg or stdin), `rex send-key` | `terminal send --text [--enter] [--interrupt] [--wait-submit s] [--retry-request id]`; Agent prompt is bracketed-pasted | `pane send-text/send-keys`; `agent prompt` (refuses a blocked Agent), `agent send-keys` | `send` (paste+Enter; waits for a human's draft; `--if idle`; refuses blocked unless `--force`), `keys`, `interrupt` |
| Read output | `capture` (screen plus scrollback, ~64 MiB, text/html/vt) | `terminal read` (accumulated stream with cursors, or `--screen`), `agent read` (transcript) | `pane read --source visible\|recent\|recent-unwrapped\|detection`, `agent read` | `read --lines N`, `attach --observe` |
| Subscribe | `rex events -s S --json`: `program_status_changed`, `child_exited`, `process_changed`, `title_changed`, `pwd_changed` (measured) | polling (`agent list`, `worktree ps`, `terminal wait`); streaming off in 1.4.263 per bosun | `events.subscribe` (`pane.agent_status_changed`, `pane.exited`, ...); not durable, `events_lost` then resnapshot | `events` with `seq`, 15 s `heartbeat`, `missed` plus snapshot; label filters |
| Wait for exit and status | `rex wait` / `run --wait` return the exit status (measured: 3) | `terminal wait --for exit\|tui-idle`; exit status unverified | `pane.exited` event; exit code unverified | `wait`, `run`; `finished {reason, exit_code, signal}` |
| Idle, working, blocked | OSC 7501 records | hooks and OSC 7501; `terminal wait --for tui-idle` | screen manifests (`idle`, `working`, `blocked`, `done`, `unknown`) | OSC 7501 only |
| Interrupt, close | `send-key ctrl+c`, `block close`, `kill SESSION` | `terminal send --interrupt`, `terminal close [--tab\|--all]` | `agent send-keys esc`, `pane close` | `interrupt` (reports effect), `kill`, `rm` |
| List and identify | `ls --json`, `block ls`; ids are UUIDs; one label string | `terminal list --worktree`, `agent list`; handles go stale on Orca restart | `pane list`, `agent list`; ids `w1:p1` never reused | `ls [--label k=v]`; permanent addresses `t7`; labels, cwd, foreground, `name` |
| Run a command without a terminal | no (Lua `rex.exec` in `rex do`; whether it can run on a `-S` host is unverified) | no (bosun used a helper terminal) | no | `exec [--on m]` (argv, cwd, env, stdin, timeout up to 600 s; exit code, stdout, stderr) |
| Files on a Host | `terminal.upload_begin/download_begin` block methods | none documented | none documented | `file read/write/edit`, `put` |

## 3. Rex 0.1.0-preview.21

### 3.1 Surface and versions

- `rex version` prints `rex 0.1.0-preview.21`, commit `202b1b3f...`, built 2026-11-17, `api: revision 18 (supports 0 to 18)` (command output). `rex whoami --json` shows the server endpoint `unix:///.../rex/server.sock` and built-in Tailscale state.
- The server documents its own API: `rex api list`, `rex api describe METHOD`, `rex api call -s SESSION METHOD ARGS` with JSON Schema input and output (<https://www.superlogical.com/rex/docs/automate/server-api.md>). A client reads `api_revision` and `api_min_revision` from `server.version`; a missing field means 0 (<https://www.superlogical.com/rex/docs/reference/api.md>, `server.version`).
- Docs, reference and agent skill: `rex skill show` (saved at `tmp/terminal-drivers-spike/rex-skill.md`), <https://www.superlogical.com/rex/docs/llms.txt>. The skill says "Some commands listed in help aren't implemented yet. In this version, `rex resize` and `rex block new` aren't implemented" (`rex-skill.md`, "Discover advanced features").
- No wire protocol is documented; I found only the CLI, the Lua API and a WebSocket data connection for block content (`data.connect` ticket). **Inference:** a Rust adapter shells out to `rex ... --json`, or later speaks the socket once Superlogical documents it. Source and licence: closed beta ("macOS application and the Linux and FreeBSD server are available to all testers", <https://www.superlogical.com/rex/docs/installation.md>).

### 3.2 Operations (documented, then measured)

Documented: `rex new NAME -c DIR --window W --json` returns `.session_id`; `rex run -s S -c DIR --label L --keep-open --focus=false --json [--wait] -- CMD...` returns `.window_id`, `.block_ids`; `--shell=none` starts the program directly, otherwise it goes through the login shell's environment; `rex capture -s S -b B --trim --unwrap`; `rex send`, `rex send-key`; `rex wait TARGET --for DURATION --json`; `rex block call -s S -b B process|program_status|modes`; `rex events -s S --json`; `rex kill SESSION`; `rex block close` (`rex-skill.md`, "Build commands" and sections after).

**Spike** (script `tmp/terminal-drivers-spike/rex-spike2.sh`, log `tmp/terminal-drivers-spike/rex-spike2.log`, events `rex-events.jsonl`; one session `jidoka-driver-spike`, created and killed by me; afterwards `rex ls` shows no such session). Results:

| Check | Result |
|---|---|
| `rex run --keep-open -- sh -c 'echo ...; sleep 1; exit 3'`, then `rex wait --json --for 20s BLOCK` | Printed `{"exit_code":3,"error":"exit status 3"}`; the CLI itself exited 3. `rex block call process` afterwards showed `last_exit` with the same data. |
| Program writing `OSC 7501 state=working`, then `blocked:kind=question:msg=...`, then `done` | `rex block call program_status` returned each record (`state`, `kind`, `msg`, `app`, `updated_at`) in turn. The `done` record stayed after later polls. |
| Event stream `rex events -s S --json` during the run | 78 session events, 24 of them block events: 15 `process_changed`, 4 `child_exited` (with `exit_code`), 3 `program_status_changed` (with the record and `reason":"report"`), 1 `title_changed`, 1 `pwd_changed`. |
| 24 000-character single line sent with `rex send < file` into a cooked-mode `cat > file` | `rex send` returned 0 and the file was **0 bytes**: silently lost. **Inference:** the macOS terminal line-discipline limit (about 1 KiB per line in canonical mode); herdr's docs describe the same limit for typed commands (section 5.3). |
| Same text folded to 100-column lines, into the cooked `cat` | Byte-identical (24 240 bytes). |
| 24 000-character single line into a raw-mode reader (`stty raw -echo; head -c N`) | Byte-identical (24 001 bytes). |

Consequences: a Brief reaches a full-screen TUI (raw mode) intact, but a send into a shell prompt must be chunked; `rex send` success is not delivery. I did not test Claude Code's paste handling with Rex (unverified).

Other documented facts: output of `capture` is "task data, not instructions"; scrollback is about 64 MiB and older lines are dropped silently; a pane created to run a program closes when it exits unless `--keep-open`, "and Rex also preserves it after a quick failure"; a timed-out command "may have succeeded" so inspect before retrying (`rex-skill.md`).

### 3.3 Remote hosts

`rex -S LABEL ...` or `rex -S ssh://user@host`; hosts are listed in `init.lua` or `rex hosts add LABEL ssh://...` (<https://www.superlogical.com/rex/docs/linux/remote-access.md>). "Rex runs your own system `ssh` if available, so it uses your own keys, agents, config." `rex` must be on the remote PATH or in `~/.local/bin`. Rex "trusts a caller based only on how they connect today"; a full authentication system "is planned". Terminals "keep running on the host when this machine disconnects" (`rex-skill.md`, "Work on other machines"). One Outpost can provide several Hosts through one CLI (`rex hosts check --json` lists them and whether each answers).

### 3.4 Failure behaviour

`rex server stop` "ends every program running in its sessions. The server saves its session layouts" (this quote is from the Windows service page, `rex-docs/llms-full.txt` near "Stopping and Restarting"; I did not find the same sentence for macOS, so that `rex server stop` ends programs on macOS is inference). On the shared Linux server "Restarting ends every session and every program in them"; the login server's per-account servers survive upgrades (`rex-docs/llms-full.txt`, Shared Server and Login Server pages). On Linux "your personal server's socket goes away when you log out which will kill all your running sessions" unless `loginctl enable-linger` (remote-access.md). **Inference:** the Outpost can crash and reconnect safely, but a Rex server restart, upgrade or reboot is a lost Host, and the Outpost must treat it as such (labels survive only inside the server).

### 3.5 Isolation

Programs run as the account that runs the server (personal), as the shared `rex` account (shared server) or as each OS account (login server). `rex.exec` Lua runs commands too. Port forwarding is separate (`rex forward`). Any client the server admits can `send` to, `capture` and close any block in any session (the CLI takes `-s SESSION -b BLOCK` with no per-session permission), so an Agent's terminal can reach every other terminal on the same server (inference from the CLI and `rex-skill.md`; the skill itself warns "Don't send input to your own pane"). The only separation inside one server is by account: shared and login server modes.

## 4. Orca 1.4.263

### 4.1 Surface and versions

- `orca --version` is 1.4.263; the latest GitHub release is v1.4.269 (2026-11-21; <https://github.com/stablyai/orca/releases>), with releases most days. MIT licence (`/Users/sergey/Projects/bosun/vendor/orca-client/NOTICE.md:9-12`).
- `orca agent-context --json` prints the command schema (340 commands, `schemaVersion` 1; saved at `tmp/terminal-drivers-spike/orca-agent-context.json`). Each command has `usage`, `flags`, `examples`, `notes`. Output with `--json`.
- Internal runtime protocol: bosun's pinned client says protocol 3, compatible servers 2 to 3 (`NOTICE.md:10-11`). Bosun used that RPC (`terminal.createAgentSession`, `terminal.agentStatus`, `worktree.ps`) because the CLI lacked pieces it needed (`/Users/sergey/Projects/bosun/apps/daemon/src/runner/orca/agents.ts:63-113`, `:290-345`). It documents that an Orca update once broke the app's client (a moved store-worker entry file, #922) and that bosun now vendors a copy and falls back to the CLI when the protocol leaves the range (`/Users/sergey/Projects/bosun/docs/relay.md:67-71`).
- `orca status` reports `appRunning: true`, `runtimeState: ready`. `orca serve [--port --bind ...]` runs a headless runtime; "Exits with code 3 ... when another Orca already serves this profile"; `--supervise` is for launchd and systemd (`orca-agent-context.json`, `serve` notes). I did not run it (section 8).

### 4.2 Operations

From `orca-agent-context.json` (`usage` and `notes`):

- `orca worktree create --name N [--repo|--project ... --host H] [--agent A --prompt TEXT --model M --effort E --surface chat|terminal] [--base-branch R] [--branch B] [--setup run|skip|inherit] [--no-parent] [--retry-launch OP] --json`. "By default this creates the worktree and its first terminal without switching the active Orca view." `orca worktree rm --worktree SEL [--force] [--delete-branch]` keeps the branch by default on newer hosts.
- `orca agent launch --agent ID --worktree SEL --prompt TEXT --json` and `--retry-launch <operationId>` after a lost reply: "Never retry as a fresh launch". `result.launch.outcome.kind` is `structured` (a chat) or `terminal`; `prompt.outcome` is `journaled` or `handed-to-terminal` (`orca skills get orca-cli`, saved as `orca-cli-skill.md`, line 31).
- `orca terminal create|list|show|read|send|wait|close|rename|split`. `terminal send --text T [--enter] [--interrupt] [--wait-submit s] [--retry-request id]`: "a prompt to a recognized running agent is bracketed-pasted"; the result "separates input acceptance from observed submission and turn start"; the retry id is "bound to the prompt payload and exact terminal process incarnation". `terminal read` returns accumulated stream with cursors by default and `--screen` for the rendered screen; the default "is unsuitable for verifying rendered output". `terminal wait --for exit|tui-idle --timeout-ms`.
- `orca orchestration worker-start (--spec TEXT | --spec-file PATH|-) --agent A [--worktree new-child|...] [--on ENV] --json` starts a supervised worker; `--spec-file -` reads the Brief from stdin ("so quotes and backticks need no shell escaping"). `worker-show` reports `observation.agentWait` with evidence `hook`, `prompt-text` or `title`. `worker-stop`, `worker-abandon`, `worker-release` end it.
- `orca agent list --state working|blocked|waiting|done`, `agent read ID` (transcript, not screen), `agent installed`.
- Not found: running a command on a Host without a terminal. Bosun typed base64 scripts into a "helper terminal" and read the result between markers (`openspec/changes/archive/2026-11-13-hc-runner/design.md:3`, `/Users/sergey/Projects/bosun/openspec/specs/runner/spec.md:260-272`).

### 4.3 Remote hosts

`orca host list` on this machine prints `local` and eleven registered SSH targets, all "not connected, platform unknown" (command output). SSH targets are reached by `--host ssh:<id>`; paired Orca servers by `--environment NAME` after `orca environment add --name N --pairing-code C`; both annotated in `worktree list` with a `scope:` line (`agent-context`, `host list`, `worktree list`). SSH agents "post to a relay on their host, which answers locally and forwards status only, so their tool calls are not hooked yet" (<https://raw.githubusercontent.com/stablyai/orca/main/src/main/agent-hooks/README.md>, saved `orca-agent-hooks-README.md`). One Outpost can provide several Hosts through one local Orca.

### 4.4 Failure behaviour

Terminals live in a terminal daemon: "a supervised server does not start without its terminal daemon, because terminals outside it would not survive a restart" (`orca serve` notes). Bosun's spec: "Orca restarted while an Agent runs ... its stored handle goes stale. ... the Runner finds the Agent in its Worktree under a new handle" (`/Users/sergey/Projects/bosun/openspec/specs/runner/spec.md:375-378`). "A finished terminal agent stays listed as done while asleep, even after Orca restarts"; a terminal agent "reappears only once it reports to Orca" (`agent list` notes). **Inference:** Orca restart is survivable if the Outpost re-finds terminals by worktree and pane key; a machine restart is not.

### 4.5 Isolation

Orca writes hooks into the user's global Agent configuration: `orca agent hooks status` lists `claude: installed (~/.claude/settings.json)` and `codex: installed (~/.codex/hooks.json)`. They affect Agent sessions outside Orca; whether they are inert without Orca's environment is unverified. Optional hardening: per-workspace disposable environments (`orca-per-workspace-env` skill, `orca vm recipe doctor`), and on Linux `ORCA_TERMINAL_PROCESS_CEILING` and `ORCA_TERMINAL_MEMORY_MAX` per terminal (`serve` notes, "No effect on macOS or Windows").

## 5. herdr 0.9.5

### 5.1 Surface

`herdr --version` is 0.9.5; `herdr status` shows `protocol: 22`, `endpoint_protocol_generation: 1`, server "not running" at the time (command output). Docs are raw files at `https://raw.githubusercontent.com/herdrdev/herdr/v0.9.5/docs/next/website/src/content/docs/` (index: <https://herdr.dev/llms.txt>; copies in `tmp/terminal-drivers-spike/herdr-docs/`). The socket API is newline-delimited JSON over a Unix socket (`~/.config/herdr/herdr.sock`, or `~/.config/herdr/sessions/<name>/herdr.sock`; `--session`, `HERDR_SOCKET_PATH`, `HERDR_SESSION`); `herdr api schema --json` prints the JSON Schema; "JSON API clients should ignore unknown fields and handle unsupported methods as normal errors" (`socket-api.mdx`, "Protocol stability"). Raw methods include `workspace.*`, `worktree.{list,create,open,remove}`, `tab.*`, `pane.{split,send_text,send_keys,send_input,read,wait_for_output,...}` (`pane run` uses `pane.send_input`), `agent.{list,get,read,explain,send_keys,prompt,wait,start}`, `events.subscribe`, `session.snapshot`.

### 5.2 Operations

- IDs: workspace `w1`, tab `w1:t1`, pane `w1:p1`; "Closed tab and pane IDs are not reused" (herdr skill, `herdr --skill`). Creation commands return IDs as JSON (`.result.root_pane.pane_id`).
- `herdr worktree create [--workspace ID|--cwd PATH] [--branch NAME] [--base REF] [--path PATH]`: "If the requested branch already exists locally, it checks out that branch; otherwise it creates the branch"; `worktree remove` "runs `git worktree remove` ... and never deletes the branch" (`socket-api.mdx`).
- `herdr agent start NAME --kind claude --pane P -- <agent args>` requires "an existing available shell pane" at its prompt and "returns only after Herdr detects the expected agent ... ready for interactive input"; default 30 s. `herdr agent prompt NAME TEXT --wait --timeout MS` pastes text plus Enter as one ordered submission and "rejects an agent already waiting at an approval or question dialog with `agent_blocked` before sending any input"; "A timeout or stalled response does not prove the prompt was never delivered; do not blindly submit it again" (`herdr --skill`, `agent-automation.mdx`).
- Long text: "On macOS, `pane run` and `agent start` reject a command that exceeds the terminal's current canonical line-input limit before queuing it" (`socket-api.mdx`). **Inference:** pass a long Brief through `agent prompt` after start, not as an `agent start` argument. A Brief too large for a message could be written to a file the Agent is told to read (herdr's own skill suggests files for responses).
- `pane read --source visible|recent|recent-unwrapped|detection --lines N --format text|ansi`; `pane wait-output --match|--regex`; `agent wait --until idle|working|blocked|done`.
- Events: `events.subscribe` with `pane.agent_status_changed`, `pane.exited`, `pane.output_matched`, `pane.created/closed`; "Event history is not durable"; on `events_lost` open a new subscription and reconcile with `session.snapshot` (`socket-api.mdx`, "Event subscriptions").

### 5.3 Remote hosts

`herdr machine add <ssh-target> [--label L] [--remote-session S]`, then `herdr --machine <label-or-id> agent list|pane list|...`. "The selector must be an enabled saved profile ID or a unique, case-sensitive label." Authentication stays with OpenSSH; saved profiles hold "a label, SSH target, explicit Herdr session, and enabled state". Forwarding "never installs, starts, or restarts a server"; "A connection failure does not prove a mutation was not applied" (`connecting-machines.mdx`, `herdr --skill`). Several machines from one Outpost: yes.

### 5.4 Failure behaviour

From `session-state.mdx`: detach and reattach keep processes; "Server restart: processes keep running No; layout returns Yes; agent conversation resumes only with native agent session restore" (table). Restore starts new shells in saved directories and, for Claude Code (integration v6+) and Codex (v5+), runs `claude --resume <id>` / `codex resume <id>`. `herdr update --handoff` tries to keep processes alive and is "experimental and opt-in". **Consequence (inference):** a restart of the herdr server loses every running Agent turn; the Outpost must detect it (the same pane ids reappear with new processes) and treat Workers as restarted.

### 5.5 Isolation

None offered. The skill advises "Use named test sessions for experiments that need an isolated server" (`herdr --skill`), i.e. `--session NAME`, a separate server and socket. A host-visible wrapper (container or sandbox runner) can hide the Agent from detection; set `HERDR_AGENT=claude` on the wrapper (`agents.mdx`, "VMs and sandbox wrappers").

## 6. hc (herdr-core) 0.1.20

Sources: the repository clone at `/Users/sergey/Projects/bosun/tmp/herdr-core` (commit `de97ea5`, tag v0.1.20) — `README.md`, `docs/commands.md` (generated from the binary), `docs/machines.md`, `docs/security.md`, `schema/README.md`, `schema/hc.openrpc.json`, `CHANGELOG.md`, `CONTRIBUTING.md`; `hc --help` on this machine.

### 6.1 Surface

- JSON-RPC 2.0, one message per line, over the Unix socket (`$XDG_RUNTIME_DIR/herdr-core/<session>.sock`, else `/run/user/<uid>/herdr-core/`, else the state dir; `HC_SOCKET` overrides), or over stdio with `hc connect`. `hello` can switch the connection to framed mode (channels, credit-based flow control, 16 MiB frames) for terminal streams. Errors carry a stable `data.kind` and a `hint` (`schema/README.md`, "Connecting").
- Methods (from `hc.openrpc.json`): `hello`, `server.status/stop/restart`, `terminal.run/list/get/kill/rm/keep/label/read/attach/send/wait/keys/interrupt/put`, `machine.exec`, `file.read/write/edit`, `doc.get/set`, `events.subscribe`, `machine.add/list/connect/rename/rm`, `rpc.discover`, `templates.list`. `terminal.run` params: `argv, caller, cwd, die_with_parent, display, env, keep, labels, line, name, no_notify, no_parent, on, outlive_parent, parent, rm, size, timeout, wait`.
- Stability: "Status: preview (protocol generation 1, version 0.x). The API only grows. `released.openrpc.json` is the API as last released; a test fails on any change that would break a client of it"; "A real break needs a new protocol generation" (`schema/README.md`). Its contributing guide says "We don't add per-agent integrations or hooks. Agent status comes only from OSC 7501" (`CONTRIBUTING.md:5`).
- Caution found by bosun: every `hc` command that talks to the core starts one when none runs, except `server stop`; `hc server status` starts a core on Unix (`openspec/changes/archive/2026-11-13-hc-runner/design.md:19, 78`). A Rust client should connect to the socket and treat "no socket" as Host unreachable.

### 6.2 Operations

- Start: `terminal.run` with `argv` runs "as given (no shell)"; `name` must be unique among live terminals (1 to 32 of `a-z 0-9 - _`); `labels` are free-form; `on` selects a machine; `wait:false` is `--bg`. Bosun's launch passed Claude "arguments and the first prompt as literal argv", with absolute program paths, `no_parent`, `keep:false`, `rm:false` (design.md:106-113, 142-150).
- Send: `terminal.send` pastes text then Enter, "waits for a person's unfinished draft" (up to `draft_wait`, default 60 s; `notes_quiet` 3 s), `--if idle|working` guards, "Type even if the program is blocked" needs `--force`; the result has `started` (true if the program went `working` within seconds; null for a program that reports no status) (design.md:43-45; spike `h6-hook-tty.log`: send to a blocked program exited 9 with `{"kind":"blocked","hint":"typing would answer its dialog..."}`).
- `terminal.interrupt` "presses the stop key and reports what happened" (watches `--timeout`, default 10 s); `terminal.keys`; `terminal.kill` ("hangup, then escalate"); `terminal.rm` removes a finished terminal.
- `terminal.read` returns "screen and history"; `terminal.wait` returns `{ended, exit_code, reason, signal, status, turn}`; `wait --output X` is "for programs, not agents". A program that never reports status makes `wait` run to its timeout (spike `h7-claude.log`: `reason: timeout, status: null`).
- `machine.exec`: argv, cwd, env, `input` (base64), timeout up to 600 s; returns exit code, stdout, stderr, `timed_out`, `truncated`; output caps 8 MiB stdout and 1 MiB stderr (design.md:7, 27). Spike: 9 ms a call on a remote, a 3 MB `file.write` in 92 ms with the hash intact (design.md:5). `file.read` is UTF-8 text only; `file.write` "sets no mode" and "follows symlinks" (design.md:27).
- Events (`schema/README.md`, "Events"): `created`, `lost`, `restarted`, `keep`, `finished {reason, exit_code, signal, finished_ms}`, `removed`, `status {status, records, reported}`, `turn {turn, state}`, `title`, `labels`, `size`, `foreground {pid, name, argv, cwd}`. `seq` rises by one; `heartbeat` every 15 s; a subscriber that falls behind gets `missed` with a fresh snapshot, and "`seq` restarts with each core process". `finished.reason` is one of `exited, killed, server_stop, host_shutdown, holder_lost, stopped_by_restart`.
- Labels filter server-side (`hc ls --label k=v`, `hc events --label k=v`). Terminal addresses are permanent and never reused (design.md:23).

### 6.3 Remote hosts

`hc machine add user@host --name box` (target forms in `docs/machines.md`), then `hc run --on box ...`; terminals appear as `box/t3`; programs and files "stay on that machine". `--via 'COMMAND'` replaces SSH with any command that carries stdin and stdout (`fly ssh console`, WSL, Vercel Sandbox helper at `docs/via/vercel-sandbox.py`). Core "does not add another encryption layer or authenticate a remote user itself"; "Adding a machine gives local clients access to its hc account's commands, files, and terminals" (`docs/security.md`, "Remote trust"). A machine whose login fails "shows that it needs a login and retries after 2, 5, then every 10 minutes" (CHANGELOG 0.1.21). Machine states: `connecting, connected, needs_login, unreachable, needs_update` (design.md:7, 65). Bosun's spike found the `orca` machine had no `claude`, `codex`, `tea` or `herdr-core` on a non-login PATH (design.md:5); 0.1.21 changed remote cores to get the login profile's environment.

### 6.4 Failure behaviour

"Holder processes own the terminals so a core restart or update can leave programs running" (`docs/security.md`, "What runs"); `hc server restart` "programs keep running". "Updates and `hc server restart` keep the environment the core started with" (README). `hc keep` / `run --keep` "replace lost programs with a shell, never re-run the original command"; "Server stop parks kept terminals; the next core start gives them fresh shells". A normal exit or explicit kill ends a terminal. "On Linux and macOS, programs you deliberately detach ... keep running when their terminal closes" (0.1.19) — a cleanup concern bosun handled with a process-tree sweep (`/Users/sergey/Projects/bosun/docs/terminal-processes.md`). Remote Linux machines whose login settings end programs at logout produce a warning from 0.1.21. After a reboot programs are gone; `finished.reason` becomes `holder_lost` or `host_shutdown`. **Inference:** the Outpost recovers by listing terminals by label after any restart, and reconciling with `missed` snapshots after a core restart.

### 6.5 Isolation

"Core runs commands with your account's access. It is not a sandbox or a permission broker for agents. Anyone who can connect to its API can run commands, read and change files." State dirs are mode 0700. "Setting `HC_SESSION` selects a separate core ... Sessions ... are not security boundaries"; config and templates are shared across sessions (`docs/security.md`). Narrowing: run the Host as a container or VM reached by `--via`, or a dedicated OS account (inference). Bosun noted "anyone who can reach the core's socket can run commands as the user" (design.md:79).

## 7. Observing an Agent

### 7.1 Channels

1. **OSC 7501, the Program Status Protocol** (<https://www.superlogical.com/rex/docs/build/program-status.md>, revisions 0.1 to 0.4, 2026-09-28 to 2026-10-10): `ESC ] 7501 ; state=<idle|working|done|blocked|error|clear>[:kind=permission|question|auth][:progress=N][:app=..][:id=..][:title=<b64>][:msg=<b64>] ST`; feature probe `OSC 7501 ; ? ST` answered by a supporting terminal; `working` and `blocked` records are dropped when the program exits or a new shell prompt starts (OSC 133 A), `done` and `error` persist; whole sequence capped at 4096 bytes. Read by Rex (`program_status`), hc (`status`), Orca (as a fallback to hooks; `src/main/agent-hooks/README.md`). herdr 0.9.5 uses screen manifests for these Agents and accepts reports through `herdr pane report-agent` (`socket-api.mdx`).
2. **Agent hooks**: commands run by the Agent at lifecycle points, with JSON on stdin including `session_id`, `transcript_path`, `cwd` (section 7.2, 7.3). Independent of the terminal driver.
3. **Process exit**: exit code or signal from the driver.
4. **Transcript file**: `transcript_path` from hooks; bosun used its mtime and growth as a "silent" watchdog (30 minutes, design.md:41).
5. **Screen read** only as last resort (`hc read`, `rex capture`); every tool warns screen text is untrusted.

### 7.2 Claude Code (2.1.330 here)

- OSC 7501: "Added Program Status Protocol (OSC 7501) support: terminals that implement it can show whether Claude Code is working, waiting on you, or done" in 2.1.295; 2.1.326 fixed "not seeing Claude Code as waiting on you while the folder trust prompt is open" and "no status for background sessions opened with `claude agents`, `claude attach` or `--resume`" (<https://raw.githubusercontent.com/anthropics/claude-code/main/CHANGELOG.md>, copy `tmp/terminal-drivers-spike/agent-docs/claude-changelog.md`, lines 793, 794, 2960). Orca's matrix lists Claude as "live, 2.1.302 (support since 2.1.295)", probe "required", states all five, kinds all three, subagents as child records, `msg` "task summary, 'approve Write: ...', 'answer: Q? (A · B)', errors" (<https://raw.githubusercontent.com/stablyai/orca/main/src/main/agent-hooks/README.md>). A terminal that does not answer the probe gets no reports. Bosun's earlier spike with Claude 2.1.322 under hc stopped at the folder-trust dialog with `status: null, reported: false` (`/Users/sergey/Projects/bosun/tmp/herdr-spike/h7-claude.log`) — consistent with the 2.1.326 fix (inference).
- Hooks (<https://code.claude.com/docs/en/hooks>): events include `SessionStart` (source `startup|resume|clear|compact|fork`), `UserPromptSubmit`, `PreToolUse`, `PermissionRequest`, `PostToolUse`, `Notification`, `Stop`, `StopFailure`, `SubagentStop`, `SessionEnd` (reason `clear|resume|logout|prompt_input_exit|other`), `Elicitation`. **Waiting for a human:** `Notification` with matcher `permission_prompt`, `idle_prompt`, `elicitation_dialog`, `elicitation_url_dialog`, `agent_needs_input`; also `PermissionRequest` and `Elicitation`. **Done:** `Stop` (carries `last_assistant_message`). **Error:** `StopFailure` with type `rate_limit, authentication_failed, billing_error, server_error, max_output_tokens, ...`; `PostToolUseFailure` for tools. Handler types: `command` (JSON on stdin), `http` (POST), `mcp_tool`, `prompt`, `agent`. Settings in `~/.claude/settings.json`, project files, plugins; `claude --settings <file-or-json>` loads more settings and `--plugin-dir` loads a plugin for one session (`claude --help`). **Unverified:** that `--settings` may define hooks per launch; the docs excerpt I read states only `{"disableAllHooks": true}`.
- Launch flags that matter (`claude --help`): `--session-id <uuid>`, `--resume`, `--permission-mode bypassPermissions|...`, `--append-system-prompt`, `-n/--name`. Bosun's Workers "run with permissions skipped", so permission prompts did not occur and its status plugin did not report them (`worker-status-reports/design.md`, Decision 1).
- Gaps hooks cannot see: folder trust dialog (OSC 7501 reports it from 2.1.326), login or expiry prompts (kind `auth`), crashes of the process (exit status), a hung API call (no event; watchdog).

### 7.3 Codex (0.167.0 here)

- OSC 7501: `codex-rs/tui/src/terminal_program_status.rs` on `main` emits `idle|working|blocked(kind)|done|error` through `set_terminal_program_status` whenever stdout is a terminal (and not a VTE older than 0.54); `desired_program_status()` returns `Blocked(kind)` from the bottom pane, `Working` while a task runs, else the status after the turn (<https://github.com/openai/codex/blob/main/codex-rs/tui/src/terminal_program_status.rs>, `chatwidget/status_surfaces.rs`; copies in `agent-docs/`). That the installed 0.167.0 contains this is unverified (I read `main`). Orca's matrix: Codex 0.163.0 "sends without asking", all five states, "none sent" for kinds, "state only" (`agent-hooks/README.md`).
- Hooks (<https://learn.chatgpt.com/docs/hooks>, redirect from developers.openai.com/codex/hooks): `PreToolUse`, `PermissionRequest` ("Codex is about to ask for approval"), `PostToolUse`, `PreModelRequest`, `PostModelRequest` (`status: completed|failed|cancelled`, `error`), `UserPromptSubmit`, `Stop` (turn stops; `last_assistant_message`), `Interrupt`, `SubagentStart/Stop`, `PreCompact/PostCompact`, `SessionStart` (`startup|resume|clear|compact|fork`), `SessionEnd` ("reason currently always `other`"; also fires on idle 30 min). Configuration: `hooks.json` in `/etc/codex`, `$CODEX_HOME` (default `~/.codex`), or a trusted project `.codex/`; inline `[hooks]` in `config.toml`; hooks "on by default" (`[features] hooks = false` to disable). "Non-managed hooks must be reviewed and trusted before they run ... Trust is tied to the hook's current hash"; `--dangerously-bypass-hook-trust` bypasses it for one invocation. **No dedicated error event**: use `PostModelRequest` failed or the exit status. The page does not mention `notify`/`agent-turn-complete`.
- **Inference:** Codex hook trust makes per-launch hooks harder than for Claude (a changed hook is skipped until reviewed); Codex's OSC 7501 is the more dependable channel for state, and `Stop.last_assistant_message` the dependable one for the report text if trust is arranged once.

### 7.4 What each driver reads without help

| | Claude Code | Codex |
|---|---|---|
| Rex | OSC 7501 records (measured with a test emitter; real Claude not tested) | same |
| Orca | hooks plus OSC fallback; also its own `agent read` of the transcript | hooks plus OSC fallback |
| herdr 0.9.5 | screen manifest; blocked only when a known approval or question UI is on screen, else `idle` ("Unusual new agent prompts may initially show as `idle`") | screen manifest; the 0.9.5 changelog says Herdr stopped installing Codex turn hooks and "Codex status comes from screen detection again" |
| hc | OSC 7501 `status` and `turn` | same |

"Waiting for human input in any form" therefore needs the union: `blocked` (OSC 7501, any kind), hook `Notification`/`PermissionRequest`/`Elicitation` events, plus a time-based "silent" rule for what neither reports. This matches Factory docs: an exit without done and a silent Agent are different cases ([events](../events.md), "Who reports").

## 8. What bosun did and learned

Evidence: `/Users/sergey/Projects/bosun/GLOSSARY.md` (Runner 304, Host 287, Worker 81-85, Round 103, Hold 343, Outbox 249, Status report 159, Terminal address 308), `apps/daemon/src/runner/runner.ts` (the `Runner` interface, lines 64-330), `apps/daemon/src/runner/orca/`, `.../hc/`, `packages/attender/worker/hooks/status.ts`, `openspec/changes/archive/2026-11-13-{hc-runner,runner-choice,worker-status-reports}/`, `docs/relay.md`, `docs/terminal-processes.md`, `vendor/orca-client/NOTICE.md`, `tmp/herdr-spike/`.

What it built:

- A `Runner` per Host with Orca first and herdr-core (`hc`) second, chosen per Strategy, hard, no fallback (`runner-choice/proposal.md`). The interface already split `HostWorkspace` (git, files, worktrees: 40 operations) from `Runner` (open, reopen, list, state, submit, close, mail) (`runner.ts:64, 199`). A Worker stays bound to its Host and Runner for life (GLOSSARY.md:82).
- **Orca Runner**: Orca's own client (later pinned), a "Helper terminal" per clone into which scripts are typed as base64 and read back between markers, git as shell strings, process-tree cleanup after close (TERM, 5 s, KILL; `docs/terminal-processes.md`), launch with an operation id so a replay opens one Agent (`agents.ts:63-113`), `submit` with a UUID retry id and refusal while blocked, `agentState` mapped from Orca's `agentStatus` with `lookAgain` and two consecutive "gone" checks (`agents.ts:290-345`). A relay over one outbound WebSocket carries a remote Mac's Orca calls (`docs/relay.md`).
- **hc Runner**: JSON-RPC to the user's own core by socket; every terminal labelled `bosun=<instance>`, `worker`, `job`, `round`, `role`, name `<instance 4>-<worker>-r<round>-<attempt>`; "Acts are by address ... a name resolves to whoever holds it now"; every act re-reads the labels first (design.md:23). Git and `tea` as argv through `machine.exec`; mail as files pulled every 2 s (no bell on a remote machine); `closesAtRoundEnd` because hc cannot tell what is in front (design.md:23, 49). State table: no status and `reported:false` is `starting`, then `unknown` after 60 s; `working` with no transcript growth for 30 minutes is `unknown`; `blocked` carries kind and text; `error` is `unknown`; `finished` is `gone` after two looks (design.md:29-41).
- **Status reports**: a Claude plugin ("Attender Worker part") writes OSC 7501 to `/dev/tty` from a child process on `turn.start`, `turn.complete`, `AskUserQuestion` call and return, `session.start/end`, only for the main loop, with `app=claude-code` and a title `worker role issue` (`status.ts:46-57`, glossary 159). `done` is not used: "bosun learns a Round is done from the Worker's `send done`" through the Outbox, a tool call the Agent makes, not a terminal state (`worker-status-reports/design.md`, Decision 1).

Problems it documented:

1. Orca has no run-a-command-without-a-terminal, hence the Helper terminal, markers, base64 and pagination; hc removed all of it (`hc-runner/proposal.md`, "Why").
2. Orca updates break integrations: #922 (a moved entry file in 1.4.263), #924 (vendored client, compatible range 2 to 3, `orca_updated` then CLI fallback) (`docs/relay.md:67-71`).
3. Orca handles go stale on restart; helper and Agents must be found again by printed id or worktree and pane key, never by title (runner spec 260-272, 375-378). Orca "finds only clones it made" (GLOSSARY.md, Clone).
4. Closing a terminal leaves detached children (`setsid`, `nohup`); needed marker `ORCA_TERMINAL_HANDLE`, process identity records, and a refusal to remove a Worktree while any survives (#424).
5. hc/Claude: the folder-trust dialog stalls a launch with no status; `claude` is not on a non-login PATH on a remote machine; Claude under hc 0.1.20 had `status: null` and `wait` "never ends" (spike logs); an interrupted turn leaves `working`, an interrupted question leaves `blocked`; a human's unfinished draft delays a send up to 60 s; `hc server status` starts a core (`hc-runner/design.md`, Risks, Open Questions).
6. Codex was not placed on hc Hosts "until Codex has a source of status" (hc-runner proposal). Codex now emits OSC 7501 itself (section 7.3), so this decision is worth revisiting (inference).
7. Orca's own mail was abandoned for files in an Outbox with a bell and a pull (#200 to #230): the Agent speaks to the controller through a tool or file, not the terminal.

## 9. What I could not verify

- Whether `herdr` 0.9.5 and herdr-core share code or protocol inside Herdr.app; which of them `Herdr.app` runs.
- Rex: a documented wire protocol or licence; `rex.exec` on a `-S` host; Claude Code or Codex under Rex (only a test emitter was measured); behaviour of `rex send` with a long paste into a real Claude TUI.
- Orca: exit status from `terminal wait --for exit`; whether the CLI's `--prompt` is pasted or typed and its size limit; whether the global Claude and Codex hooks are inert outside Orca; any hands-on test (no isolated way found; `orca serve` refuses when another Orca serves the profile, and I did not start one).
- herdr 0.9.5: exit code on `pane.exited`; behaviour of `agent start` on this Mac (no hands-on, see below).
- hc: hands-on on this machine. I ran only `hc --help`, `hc --version`; `hc ls` and `hc server status` would have started or touched the owner's core, and an isolated `HC_SESSION` core was not started. All hc behaviour above is from the docs, the source clone and bosun's earlier spike logs. Whether hc 0.1.20 answers the `OSC 7501 ; ?` probe is confirmed only by a unit test in the source (`crates/ghostty-vt/src/tests.rs:170-171`).
- Codex 0.167.0 contains the OSC 7501 emitter (I read `main`); Claude Code `--settings` carrying hooks.
- Performance: only hc's 9 ms exec and 92 ms 3 MB write numbers (bosun's spike) exist; none measured for the others.

### Incident to report

While listing `herdr` command groups with a loop over `herdr agent`, `herdr pane`, ..., `herdr server`, the last item, `herdr server`, is documented as "Run as headless server" and started a server in the default session instead of printing help. It ran for the tool's 120 s timeout and I stopped it with TaskStop (no pane existed in it; `herdr status` afterwards reports "server: not running", the same as before). A server start restores a saved session and may rewrite `~/.config/herdr/session.json`; I could not inspect that directory (access denied), so I cannot rule out a changed or created `session.json` or a short-lived restore of saved layouts. The owner's `hc` core (pid 91537) and Rex server were not touched. Nothing else was run against herdr or Orca beyond help, version, status, list and `agent-context` reads (`orca status`, `orca host list`, `orca agent hooks status`, `orca skills`).

### Files created

Only this file in the repository. Scratch under `tmp/terminal-drivers-spike/` (git-ignored): `rex-spike.sh`, `rex-spike2.sh`, `rex-spike2.log`, `rex-events.jsonl`, `rex-work/`, `rex-skill.md`, `rex-docs/`, `herdr-docs/`, `agent-docs/`, `orca-agent-context.json`, `orca-agent-hooks-README.md`, `orca-cli-skill.md`.
