# Plan: the Outpost provisions Agent binaries and Project tools with mise (ADR 0011)

Original intent (the issue): an Outpost installs missing Agent binaries (`claude`, `codex`, `pi`, `agy`, `opencode`) from an Outpost-owned
mise toolchain, starts Agents by the pinned absolute path, installs the Project's repository `mise.toml` on demand before an Agent starts
without the Outpost's secrets, turns every install failure into a Host Failure, emits duration and version Events, and checks `--help`
flags (incl. `read_only`) on the provisioned binary. Everything below is the plan's reading of that; where it narrows or deviates it says so.

## What exists now (so the change stays small)

- `outpost-cli/src/agent.rs`: `binary_name`, `read_only_flags`, `verify_binary_flags` (runs `<bin> --help` as the Outpost user),
  `provisioned_agents()` (scans `PATH`), `command()` (argv[0] is the bare name). `app.rs:479` feeds `provisioned_agents()` to
  `Outpost::with_agents`; `sync.rs` `advertise()` sends `self.advertised`.
- `sync.rs`: `launch()` builds argv (calls `verify_read_only_support` for read_only Roles, searching `PATH`), `open()` opens the terminal;
  `check_hosts()` turns `Probe::fault` into the `host_fault` / `host_clear` Events (`faulty` map in `Local`); `start()` turns an
  `Error::Driver` into `worker_start_failed`. `teardown.rs`/`mirror.rs` already run Agent-side commands as the agent user with
  `sudo -n -u <user> -H --`.
- Factory: `faults::host_faulted` already opens one Failure per Host (`report_failure(.., &[], ..)`, projects empty); `drive.rs::note` ignores
  unknown Event kinds; `service.rs::kind()` is an exhaustive match over the wire `EventBody`.
- mise provides registry keys `claude`, `codex`, `pi`, `agy`/`antigravity-cli`, `opencode`; **no `freehand`** (checked with `mise registry`).

## The change

### 1. `crates/outpost-cli/src/toolchain.rs` (new module, re-exported by `lib.rs`)

- `backend(kind) -> Option<&'static str>`: explicit backend keys, not registry short names, so no kind silently picks an `npm:` backend that
  needs Node: `aqua:anthropics/claude-code`, `aqua:openai/codex`, `aqua:earendil-works/pi`, `aqua:google-antigravity/antigravity-cli`,
  `aqua:anomalyco/opencode`; `None` for Freehand (it stays a `PATH` program, as today).
- `render(pins) -> String`: the Outpost's `config.toml` (`[settings] lockfile = true`, `[tools]` one line per kind, version `"latest"`
  unless a pin was given). Pure; the only input is the Outpost's own arguments, never a repository file.
- `Toolchain { mise: PathBuf, dir: PathBuf, pins, agent_user }`, `dir = <work_dir>/toolchain` (outside every Worktree; Hosts' directories
  are separate). `provision() -> Result<Provisioned, ToolFault>`:
  1. write `config.toml` if changed; run `mise install` there, with the environment **cleared** and only `HOME`, `PATH`, `LANG`, `TMPDIR`,
     proxy variables and `MISE_GLOBAL_CONFIG_FILE=<dir>/config.toml`, `MISE_DATA_DIR`, `MISE_CACHE_DIR`, `MISE_STATE_DIR` under `<dir>`,
     plus whatever stops mise reading any other config (`MISE_CEILING_PATHS`/`MISE_SYSTEM_DIR`/`MISE_NO_HOOKS`, see Unsure) set. `mise.lock`
     lands beside `config.toml`. The lock pins whatever `latest` resolved to on the first run; later runs reuse it.
  2. per kind with a backend: `mise which <binary>` under the same environment gives the absolute path; check it is an executable file.
  3. run `--help` on that path **as the agent user** (the ADR: that user can run, and may write, the binary) and check
     `agent::check_help_flags` (every `read_only_flags(kind)`); a kind with a missing flag, a failed install or no binary is a `ToolFault`
     naming the kind and the flag or tool, and is left out of the result.
  4. `mise ls --json` for the versions, `Instant` for the duration.
  Returns the pinned `kind -> PathBuf`, `tools: Vec<"name@version">` and `duration_ms`.
