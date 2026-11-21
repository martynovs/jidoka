# mise for the Agents' binaries and for environment variables on Hosts

Research date 2026-11-21. Terms are in [`CONTEXT.md`](../../CONTEXT.md); the Agent launch context is in [terminal drivers](./terminal-drivers.md), [agent-mcp-auth](./agent-mcp-auth.md), [agent-mcp-on-remote-hosts](./agent-mcp-on-remote-hosts.md) and [Pi](./pi-agent.md). Claims are cited, or marked **measured** (a command I ran, scripts and logs under `tmp/mise-spike/`, git-ignored), **documented** (mise's own docs say so, not run by me), **inference** (my reasoning) or **unverified**.

| Subject | Version and date |
|---|---|
| mise | **2026.11.12**, GitHub release `v2026.11.12` published 2026-11-21T11:26Z, commit `52087a7` (<https://github.com/jdx/mise/releases/tag/v2026.11.12>). I ran the macOS arm64 release binary (`mise --version` prints `2026.11.12 macos-arm64 (2026-11-21)`); its sha256 `87b2bd5a…d412` equals the line in the release's `SHASUMS256.txt` (`shasum -a 256`). The minisign signature of that file was not checked. |
| mise docs | The `docs/` tree and `registry/` of tag `v2026.11.12`, shallow-cloned 2026-11-21 to `tmp/mise-spike/src/` (the source of <https://mise.jdx.dev>; the live site was not compared page by page, unverified). Doc links below point to the site. |
| Claude Code | 2.1.330, GitHub release 2026-11-20T22:32Z; docs <https://code.claude.com/docs/en/setup.md> and `env-vars.md`, fetched 2026-11-21 |
| Codex CLI | `rust-v0.171.0`, release 2026-11-20T00:44Z; docs <https://developers.openai.com/codex/config-reference.md> and `cli.md`, fetched 2026-11-21 |
| Pi | 1.6.0, release 2026-11-20T11:35Z; docs shipped in the 1.6.0 tarball (`docs/cli.md`) and <https://raw.githubusercontent.com/earendil-works/pi/v1.6.0/packages/coding-agent/docs/environment-variables.md> |
| Host used | macOS 26.5 arm64, with `HOME`, `XDG_*` and the four `MISE_*_DIR` variables pointed into `tmp/mise-spike/r2/`. No Linux Host, no SSH was used. |

## Summary

**Recommendation (inference).** Use mise to provision and pin the three Agents, but only in this shape: a Host-wide toolchain file and `mise.lock` that the Outpost owns outside every worktree; `mise install --locked` run by the Outpost before a Worker starts; and every launch through the absolute path `~/.local/bin/mise x` with the repository's configuration switched off (`MISE_IGNORED_CONFIG_PATHS=<worktree>`, `MISE_SAFE=1`, `MISE_NO_HOOKS=1`). Use mise's environment features only for non-secret values (the credential file's path, the MCP port); mise cannot keep a secret from the Agent and must not carry one.

**Why.** All three Agents install from a GitHub release asset whose sha256 mise records in a lockfile and checks on every download (measured, 5 of 5 recorded checksums equal GitHub's own asset digest); installs are idempotent, non-interactive and safe for concurrent callers (measured); `mise x` replaces itself with the Agent, so the process id is stable (measured). The price is a ~58 MB tarball per Host and one real hazard: **by default `mise x` silently trusts and runs the config of the repository it is started in** (measured: template `exec()`, `_.source`, `preinstall`, tool `postinstall`, a `[deps]` command and a `PATH` shadow of `pi` all ran with no prompt and no TTY). Section 4 shows which switches close that; without them, mise must not be started in a worktree.

**Conditions that would change it.** The Hosts forbid the ~58 MB binary or the egress mise needs (GitHub, `mise-versions.jdx.dev`); a hands-on test shows an Agent's built-in updater fights a mise-installed binary (section 1.6); or the owner prefers a ~100-line pinned-download routine in the Outpost (section 6), which has the same checksum guarantee and no repository-config attack surface. Shortest hands-on list is in section 7.

## 1. Installing the Agents and helper tools

### 1.1 Backends that carry the three Agents

From `registry/claude.toml`, `codex.toml`, `pi.toml` at the tag (<https://github.com/jdx/mise/blob/v2026.11.12/registry/claude.toml>, same for `codex.toml`, `pi.toml`) and `mise registry` (measured):

| Agent | Backends in the registry, first is the default | What the default installs |
|---|---|---|
| Claude Code (`claude`) | `aqua:anthropics/claude-code`, `http:claude` | GitHub release asset `claude-<os>-<arch>[-musl].tar.gz` (153 MB darwin-arm64, 165 MB linux-x64 for 2.1.330, GitHub API `size`). The `http:claude` fallback reads Anthropic's bucket and takes each sha256 from the release `manifest.json`. The npm package `@anthropic-ai/claude-code` (bin `claude.exe`, per-platform optional dependencies, `postinstall: node install.cjs`, npm registry JSON) is reachable with an explicit `npm:` key, not through the registry short name. |
| Codex (`codex`) | `aqua:openai/codex`, `npm:@openai/codex` | Asset `codex-package-<triple>.tar.gz` (the lockfile URL; its size was not measured, the plain `codex-aarch64-apple-darwin.tar.gz` is 111 MB), registry `bins = ["codex", "codex-code-mode-host"]` |
| Pi (`pi`) | `aqua:earendil-works/pi`, `github:earendil-works/pi`, `npm:@earendil-works/pi-coding-agent` | `pi-<os>-<arch>.tar.gz` (45 MB darwin-arm64, 56 MB linux-x64): a standalone Mach-O that **runs with no Node on `PATH`** (measured: `env -i PATH=/usr/bin:/bin … mise x -- sh -c 'command -v node; pi --version'` printed `no node on PATH` and `1.6.0`). The npm route needs Node 22.19+ ([Pi research](./pi-agent.md)). |

The same backend families cover helper tools: `aqua:` and `github:` for single binaries (`jq`, `ripgrep`, `age` all installed here), `http:` for a URL, `npm:` (installed by mise's embedded aube; lifecycle scripts of dependencies do not run unless approved with `allow_builds`, <https://mise.jdx.dev/dev-tools/backends/npm.html#build-scripts-and-supply-chain-checks>), `pipx:`/`pypi:`, `cargo:` (compiles, so it runs `build.rs`), `ubi:` (deprecated: mise's `AGENTS.md` says no new registry entries), `asdf:`/`vfox:` plugins (run plugin scripts). Backend guide: <https://mise.jdx.dev/dev-tools/backends/>.

### 1.2 Pinning, lockfile, checksums

- **Pin.** `[tools] pi = "1.6.0"` (exact) or `mise x claude@2.1.329 -- …`. A prefix or `latest` is re-resolved; an exact version and a lock entry are not subject to the release-age cutoff ([security: minimum release age](https://mise.jdx.dev/security.html#minimum-release-age)).
- **Lockfile.** With `MISE_GLOBAL_CONFIG_FILE=<dir>/config.toml` and `[settings] lockfile = true`, `mise lock --global --platform linux-x64,linux-arm64,macos-arm64` wrote `<dir>/mise.lock` (the lock sits beside the config file, always named `mise.lock`; documented rule at <https://mise.jdx.dev/dev-tools/mise-lock.html#which-lockfile-a-tool-uses>) in 1.6 s with no download (measured). Format `lockfile_version = 4`; per tool and platform: `url`, `checksum = "sha256:…"`, `checksum_source = "mise-versions"` for the three Agents. The recorded checksums of `claude@2.1.329` (linux-x64, macos-arm64), `codex@0.171.0` (linux-x64 musl, macos-arm64) and `pi@1.6.0` (macos-arm64) equal the `digest` field GitHub's API shows for the same asset (5 of 5 compared; `curl …/releases/tags/<tag> | jq '.assets[].digest'`); the other lock entries were not compared.
- **Where the checksum comes from.** For GitHub-hosted tools `mise lock` takes it from <https://mise-versions.jdx.dev> (a cache run by mise's author) rather than the vendor, and marks it `checksum_source = "mise-versions"` ([lock docs, Checksums](https://mise.jdx.dev/dev-tools/mise-lock.html#checksums)); on a later real download mise compares the bytes with the recorded value. So the first `mise lock` is the trust anchor: lock on the Outpost's machine, compare against the vendor (GitHub `digest`, Claude's signed `manifest.json`/`SHASUMS256.txt.sig`), commit the result (inference).
- **Provenance.** `mise tool claude|codex|pi` prints `Security: checksum (sha256)` only, and `mise lock --check` shows `checksum only` for every entry (measured): none of the three publishes an attestation or signature that the aqua recipe verifies. mise verifies cosign, minisign, SLSA and GitHub attestations itself where a recipe declares them ([security: download verification](https://mise.jdx.dev/security.html#download-verification)); Claude Code's own GPG-signed manifest ([setup: binary integrity](https://code.claude.com/docs/en/setup.md)) is not used by the `aqua:` route.
- **Locked mode.** `mise install --locked` or `MISE_LOCKED=1` fails instead of resolving: `ripgrep@14.1.1 is not in the lockfile`, exit non-zero (measured); it applies to project, global and system scopes by default and to tools named on the command line ([lock docs, strict mode](https://mise.jdx.dev/dev-tools/mise-lock.html#strict-lockfile-mode)). `mise lock --check` is read-only and exits non-zero when the lock is behind the config (measured; lockfile unchanged afterwards). A locked install is not an offline install (same page).
- **Release age.** The default 24-hour `minimum_release_age` held `latest` back: `mise latest claude` printed 2.1.329 while 2.1.330 had been published about 21 hours earlier, and `mise latest claude --minimum-release-age 0s` printed 2.1.330 (measured, 2026-11-21 19:41Z).

### 1.3 Running `mise install` unattended

- Non-interactive and idempotent (measured, stdin `/dev/null`): first `mise install --locked` of `pi@1.6.0` took 6.3 s (48.1 MB at ~13 MB/s, then extract), the second 0.06 s with `already installed`. Progress bars go to stderr even without a TTY. `mise install --dry-run-code` exits 1 when anything needs installing (measured), `mise ls --json` reports `installed: true|false` per tool (measured, one `jq` pass gives a Host probe).
- Footprint (measured): `installs/pi/1.6.0` 106 MB, `jq` 0.8 MB, cache 3.9 MB. Claude Code and Codex installs were not run (153 MB and 111 MB downloads; I judged them not small); timings for them are inference (tens of seconds).
- Where it installs: `MISE_DATA_DIR/installs/<tool>/<version>/` (default `~/.local/share/mise`), cache `MISE_CACHE_DIR`, state and trust records `MISE_STATE_DIR` ([directories](https://mise.jdx.dev/directories.html)). It is per OS user, so every Worker on a Host as the same user shares one installs tree.
- Needs outbound HTTPS to GitHub (release assets, and the API when `mise-versions.jdx.dev` fails), `mise-versions.jdx.dev`, and for `http:claude` the Google bucket; `npm:` needs the npm registry (documented, [GitHub tokens](https://mise.jdx.dev/dev-tools/github-tokens.html)). Anonymous GitHub API rate limits apply when the versions host fails; mise can also read a token that `gh`, `glab` or `fj` stored on the Host (same page, "CLI logins"), which is another credential mise may use on its own.

### 1.4 Concurrency

Four `mise install ripgrep@14.1.1` processes started at once (shared data dir, no TTY): all four exited 0; one installed, three waited about 2.5 s and logged `already installed` (measured). The mechanism is an `fslock` file under `MISE_CACHE_DIR/lockfiles/<hash>` (`crates/mise-util/src/lock_file.rs`, read at the tag). Open issue class: [#15752](https://github.com/jdx/mise/issues/15752), `npm:` tools failed under concurrent installs when a `node` dependency was installed by a sibling process; closed 2026-11-17, so it is fixed in or before 2026.11.12 only if the fix was released first (unverified); the Agents' default routes are not `npm:`. Inference: serialize `mise install` per Host in the Outpost anyway (one install at a time per Host), which also gives one Event stream.

### 1.5 Offline, mirrors, drift

- `MISE_OFFLINE=1` (setting `offline`): installed tools still run (`MISE_OFFLINE=1 mise x -- pi --version` printed `1.6.0`, measured); installing a missing version fails fast with a clear error and a non-zero status (`failed to read GitHub release … from mise-versions.jdx.dev`, measured). A dead `HTTPS_PROXY` had no effect (mise still downloaded), so I could not cut the network another way; whether a plain `mise x` of an installed, locked tool makes any request is therefore **unverified** (the docs say shims and activation use `prefer_offline`).
- Mirror: `[settings.url_replacements]` rewrites release metadata and download URLs; it does not change asset selection or checksums ([URL replacements](https://mise.jdx.dev/url-replacements.html)). Rerouting `https://api.github.com/` also disables mise-versions for attestations (same page). Not run here.
- Known upstream issue: [#15676](https://github.com/jdx/mise/issues/15676) (closed 2026-11-13): `mise-versions.jdx.dev` stopped updating `codex`, `latest` resolved to 0.163.0 and `mise lock --bump` proposed a downgrade. An exact pin plus a lockfile avoids it.

### 1.6 Self-update of an Agent versus a pinned install

- mise's position: a tool's built-in updater "doesn't know about mise's install directory", so it either overwrites `installs/<tool>/<version>/` (the directory then names one version and holds another) or installs a second copy mise does not manage; authors should detect a mise install and update through `mise upgrade --global <tool>` and restart with `mise x -- <tool> <resume args>` ([self-updating tools](https://mise.jdx.dev/dev-tools/self-updating-tools.html)). Whether Claude Code, Codex or Pi implement that: unverified.
- Switches that make an Agent stop updating itself (all non-secret, all documented): Claude Code `DISABLE_UPDATES=1` (blocks background and manual updates; `DISABLE_AUTOUPDATER=1` blocks only the background check) in the environment or `settings.json` `env` ([setup](https://code.claude.com/docs/en/setup.md), [env-vars](https://code.claude.com/docs/en/env-vars.md)); Codex `check_for_update_on_startup = false` ([config reference](https://developers.openai.com/codex/config-reference.md)), also settable per run as `-c check_for_update_on_startup=false` (the `-c` form is from [agent-mcp-auth](./agent-mcp-auth.md)); Pi `PI_SKIP_VERSION_CHECK=1`, `PI_OFFLINE=1`, and `PI_SELF_UPDATE_COMMAND` for `pi update` (Pi 1.6.0 `docs/cli.md` shows `mise use -g npm:{packageName}@{version}` as the example).
- Not tested: what each Agent does when its binary sits in mise's installs directory and it is not told to stay still (Claude Code's native updater manages `~/.local/bin/claude`, per the setup doc).

### 1.7 Installing mise itself

`curl -fsSL https://mise.run | sh` installs `~/.local/bin/mise`, checks the archive against `SHASUMS256.txt` from GitHub Releases, honours `MISE_VERSION` and `MISE_INSTALL_PATH`, and does not edit shell startup files; only the `mise.run/zsh|bash|fish` endpoints append activation ([installing mise](https://mise.jdx.dev/installing-mise.html#mise-run)). The linux-x64 release tarball is 58 MB (GitHub API `size`); the bare binary asset is 183 MiB for linux-x64 glibc and 138 MiB on macOS arm64 (the file I ran is 145,004,064 bytes). The Outpost can instead upload the release asset itself and compare its sha256 with `SHASUMS256.txt` (which I did for macOS). Not run over SSH.

## 2. Running an Agent through mise on a remote Host

- **The PATH problem.** mise's docs state it directly: `mise activate` runs from an interactive startup file and a script or CI job "never show[s] a prompt. Run commands with `mise exec -- <command>`" ([troubleshooting](https://mise.jdx.dev/troubleshooting.html#mise-activate-doesn-t-work-in-profile-bash-profile-zprofile)); `mise exec` "needs `mise` on `PATH`, but no activation or shim directory" ([shims](https://mise.jdx.dev/dev-tools/shims.html#neither-shims-nor-path)); the installer's directory "does not need to be on `PATH`" ([installing](https://mise.jdx.dev/installing-mise.html#mise-run)). mise's own agent guide says the same for coding agents and adds that the installer "can leave `~/.local/bin` off the `PATH` of a shell that does not run `mise activate`", so write the absolute path ([agents](https://mise.jdx.dev/agents.html), `docs/agents.md`). **Consequence (inference):** the finding that `claude` and `~/.local/bin` are not on a bare ssh PATH is solved by invoking `~/.local/bin/mise x -- claude …` by absolute path; the Agent's directory then comes from mise, not from the profile. Measured on a bare environment (`env -i PATH=/usr/bin:/bin`), not over a real SSH session.
- **Shims versus `mise x`.** Shims resolve a tool from the directory the command runs in ([agents](https://mise.jdx.dev/agents.html#worktrees): a worktree is "the likelier trap", `No version is set for shim`) and give a project's `[env]` only to the program they launch. Measured: a shim run inside a worktree with an untrusted `mise.toml` that has `[env]` fails with `Config files … are not trusted` (exit status not captured), for any tool. `mise activate` never runs in a non-interactive shell. For jidoka: shims add nothing over `mise x` and add the worktree dependence (inference).
- **What `mise x` sets** (measured, `env -i`): the `[env]` entries of the loaded configs; the tool directories (and `_.path`) prepended to `PATH`; `__MISE_DIFF` (an opaque marker); and everything the caller had, including any `MISE_*` variables, unchanged. It then `exec`s the command: the child kept the caller's pid and the exit code passed through (`exit 7` gave 7; `SIGTERM` gave 143). Overhead about 35 ms per launch (10 runs: 220 ms through `mise x -- pi --version` against 185 ms direct).
- **Missing tool.** `mise x` installs missing tools first unless `exec_auto_install` or `auto_install` is off ([exec](https://mise.jdx.dev/cli/exec.html)). With auto-install off and the tool absent, mise warns `… is not installed and auto-install is disabled, so mise looks for rg on PATH instead` and **runs whatever `rg` the inherited PATH has** (measured: Homebrew's ripgrep 15.2.0 instead of the requested 12.1.1). So check installation beforehand and do not rely on that warning (inference).
- **No config.** `MISE_NO_CONFIG=1 mise x -- cmd` loads nothing, including the global file, and runs `cmd` with the inherited environment, exit 0; an unknown command prints `couldn't exec process: No such file or directory`, exit 1 (measured).

## 3. Environment handling

### 3.1 What mise offers, with what I ran

| Feature | Behaviour | Source |
|---|---|---|
| `[env]` | Strings and integers; `false` unsets; `{ default = … }`, `{ required = true }`; values are Tera templates plus `$VAR` expansion; `tools = true` resolves after tools load | <https://mise.jdx.dev/environments/> |
| `_.file` | dotenv, JSON, YAML, TOML by extension; globs; `find_up`; `redact`; SOPS-encrypted JSON/YAML/TOML decrypted on load | same |
| `_.source` | Runs a bash script and takes its exports; **never runs in safe mode, even from global config** | same |
| `_.path` | Entries go ahead of tool paths (a `PATH` key in `[env]` is ignored) | same |
| `mise set K=V`, `mise unset`, `mise env [--json\|--dotenv\|-s bash]` | Edit `[env]` of the nearest config (`--path`/`-g`/`-E` choose another file); `mise env` prints real values, including decrypted and redacted ones | same; `mise env --json` measured |
| `MISE_ENV` / `-E` profiles | `mise.<env>.toml` per directory, or `config.<env>.toml` in the global directory. Measured: `MISE_ENV=w1` with `r2/config/config.w1.toml` set `JIDOKA_WORKER=w1` and overrode `JIDOKA_MCP_PORT`; `-E w1` the same | <https://mise.jdx.dev/configuration/environments.html> |
| Templates | `{{ env.X }}`, `get_env(name=…, default=…)`, `exec()`. Measured in a global config: `A="{{ env.JIDOKA_WORKER_DIR }}/cred"` rendered `/run/jidoka/w1/cred` | <https://mise.jdx.dev/templates.html> |
| Hierarchy | System `/etc/mise`, then global `~/.config/mise`, then every directory from the root down to the current one (nearer wins), then `config.override.toml`; per section: `[env]` per variable, `[tools]` per tool (the nearest entry replaces the whole entry) | <https://mise.jdx.dev/configuration.html#configuration-hierarchy> |
| File names per directory | `mise.local.toml` beats `mise.toml`; `.mise.toml`, `mise/config.toml`, `.mise/config.toml`, `.config/mise.toml`, `conf.d/*.toml`, `.tool-versions` | <https://mise.jdx.dev/configuration.html#mise-toml> |

### 3.2 Which processes see mise-provided variables

[Documented](https://mise.jdx.dev/environments/#using-environment-variables): the command of `mise exec`; a task of `mise run`; a shell where mise is activated; the program a shim launches (and its children); the shell of `mise en`. Measured consequence: the Agent process and every descendant (its shell tool, its MCP bridge, hooks, subagents) inherit them; a sibling terminal or the driver's server does not. `mise x` leaves no mise process holding them because it `exec`s (measured pid check; [sandboxing](https://mise.jdx.dev/sandboxing.html#environment-variables) says the same). mise reads `MISE_*` before it loads `[env]`, so `[env]` cannot change mise's own behaviour ([environments](https://mise.jdx.dev/environments/#mise-variables)).

### 3.3 Reading configuration and encrypted values from a path outside the worktree, chosen per run

All measured with fake canary values, files in `tmp/mise-spike/exp4/` outside the test worktree:

| Mechanism | Per-run selector | Result |
|---|---|---|
| A whole config file | `MISE_GLOBAL_CONFIG_FILE=/abs/worker.toml` | Loaded as the only global config; no `MISE_ENV` variants and no `config.override.toml` are loaded beside it (documented, <https://mise.jdx.dev/configuration.html#global-config>) |
| A config directory with variants | `MISE_CONFIG_DIR=/abs/dir` plus `MISE_ENV=w1` | `config.toml` + `config.w1.toml` merged (measured) |
| A dotenv file | `MISE_ENV_FILE=/abs/worker.env` (setting `env_file`: "an absolute path loads that one file") | `CANARY_DOTENV` arrived in the child (measured) |
| An age-encrypted value | value `{ age = "…" }` in the file, decrypted with the key named by `MISE_AGE_KEY_FILE=/abs/age.txt` or by `[settings] age.key_file` in the file, or by `MISE_AGE_KEY` (the key itself) | Decrypted into the child's environment (measured) |
| SOPS file | `_.file = "/abs/x.env.json"` plus `MISE_SOPS_AGE_KEY_FILE` | Documented ([sops](https://mise.jdx.dev/environments/secrets/sops.html)); not run |

A global config file is trusted by path, so none of these needs `mise trust` (documented, [security](https://mise.jdx.dev/security.html)); a non-global file passed with `mise set --path` did need `mise trust` (measured). A per-Worker environment file can therefore sit next to the credential file, in the same `0700` directory, as a dotenv file passed through `MISE_ENV_FILE` (inference: this is the simplest of the five).

### 3.4 Secrets support, maturity and limits

- **`redact`** (variable option, `redactions = ["*_TOKEN"]` patterns) only masks values in output mise captures: `mise run` task output, its own logs, the value column of `mise set`. It "does not encrypt anything, and the programs mise starts still receive the real values"; it does not cover `mise exec` output or `mise env` ([redaction](https://mise.jdx.dev/environments/secrets/#redaction)).
- **age values** are **experimental** (needs `experimental = true`): `mise set --age-encrypt --prompt NAME` writes `NAME = { age = "<base64>" }`; recipients default to `~/.config/mise/age.txt` and `~/.ssh/id_ed25519`/`id_rsa`; identity lookup order starts with `MISE_AGE_KEY`, then `age.identity_files`, `age.key_file`, `~/.config/mise/age.txt`, SSH keys; decryption is strict unless `age.strict = false`; redacted in task output by default ([age](https://mise.jdx.dev/environments/secrets/age.html)). Measured: encrypt, then `MISE_AGE_KEY_FILE` decrypt works from outside the worktree; the key in `[settings] age.key_file` keeps the key's path out of the child's environment, while `MISE_AGE_KEY_FILE` and `MISE_AGE_KEY` stay in it.
- **SOPS** files are not marked experimental. mise decrypts age-encrypted SOPS files itself; KMS, Vault or PGP need the `sops` CLI (`sops.rops = false`), which cannot read TOML ([sops](https://mise.jdx.dev/environments/secrets/sops.html)). Not run here.
- **fnox / `[secrets]`** is **experimental**: values go only to tasks that list them and to `mise x --secrets NAME`; a config whose tasks list `secrets` always needs trust, and safe mode refuses secrets ([secrets overview](https://mise.jdx.dev/environments/secrets/), [exec](https://mise.jdx.dev/cli/exec.html)). Not run here.
- The environment cache never stores an environment that includes age values, sops files or redacted values ([security: secrets](https://mise.jdx.dev/security.html#secrets)).

### 3.5 What mise does not protect

- A decrypted or plain value in the Agent's environment is readable by any process of the same user: **measured on macOS**, `ps eww -p <pid>` of a `jq` started through `mise x` printed the decrypted `CANARY_AGE=fake-canary-value-123` (a SIP-protected system binary such as `/bin/sleep` hides its environment; a user binary does not). On Linux the same holds through `/proc/<pid>/environ`, readable by the same user ([proc_pid_environ(5)](https://man7.org/linux/man-pages/man5/proc_pid_environ.5.html); not run here).
- The Agent's shell inherits it (Pi's `bash` tool environment is `{...process.env}`, [Pi research](./pi-agent.md) section 2; Codex's shell policy defaults to inheriting everything, [agent-mcp-auth](./agent-mcp-auth.md) section 2). `redact` and age at rest do not change that. mise's own docs say its environment filter "does not hide variables that other processes hold" ([sandboxing](https://mise.jdx.dev/sandboxing.html#environment-variables)).
- **Reading of the owner's rule "no secret in the environment" (inference):** with mise it means mise-provided variables carry only values that may be read by the Agent: a path, a port, a Worker id, an update-off flag. A secret never goes into `[env]`, an age/sops/fnox value, `MISE_AGE_KEY`, `MISE_GITHUB_TOKEN` or the Outpost's own environment when the Agent is started. Encryption helps only for a value that mise itself needs at install time, which the Agents do not.
- What mise can do for the rule: `mise x --allow-env 'JIDOKA_*'` (or `--deny-env`) filters what the Agent receives. Measured: with `FORGE_TOKEN` set in the caller, the child saw only `COLORTERM HOME JIDOKA_MCP_PORT LANG PATH PWD SHELL SHLVL TERM USER _`; `FORGE_TOKEN`, all `MISE_*`, `__MISE_DIFF` and an undeclared `CANARY_AGE` were gone ([sandboxing: environment](https://mise.jdx.dev/sandboxing.html#environment-variables)). Over-filtering will also drop `SSH_AUTH_SOCK`, `GIT_*` and proxy variables that the Agent may need (inference); filter by allow-list only after listing those.

## 4. mise in a worktree of an untrusted repository

### 4.1 Trust model

[Documented](https://mise.jdx.dev/security.html#configuration-trust): project config that can run code needs trust; a `mise.toml` loads without trust only if it has no template syntax and contains just `min_version`, `[tools]` entries that are plain version strings, and `[tasks]` without `secrets`. `[env]`, `[hooks]`, `[settings]`, tool option tables and `include` need trust, and the `[settings]` of an untrusted config are ignored. Global and system config are trusted by path. A repository's `.miserc.toml` never needs trust (it can add environments and filenames, not drop a global baseline), `mise.lock` in an untrusted repo only pins.

What happens per command (the answer to "does `mise x` refuse, prompt or ignore"):

| Command, untrusted repo config that needs trust | No TTY | TTY | Evidence |
|---|---|---|---|
| `mise x`, `mise exec`, `mise run`, `mise install`, `mise watch` | **Does not ask, records trust and runs the config** | same | Documented as "implicit trust" ([security](https://mise.jdx.dev/security.html#implicit-trust)); measured: ran `_.source`, template `exec()` and the `preinstall` hook; `mise trust --show` then said `trusted` |
| `mise env`, `mise ls`, `mise config ls`, `mise which`, a shim | **Error `Config files in … are not trusted`, nothing executed** | Prompt Yes/No/All (documented; no TTY test) | Measured for `env`, `ls` (exit 1), and `config ls`, `which`, a shim (error text; exit status not captured) |
| Shell activation (`hook-env`) | Skips the config and warns | same | Documented |
| Any of the above with `CI` set, or `MISE_YES=1` | Trusts and runs | same | Documented; measured with `CI=1 mise env` and `MISE_YES=1 mise env`: `PWNED_SOURCE`, `PWNED_TEMPLATE` created |
| `MISE_PARANOID=config` (global-only setting; `MISE_PARANOID=1` also works as an env var) | Refuses every project file, even a tools-only `mise.toml`; `--yes`, `CI` do not help | prompts | Measured: `mise x` exit 1 even with `MISE_YES=1`; a refusal blocks the Worker launch, so pair it with ignoring the worktree |
| Trust persistence | Recorded by path in `MISE_STATE_DIR/trusted-configs/`, not by content (paranoid binds a hash); a linked worktree is trusted when the same path in the main checkout is | | Documented; trust record measured |

### 4.2 What a repository's configuration can make mise execute

"Default" is `mise x` with no switches; "safe" is `MISE_SAFE=1` ([safe mode](https://mise.jdx.dev/security.html#safe-mode): "stops that config from running code or changing the environment"); "ignored" is `MISE_IGNORED_CONFIG_PATHS=<worktree root>`. Markers are files the hostile fixture creates (`tmp/mise-spike/exp1`, `exp5`, `exp6`, `exp8`).

| Vector in the repo's `mise.toml` / `.mise.toml` | Trust needed? | Default `mise x` | Safe | Ignored | Evidence |
|---|---|---|---|---|---|
| `[env]` value with `{{ exec(command=…) }}` | yes | **ran** | refused | not loaded | measured `PWNED_TEMPLATE` |
| `[env] _.source = "env.sh"` (bash) | yes | **ran**, exported variable arrived | never runs | not loaded | measured `PWNED_SOURCE`, `CANARY_SOURCE=1` |
| `[env] _.path = ["bin"]` | yes | **ran**: repo `bin/pi` shadowed the pinned `pi` (`REPO-SHADOW pi`) | project `[env]` ignored (`1.6.0` ran) | not loaded | measured |
| `[hooks] preinstall` / `postinstall` | yes | **preinstall ran** when a tool installed | skipped | not loaded | measured `PWNED_HOOK_PREINSTALL`; `MISE_NO_HOOKS=1` stops hooks but not `_.source` or templates (measured) |
| `[hooks] enter / leave / cd`, `[[watch_files]]` | yes | not run (need `mise activate`) | skipped | not loaded | documented ([hooks](https://mise.jdx.dev/hooks.html)) |
| Tool option `postinstall`, `install_env` | yes | **ran** for a freshly installed tool | refused | not loaded | measured `PWNED_POSTINSTALL` (a tool already installed does not re-run it) |
| `[settings] experimental = true` + `[deps.x] run = …, auto = true` | yes | **ran before the command** | ignored | not loaded | measured `PWNED_DEPS` ([deps](https://mise.jdx.dev/dev-tools/deps.html)) |
| `[tools]` plain versions, e.g. `pi = "1.5.2"` | **no** | **silently replaced the pinned `pi`** (nearest file wins, per tool); also under `MISE_LOCKED=1` (the first run had written a `mise.lock` into the worktree) | **not stopped** (version resolution "keeps working") | not loaded | measured `1.5.2`; documented ([safe: what still works](https://mise.jdx.dev/security.html#what-still-works)) |
| Backends named by the repo (`asdf:`, `vfox:`, `cargo:`, `npm:`) | tool tables yes, plain keys no | plugin scripts, `build.rs` and package installers run at install | asdf scripts and plugin installs refused; `cargo:` build scripts still run ("`mise install` can build a tool from source") | not loaded | documented; not run |
| `[plugins]` | yes | installs a plugin from a git URL (a community short name asks for confirmation; paranoid `plugins` refuses unregistered ones) | refused | not loaded | documented ([paranoid](https://mise.jdx.dev/paranoid.html#plugins)); not run |
| `[settings]` (mirrors, verification toggles, `url_replacements`) | yes | **applies after implicit trust** | ignored | not loaded | documented ("a repository cannot change mirrors … before you trust it"); not run |
| `include = ["git::…"]`, `[bootstrap]`, `[dotfiles]`, `[daemons]`, `[wrappers]` | yes | `include` fetched; the others act only on their own commands or shims/activation | ignored | not loaded | documented |
| `[tasks]` | no, unless templates/`secrets` | not run by `mise x`; run by `mise run`, task hooks | refused | not loaded | documented |
| `.miserc.toml` | **never** | can select `env = ["evil"]`: `mise.evil.toml` was loaded (`REPO_EVIL=profile`); cannot clear `MISE_IGNORED_CONFIG_PATHS` | partly | cannot undo it | measured |
| `.tool-versions`, `.nvmrc` | no (unless `path:` or templates) | pins a version | | not loaded | documented |
| `mise.lock` in the repo | no | pins versions and checksums only, until trusted | | not loaded | documented |

Also measured: with `[settings] lockfile = true` in the global config, `mise x` in a worktree with a `[tools]` file **wrote `mise.lock` into the worktree** (`tmp/mise-spike/exp3/repo/mise.lock`), dirtying it.

### 4.3 How the Outpost isolates mise from the repository

| Switch | Effect, measured unless noted | Use |
|---|---|---|
| `MISE_GLOBAL_CONFIG_FILE=<outpost-owned>` | The Outpost's toolchain loads; **project config still loads** (documented: it does not hide project config) | needed, not sufficient |
| `MISE_IGNORED_CONFIG_PATHS=<worktree root>` (environment variable, read before any config; a repo's `.miserc.toml` with `ignored_config_paths = []` could not undo it) | Nothing under the worktree loads, including `sub/deeper` configs, `.miserc` environments and `mise.local.toml`; the global config still loads; `mise config ls` lists only the global file | **the primary control** |
| `MISE_SAFE=1` | No project code runs; `[tools]` overrides still resolve | second layer; not alone |
| `MISE_PARANOID=config` (also global-only as a setting) | Refuses any project file that does load; combined with the ignore it ran cleanly (case M) | optional third layer: a failure instead of a silent load |
| `MISE_NO_HOOKS=1` | Hooks off; `_.source` and templates not affected | cheap extra |
| `MISE_NO_CONFIG=1` | Loads nothing, including the global file: no `[env]`, no lockfile, tools only from `TOOL@VERSION` arguments | too blunt |
| `MISE_CEILING_PATHS=<worktree>` | Hides the worktree root's own file but **not** nested ones (`SUB_ENV=sub` still loaded from `sub/`) | do not rely on it |
| `MISE_CONFIG_DIR`, `MISE_SYSTEM_CONFIG_DIR` | Move the global and system config; do not hide the project | not an isolation control |
| `mise trust --ignore` per path | Documented: the config never loads | per worktree bookkeeping, not tested |
| `MISE_DISABLE_BACKENDS=asdf,vfox,…` | Documented setting `disable_backends`; not run | defence in depth |

Combined (case N): `MISE_SAFE=1 MISE_IGNORED_CONFIG_PATHS=<repo> mise x --allow-env 'JIDOKA_*' -- …` ran with no marker created. An Agent that later runs `mise` itself inside the worktree is a separate decision: if `MISE_*` variables are filtered out of its environment, its own `mise run test` uses normal trust rules, which is the Agent's act under its own permission model (inference). Note the Outpost's own repository (jidoka) may have a `mise.toml` that the Agent needs; ignoring it for the launcher does not prevent the Agent from using it later.

## 5. Design for jidoka (inference)

**Where the definition lives.** A Host-wide toolchain owned by the Outpost, outside every worktree: `<outpost-dir>/mise/config.toml` and the `mise.lock` mise writes beside it, one directory per toolchain (the lock is always named `mise.lock`). The Outpost renders `config.toml` from jidoka's configuration layers (which Agent kinds and versions a Host offers; per-Project or per-Role layers choose among them) and does not read any file from the repository. The per-Worker launch names the pin explicitly, `mise x claude@2.1.329 -- claude …`, which mise checks against the lock ("tools named on the command line stay locked"). The lock is produced on the owner's machine (`mise lock --global --platform …`, `MISE_SAFE=1`), its checksums compared with the vendors', and shipped to Hosts with the config; Hosts never resolve versions.

**Ensuring the tools exist (before a Worker starts, without blocking others).**
1. `ensure_host_ready` checks the mise binary at the absolute path (pinned version and sha256, uploaded by the Outpost or via `mise.run` with `MISE_VERSION`).
2. Under one install at a time per Host: `mise install --locked` with the toolchain environment (timeout, stdin closed). Then `mise ls --json --global` and `mise which <tool>`; `mise lock --check` as a drift probe (read-only).
3. A missing or old tool, a checksum mismatch, an offline failure or a non-zero `--dry-run-code` is a **Failure of the Host** (subject Host, reason class: `toolchain_missing`, `toolchain_stale`, `toolchain_checksum`, `toolchain_offline`) with its Alert; Workers of other Agent kinds on that Host keep starting. A Worker that needs the tool shows a Wait naming that Failure; it never falls through to `PATH` (section 2).

**Launch command** (argv with no shell, driver supplies the working directory):
`~/.local/bin/mise x claude@2.1.329 -- claude --strict-mcp-config --mcp-config '<json>' --allowedTools 'mcp__jidoka__*'` with the environment `MISE_GLOBAL_CONFIG_FILE=<toolchain>/config.toml`, `MISE_ENV_FILE=<run>/w1/worker.env`, `MISE_IGNORED_CONFIG_PATHS=<worktree>`, `MISE_SAFE=1`, `MISE_NO_HOOKS=1`, `MISE_LOCKED=1`, `MISE_AUTO_INSTALL=0` (the tools were installed in step 2, so a miss is an error, not a `PATH` lookup; the missing-tool fall-through was measured only with `exec_auto_install` off, so verify the combination, section 7), and optionally `MISE_PARANOID=config`. Codex and Pi differ only in the Agent arguments ([agent-mcp-auth](./agent-mcp-auth.md) section 7, [Pi](./pi-agent.md) section 1). Because `mise x` execs, the pid the driver reports is the Agent's, which the process-tree checks in those documents rely on (inference).

**Variables to provide through mise (non-secret).** In `worker.env` (mode `0600`, in the Worker's `0700` directory next to the credential file): `JIDOKA_CRED_FILE=<path>`, `JIDOKA_MCP_PORT=<n>`, `JIDOKA_WORKER=<id>`. In the shared toolchain `[env]`: `DISABLE_UPDATES=1` (Claude Code), `PI_SKIP_VERSION_CHECK=1` and `PI_OFFLINE=1` (Pi). Codex takes `-c check_for_update_on_startup=false` in argv. No credential, token or key in either file, in argv, or in a `MISE_*` variable; the credential file's path is not a secret. `--allow-env` is optional and only after listing what the Host login legitimately provides.

**Updates and drift.** Move a pin by editing the layer, running `mise lock --bump <tool>` (`MISE_SAFE=1`, `minimum_release_age = "7d"` for ranges) on the owner's machine, reviewing the lock diff against vendor digests, shipping it, and letting the Outpost run step 2 per Host. Running Workers keep their binary (mise keeps an old version while a process runs from it, [self-updating tools](https://mise.jdx.dev/dev-tools/self-updating-tools.html)); new Workers get the new pin. `mise lock --check` and `mise ls --json` detect a Host that diverged from the layer. Exact pins avoid the stale-versions-host problem of #15676.

**Events for traceability** (names are placeholders): `HostToolchainChecked{host, mise_version, lock_sha256, tools[{name, version, installed, backend, checksum_source}]}`; `HostToolInstallStarted/Succeeded/Failed{host, tool, version, duration, error_class}` (stderr tail with no environment values); `WorkerAgentLaunched{worker, agent, resolved_version, binary_path, mise_version, lock_sha256, isolation:[names of the switches set], env_names:[names only, never values]}`; `HostToolchainDrift{host, expected, found}` and the refusal of a launch that fails the pre-check. Recording the sha256 of the lock and of the installed binary lets an audit tie a Job to the exact bytes it ran.

## 6. Limits, known issues, alternatives

**What mise does not give.** Any secrecy from the Agent (section 3.5); isolation between Workers (one installs tree, one user); a signature check for these three Agents (checksum only; the trust anchor is the first lock); per-host network filtering in its sandbox (`--allow-net` "not supported on any platform", documented; `--deny-net`, read and write limits exist via Seatbelt/Landlock, not run); any answer to an Agent's own updater beyond the switches in 1.6; fixes for older mise versions ("Fixes go into the latest release only", [security](https://mise.jdx.dev/security.html#reporting-a-vulnerability)). Known issues: #15676 and #15752 above; `latest` lags by 24 hours by design.

| | mise (this design) | Official install script, pinned (`claude.ai/install`, `chatgpt.com/codex/install`, `pi.dev/install.sh`) | `npm i -g` pinned | Outpost's own pinned download (inference) |
|---|---|---|---|---|
| Pin and checksum | Exact version; sha256 per platform in `mise.lock`; verified on download | Version argument per script (Claude: version or channel, [setup](https://code.claude.com/docs/en/setup.md)); checksum handling is the script's, three different ones | Version pin; integrity via the registry's lockfile only if you keep one; Claude's `postinstall` runs a script | Same sha256 as mise (GitHub `digest`), written by you |
| Idempotent, concurrent | Yes, measured | Per script, unverified | `npm` global installs race (unverified) | Yours to write (atomic rename into a versioned directory) |
| One interface for three Agents | Yes | Three scripts | Needs Node 22.19+ for Pi's npm route | Yes, one routine |
| Self-update | Switches per Agent; not tested together | The script's install is what the Agent's updater expects (Claude: `~/.local/bin/claude`) | Claude: updater runs the same in-place `npm` upgrade | Same switches |
| Non-login `PATH` | Absolute `~/.local/bin/mise`; `mise x` supplies the rest | Absolute path to the installed launcher | Absolute path or a prefix `bin` | Absolute path |
| Moving parts on the Host | ~58 MB mise binary plus the tools | Per-Agent installer and updater | Node and npm | None beyond the Agent |
| Repository-config attack surface | **Yes unless the Section 4.3 switches are set (and they must be on every launch)** | None | None | None |
| Extras | Lockfile format, platform mapping, templating, `[env]` profiles, `mise ls --json` probe | | | Only what you write |

Honest reading (inference): the owner has decided to use mise, and its lockfile, platform mapping and per-tool installers are real value; but everything mise adds for jidoka beyond a pinned download is also what makes a worktree dangerous when a switch is forgotten. The isolation switches belong in one function of the Outpost, covered by a test that runs a hostile fixture like `exp1` and asserts no marker file appears.

## 7. Recommendation and what still needs a hands-on test

**Recommendation.** Adopt mise as the installer and locker of Agent binaries, owned by the Outpost and kept outside worktrees; launch only through `~/.local/bin/mise x` with the repository's config ignored and safe mode on; carry only non-secret values through it. Conditions that would change this: Hosts that refuse the ~58 MB binary or its egress; a hands-on result that an Agent's updater overwrites or forks a mise-installed binary despite the off switches; mise releasing a change that makes `MISE_IGNORED_CONFIG_PATHS` or `MISE_SAFE=1` weaker (re-run the fixtures on every mise upgrade); or the owner choosing the pinned-download routine.

**Shortest list of facts that still need a hands-on test.**
1. A Linux Host (x64, glibc and musl) over a real non-login SSH command: install mise from the release tarball, `~/.local/bin/mise install --locked` for Claude Code and Codex (the 153 MB and 111 MB assets), then `mise x -- claude --version` and `codex --version` with the isolation environment; time and disk.
2. Each Agent with the update switches (`DISABLE_UPDATES=1`, `check_for_update_on_startup=false`, `PI_SKIP_VERSION_CHECK=1`) while installed under mise: does anything write outside `installs/` or replace the binary? `claude doctor` output.
3. `MISE_LOCKED=1` plus `MISE_AUTO_INSTALL=0` with a missing tool: error, or fall-through to `PATH` as measured with `exec_auto_install` off alone.
4. The driver path (hc, Rex, herdr, Orca): that the environment variables and a working directory reach `mise x` unchanged and the reported pid is the Agent's (exec).
5. Hostile-fixture test (section 4.2) on Linux, including a `[plugins]`/`asdf:` fixture and a `[settings] url_replacements` fixture, with the isolation environment, asserting nothing runs.
6. Whether a plain `mise x` of an installed, locked tool makes any network request (needs a real network cut or `strace`).

## 8. Not verified

- All Linux behaviour (`/proc/<pid>/environ`, Landlock, `fslock`, the linux binaries); everything was run on macOS arm64.
- Any real SSH, any terminal driver; `mise.run` installer; the minisign/GPG signatures of mise and of Claude Code's manifest.
- Claude Code and Codex installed by mise (only locked and probed); the interplay of their updaters with a mise install.
- TTY behaviour of the trust prompt (documented only); the `[plugins]`, `asdf:`, `cargo:`, `[settings]`, `include`, `[bootstrap]`, `[daemons]` vectors (documented only); SOPS and fnox; `url_replacements`; `trusted_config_paths`; `MISE_DISABLE_BACKENDS`.
- That the live <https://mise.jdx.dev> equals the tagged `docs/`; that issue #15752's fix is in 2026.11.12.

## 9. Experiments run

All under `tmp/mise-spike/` (git-ignored): `env.sh` (scratch `HOME`, `XDG_*`, `MISE_DATA_DIR`, `MISE_CONFIG_DIR`, `MISE_CACHE_DIR`, `MISE_STATE_DIR`, `MISE_CEILING_PATHS`), `case.sh` (one hostile-repo case with stdin from `/dev/null`), fixtures `exp1` (template `exec()`, `_.source`, hooks, task), `exp3` (tools-only override), `exp4` (age and dotenv outside the worktree), `exp5` (`[deps]`, `postinstall`), `exp6` (`.miserc.toml`, nested configs, ceiling), `exp7` (lock for the three Agents), `exp8` (PATH shadow). Logs: `tmp/mise-lock.log`, `tmp/mise-lock-agents.log`, `tmp/mise-install1.log`, `tmp/mise-clone.log`. Canary values are fake. Installed in scratch: `jq`, `ripgrep`, `age`, `pi@1.6.0`, `pi@1.5.2`.

One process note: my first runs were placed inside the owner's home tree before I set a ceiling path, so mise's parent-directory walk evidently loaded a project-style config from `/Users/sergey` (`mise trust --show` listed `/Users/sergey` and tools I had not configured were installed). I never opened or printed that file, and the installs went into the scratch directory only. I discarded that scratch generation (`tmp/mise-spike/data`, `cache`, `state`, `config`) and redid every measurement in `r2/` with `MISE_CEILING_PATHS` set; nothing outside `tmp/mise-spike/` was written, to my knowledge.