- `install_project(worktree) -> Result<Installed, ToolFault>`: `mise install` with `current_dir(worktree)`, **as the agent user** (`sudo -n -u
  <user> -H --` as `mirror.rs` does; with none set, the Outpost's own user, as `teardown.rs` does), environment cleared as above (no
  `MISE_*` overrides: the repository's configuration is honoured in full). Then `mise ls --json --current` for versions. A failure's reason
  names the tool (`Failed to install <tool>`) and the file (the first `*.toml` / `.tool-versions` path in mise's error, shown relative to the
  Worktree) taken from stderr, cut to a bounded length. One function builds the cleared-environment `Command` for both uses.

### 2. `sync.rs` / `app.rs` wiring

- `Outpost::with_toolchain(Toolchain)`. `Local` gains `pinned: BTreeMap<AgentKind, PathBuf>`, `toolchain_fault: Option<String>` and
  `install_faults: BTreeMap<String /*host*/, String>`.
- A pass that has a toolchain and no complete provisioning (first pass, or `toolchain_fault` open) runs `provision()` in
  `spawn_blocking` before `advertise()`. Success records the Event `tools_installed` (`scope = "agents"`), stores `pinned`, clears
  `toolchain_fault`; failure sets `toolchain_fault` (it is retried on the next pass). `advertise()` sends the pinned kinds plus the kinds
  with no backend that are on `PATH`; with no toolchain it is exactly as today.
- `check_hosts`: a Host's fault is `probe.fault(host)` or else `toolchain_fault` or else `install_faults[host]`; the existing
  `faulty`-map bookkeeping then emits `host_fault` / `host_clear` unchanged (a toolchain fault affects every Host of the Outpost, which
  share the machine).
- `launch()` (kind path only): when a toolchain is configured, (a) a kind with a backend that is not in `pinned` is
  `Error::Driver("<kind> is not provisioned: <fault>")`, never a bare-name start; (b) after `agent::command`, `argv[0]` is replaced by the
  pinned absolute path; (c) `verify_read_only_support` is replaced by the result `provision()` already holds for this binary (no `PATH`
  search); (d) after `self.directory(..)` and when it made a Worktree, `install_project(&directory)` runs in `spawn_blocking`: success
  records `tools_installed` (`scope = "project"`, `host`, `project`) and clears `install_faults[host]`; failure sets `install_faults[host]`
  and returns `Error::Driver(reason)` (so `worker_start_failed` is told once, and the next pass retries).
- `app.rs`: `--mise <path>` (`JIDOKA_OUTPOST_MISE`, optional; absolute path required) and `--agent-tool kind=version` (repeatable, comma
  separated, `JIDOKA_OUTPOST_AGENT_TOOLS`). With no `--mise`, behaviour is today's, so existing deployments and tests are untouched.
- `agent.rs`: `verify_binary_flags` gains the agent-user parameter (the compiler lists the call sites); no other change there.

### 3. Contract and Factory (`api/protocol/main.tsp`, then `just api`)

- New wire Event `ToolsInstalled { kind: "tools_installed"; scope: "agents" | "project"; host?: string; project?: string; tools: string[];
  duration_ms: int64 }`, added to `EventBody`; `HostFault` gets `project?: string`. Regenerate `crates/protocol` (committed; `api-check`
  is in the gate).
- `factory-cli/src/service.rs::kind()` gets the arm; `drive.rs::note` needs no arm (Events are recorded, nothing reads them yet).
  `faults::host_faulted` passes `project` (when present) as the alerted Project to `report_failure`, which is what `events.md` already
  promises ("a mise configuration that cannot install a tool also has its Alert in that Project's inboxes").

### 4. Docs (same change)

- `CONTEXT.md`: add **Toolchain** (the mise configuration and lock the Outpost owns outside every Worktree and pins its Agents' binaries
  with; _Avoid_: environment, image).
- `docs/work.md` Tools bullets: install runs from the Outpost as the agent user, not in the Worker's terminal (see Unsure 3); the
  Toolchain's versions come from the Outpost's arguments until the Factory's layers carry them. `docs/architecture.md`: say what is built
  and keep "Not built" for the layers rendering and the install timeout. `docs/events.md`: the `tools_installed` Event and
  that a toolchain/install fault is a `host_fault` with the tool/file in its reason. `docs/self-hosting.md` §4 and
  `deploy/install-outpost.sh` / `outpost.env` example: set `JIDOKA_OUTPOST_MISE`. ADR 0011 is not edited.

## Tests (all in the gate: no network, no real mise, each under 5 s)

A fake `mise` shell script in a tempdir (logs its argv and environment to a file; `install` creates fake agent binaries that answer
`--help` with chosen flags; `which`, `ls --json` print canned output; a switch makes `install` fail with a mise-style error).

- `outpost-cli/tests/toolchain.rs`: `render` output (pins, lockfile, no repository input); `provision` ok: absolute paths, the config file and
  data dirs are under `dir`, the logged environment holds none of a planted `FORGE_TOKEN`/`JIDOKA_*` secret; missing `--help` flag →
  fault naming kind and flag, kind dropped; failed install → fault naming the tool; `install_project` ok (env cleared, cwd is the
  Worktree, no `MISE_GLOBAL_CONFIG_FILE`), failure names tool and file, versions and duration in the result.
- `outpost-cli/tests/skeleton.rs` (or a new `provision.rs`, beside its fake driver): with a toolchain, `advertise` lists exactly the
  provisioned kinds (claude, codex, pi, agy); the `Open` the driver gets has an absolute `argv[0]` even with a decoy `claude` first on
  `PATH`; a kind that failed to provision is not advertised and a start for it is `worker_start_failed`, not a `PATH` start; toolchain and
  install failures give `host_fault` then (after a good run) `host_clear`; `tools_installed` Events have scope, versions, duration.
- Factory (`tests/drive.rs`, `tests/service.rs`): `tools_installed` is accepted and recorded; a `host_fault` with `project` alerts that
  Project's inboxes as well as the Outpost's; one without is unchanged.
- Existing `agent.rs` tests keep passing with the extra parameter; `just ci gate` (coverage floor 90% per function, CRAP) — keep
  `toolchain.rs` functions small so the floor holds.
- Manual, not in the gate (mise 2026.12.3 is on this machine): one real run for the Unsure items below.

## Out of scope

Factory-rendered Toolchain (new wire field, layers, UI); mise as a tool of CI; installing mise itself; Freehand provisioning; an install
timeout; per-Project install caching; the `mise.toml`-trust or safe-mode switches (ADR rejects them); serving a `read_only` Role differently.

## Unsure (the Coordinator or a person may overrule)

1. **Where the pins come from.** ADR says rendered from the Factory's configuration layers; nothing carries that to an Outpost today. This
   plan reads them from Outpost arguments (default `latest`, frozen by the lock). Doing the Factory side is a wire and layers change of its own.
2. **Opt-in `--mise`.** "Automatically" could mean on whenever `mise` is on `PATH`; the research says to use an absolute path and not trust
   `PATH`, and turning it on by discovery would change every existing deployment. Chosen: explicit.
3. **Project install is not "in the Worker's own terminal through the driver"** (`work.md` says so). That route cannot report which tool
   and file failed without scraping the screen, and a failure would be an exited terminal rather than a Failure. The plan keeps the security
   point of that sentence (agent user, cleared environment) by running it from the Outpost the way `teardown.rs` runs commands; the sentence
   is rewritten accordingly. If the driver route is wanted, the wrapper `sh -c 'mise install && exec "$@"'` plus an exit-code
   convention replaces §2(d) and a Failure would lose its tool/file detail.
4. **Toolchain installs as the Outpost user**, binaries world-executable and not writable by the agent user, so a Worker cannot swap a pinned
   binary; only `--help` and the Agent itself run as the agent user. `--agent-user` unset means one user, as for every other agent-side command.
5. **Unverified mise facts** to check once with the real mise: the exact switches that stop it reading config outside `dir` (ceiling
   paths, `/etc/mise`, the user's global); that `mise install` with `lockfile = true` writes `mise.lock` for `latest`; the binary name
   `mise which` gives for `aqua:google-antigravity/antigravity-cli` (`agy`?); the wording of install errors the tool/file extraction relies on.
6. **No install timeout**: a hung `mise install` blocks the pass (as a hung git clone does today); mise's own HTTP timeouts apply.
7. The pass is sequential, so installs never overlap in one Outpost; two Outposts sharing a user and data dir are safe by mise's file lock.
