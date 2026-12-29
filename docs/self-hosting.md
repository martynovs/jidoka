# Self-hosting and deploying Jidoka

This runbook covers production packaging, installation, and end-to-end operation of a **Factory**
and **Outpost** against a real Forge (GitHub or Forgejo) using the **Orca** terminal driver and
**Claude Code**, **Codex**, **Pi**, and **Antigravity (`agy`)** Agents.

## 1. Build release binaries / container image

Build the release container image (which compiles both `jidoka-factory` and `jidoka-outpost` with
the current git commit embedded as `JIDOKA_BUILD_SHA`; pass `--build-arg CARGO_FLAGS=--offline`
when building with a pre-warmed Cargo registry volume):

```sh
podman build \
  -f ci/factory.Dockerfile \
  --build-arg "JIDOKA_BUILD_SHA=$(git rev-parse --short HEAD)" \
  -t localhost/jidoka-factory:latest .
```

Extract `jidoka-outpost` from the built image for Host installation:

```sh
cid=$(podman create localhost/jidoka-factory:latest)
podman cp "$cid:/usr/local/bin/jidoka-outpost" ./tmp/jidoka-outpost
podman rm "$cid"
```

## 2. Deploy the Factory behind TLS

`__Host-signin` Sign-in cookies require `https://` (`JIDOKA_ORIGIN=https://<host>`).

### Option A: Compose + Postgres 17 + Caddy TLS (`deploy/compose.yml`)

Create `deploy/.env` (`chmod 600 deploy/.env`; git-ignored) with `JIDOKA_DOMAIN`,
`JIDOKA_SECRET_SEED` (>=32 random bytes), `JIDOKA_POSTGRES_PASSWORD` (URL-safe alphanumeric), and
initial Forge OAuth settings (`JIDOKA_INITIAL_FORGE`, `JIDOKA_INITIAL_USER`,
`JIDOKA_INITIAL_CLIENT_ID`, `JIDOKA_INITIAL_CLIENT_SECRET`), then start:

```sh
podman compose -f deploy/compose.yml --env-file deploy/.env up -d
```

### Option B: Rootless Podman Quadlet (`deploy/quadlet/jidoka-factory.container`)

1. Create the data directory and copy the Quadlet unit:

```sh
mkdir -p ~/.local/share/jidoka-factory ~/.config/containers/systemd ~/.config/jidoka
cp deploy/quadlet/jidoka-factory.container ~/.config/containers/systemd/
```

2. Create `~/.config/jidoka/factory.env` (`chmod 600`) with `JIDOKA_DB=/data/factory.db` (or
   `JIDOKA_POSTGRES=...`), `JIDOKA_BIND=0.0.0.0:47123`, `JIDOKA_HTTP=0.0.0.0:8088`,
   `JIDOKA_ORIGIN=https://<host>`, `JIDOKA_SECRET_SEED`, the initial Forge OAuth variables for
   first sign-in (`JIDOKA_INITIAL_FORGE`, `JIDOKA_INITIAL_USER`, `JIDOKA_INITIAL_CLIENT_ID`,
   `JIDOKA_INITIAL_CLIENT_SECRET`), and optional `JIDOKA_WRQ_URL` / `JIDOKA_WRQ_TOKEN` /
   `JIDOKA_UPDATE_COMMAND`.
3. Terminate TLS in your reverse proxy (Traefik / Caddy / Nginx) forwarding `https://<host>` to
   `http://127.0.0.1:8088`, and expose UDP `47123` for the iroh Link.
4. Reload systemd (which generates `jidoka-factory.service` from the Quadlet `[Install]` section)
   and start it:

```sh
systemctl --user daemon-reload
systemctl --user start jidoka-factory.service
curl -fsS https://<host>/api/health
```

## 3. Sign in, register a passkey, and adopt a Project

1. Open `https://<host>/` and sign in via your configured Forge OAuth app
   (redirect URI: `https://<host>/api/sign-in/<forge-host>/callback`).
2. Click **Register Passkey** in the Web UI header to bind a WebAuthn passkey.
3. Open the **Projects** tab and adopt your repository (`github`, `forgejo`, `gitea`, or `gitlab`)
   with a Forge token granting repository + issue + merge request read/write permissions.
   - Tokens are sealed immediately under `JIDOKA_SECRET_SEED`.
4. In **Forge SSH for Workers**, enter the repository's `ssh://git@host[:port]/owner/repo.git`
   URL and the Forge's public SSH host keys, one OpenSSH key per line, without the hostname.
   Verify the keys against the Forge operator's published fingerprints or a trusted copy from
   the server. Do not trust a key just because an unverified SSH connection presents it.
5. The Project token must also be able to list, add and delete **write-enabled deploy keys**
   for this repository. On GitHub grant fine-grained **Administration: Read and write**;
   on Forgejo/Gitea grant repository write scope and repository admin access; on GitLab use
   `api` scope and a role allowed to manage Project deploy keys. Keep the token valid until
   revocation finishes.

An Outpost can request the SSH route only while its owner has write Access to the Project.
The Factory registers one active Forge key for each authorized Outpost and Project, and
retries revocation after loss of Access, unregistration, or withdrawal of Forge SSH even if
the Outpost is offline. If the Forge refuses registration or revocation, check the Project's
Forge Failure. To remove an adopted Project, first withdraw Forge SSH and let revocation
finish.

A Project id stays bound to its repository even after you remove the Project. You can rotate
its token or change whether the Factory closes completed issues. Use a new Project id for a
different Forge or repository so it does not inherit the old Project's work or approvals.

A sign-in Forge name identifies one identity provider. You can rotate its OAuth credentials, but
use a new name to sign in through a different Forge instance. Removing the old sign-in Forge
does not free its name for a different instance: existing User accounts still refer to that name.

## 4. Install and enrol an Outpost (Orca + `mise`)

A Factory admin reads and updates the complete pin set through authenticated
`GET /api/settings` and `PUT /api/settings`. Keep the current `pollSecs` value. For example:

```json
{"pollSecs":60,"agentPins":[{"agent":"codex","tool":"codex","version":"0.180.0"}]}
```

Omitting `agentPins` preserves it. An empty array withdraws all kinds. Use one entry per
kind with the listed tool and an exact version, not a range or alias. Project settings
cannot change these pins. A change invalidates prior advertisements for new starts;
already running Agents keep their executable. An explicit program after `--` does not
advertise Agent kinds and still goes through Worktree preparation.

**Example Agent pins.** These versions installed as a non-root user on macOS ARM64 with
mise 2026.12.19, an empty home and isolated mise directories. For each configuration,
`mise lock --platform macos-arm64` followed by `mise install --locked` succeeded. The
absolute paths from `mise which` ran `--version` and `--help` without signing in.

| Agent kind | mise tool | Exact version | Executable | Launch options checked in help |
| --- | --- | --- | --- | --- |
| Claude Code | `claude` | `2.1.358` | `claude` | `--continue`, `--permission-mode`, `--allowedTools`, `--disallowedTools` |
| Codex | `codex` | `0.180.0` | `codex` | `resume --last` (`resume --help`), `--sandbox`, `--ask-for-approval` |
| Pi | `pi` | `1.12.0` | `pi` | `--session-id`, `--tools` |
| Antigravity | `antigravity-cli` | `1.6.4` | `agy` | `--continue`, `--sandbox`, `usage --json` (`usage --help`) |
| OpenCode | `opencode` | `2.6.7` | `opencode` | `--continue`, `--standalone`, `--prompt`, `--auto` |
| Freehand | `pipx:freehand-ai` | `0.2.1` | `freehand` | `-c`, `-p`, `--model`, `--effort`; no `read_only` Roles |

Claude Code lists `--append-system-prompt`, not a separate `--append-system-prompt-file`
option. Antigravity prints help on stderr. For [Microsoft Freehand](https://github.com/microsoft/FreeHand),
mise first installed `uv` `0.14.0` under a separate lock, then locked and installed
`python` `3.14.11` alongside `pipx:freehand-ai`. Keep the `.mise/locks` files with
`mise.lock`. These checks did not start a Session or test provider access.

1. Install the binary atomically on the Agent Host:

```sh
sudo ./deploy/install-outpost.sh ./tmp/jidoka-outpost
```

2. Create a separate non-root account for Agents. Install the terminal driver (`orca-ide` on
   Linux, `orca` on macOS, or `hc`) and mise in that account's `~/.local/bin` or a
   system location. Project activation and Orca terminal startup need `/bin/bash`. Start the driver
   runtime in that account before the Outpost starts.
   For a headless Linux machine, install the [Orca server](https://orca.dev/docs/remote-servers#install-only-the-server-on-linux)
   and run `ORCA_SERVE_RUNTIME=orcad orca-ide serve --bind 127.0.0.1 --no-pairing` as the Agents'
   user with its own `XDG_RUNTIME_DIR`. Provide Subscription access as that user. The Outpost
   installs and verifies pinned CLIs before advertising them. It never substitutes another
   CLI from `PATH`. A Manager-only Outpost needs neither mise nor an Agent CLI.
   Do not copy Forge credentials or an SSH agent socket into the account.
3. Give only the Outpost account passwordless `sudo` **to the Agents' account**, not the
   reverse. For example, edit a dedicated sudoers file with `visudo`:
   `jidoka-outpost ALL=(jidoka-agents) NOPASSWD: ALL`.
   Keep the Outpost state directory and database parent private (`0700`) and the environment
   file private (`0600`). Create a separate Host directory owned by the Agents' account,
   readable and traversable by the Outpost (e.g. `/srv/jidoka/agents`, Agents-owned, `2750`,
   with a group shared only by both accounts). Keep that Host outside the private Outpost state.

4. In the Factory Web UI **Outposts & Enrolments** tab, click **Mint Enrolment Code** to obtain a
   one-time `jdk_enrol_...` code.
5. Copy `deploy/systemd/jidoka-outpost.service` to `~/.config/systemd/user/` and create
   `~/.config/jidoka/outpost.env` (`chmod 600`):

```sh
JIDOKA_OUTPOST_DB=/home/<user>/.local/share/jidoka-outpost/outpost.db
JIDOKA_OUTPOST_SECRET_SEED=<32+ random bytes>
JIDOKA_OUTPOST_FACTORY=<Factory 64-hex endpoint id>
JIDOKA_OUTPOST_FACTORY_DIRECT=<Factory LAN IP>:47123
JIDOKA_OUTPOST_FACTORY_ORIGIN=https://<host>
JIDOKA_OUTPOST_WORK_DIR=/home/<user>/.local/share/jidoka-outpost/work
JIDOKA_OUTPOST_MCP_BIND=127.0.0.1:47200
JIDOKA_OUTPOST_AGENT_USER=jidoka-agents
JIDOKA_OUTPOST_HOSTS=agents:4:/srv/jidoka/agents
JIDOKA_OUTPOST_DRIVERS=orca,hc
# Optional: proxy wrq Evidence calls and enable Web UI self-updates
# JIDOKA_OUTPOST_WRQ_URL=http://<wrq-host>:<port>
# JIDOKA_OUTPOST_WRQ_TOKEN=<wrq token>
# JIDOKA_OUTPOST_UPDATE_COMMAND=/home/<user>/.local/bin/update-outpost-github.sh
```

6. Enrol once on first start using `outpost.env` (keeping the enrolment code out of CLI argv),
   then enable and start the systemd service:

```sh
(set -a; . ~/.config/jidoka/outpost.env; set +a; JIDOKA_OUTPOST_ENROL='jdk_enrol_...' jidoka-outpost run --once)
systemctl --user daemon-reload
systemctl --user enable --now jidoka-outpost.service
```

The Factory waits for an eligible Host before placing an open issue's Triage Worker. A
Project adopted before the first Outpost is enrolled therefore does not receive a Worker
without a Host.

The optional `deploy/update-outpost-github.sh` updater replaces `/usr/local/bin/jidoka-outpost`
by default. To enable automatic updates, choose a dedicated executable directory writable by
the Outpost and readable and traversable by the Agents' user. Set `JIDOKA_OUTPOST_BIN` and the
systemd service's `ExecStart` to that same binary path. Do not make a system-wide executable
directory writable for automatic updates.

### Upgrade existing Hosts

Upgrade Factory and Outpost together: Link version 2 is incompatible with version 1.
Pause new starts, back up both stores and private state, install mise and configure pins,
then check the advertised kinds before resuming. Keep the private locks and versioned
installations. Restarting the Outpost adopts running terminals without reinstalling
Project tools. New Runs, including resumed Sessions, prepare the Worktree afresh. Project
configuration and hooks execute as the Agents' user before the Run receives MCP and wrq
access. They may execute again after an interrupted attempt. A setup timeout is a Wait:
inspect the original terminal before intervening. Do not remove pending-open files to
force a second launch. Repair the failing tool or configuration, not the Worktree history.
Use one shared `jidoka-outpost` binary readable and executable by the Agents' user. The
Agents use that executable for MCP authorization; they do not get access to Outpost state.

Stop the Outpost and finish or stop its running Workers before moving a Host to the Agents'
account. If `hosts/agents` sits under the old state directory, keep the Host at its existing
absolute path. Back up the Outpost, move its SQLite database (including any `-wal` and `-shm`
files) and Outpost-owned state to a separate `0700` directory, and point `--db` and `--work-dir`
there. Keep the existing Outpost seed and ownership. Only the old Host's ancestors need to
be traversable by the Agents' account. Preserve linked Worktree metadata and copy the Agent's
Session files to the Agents' account where its CLI can resume them.
After confirming Forge SSH, the Outpost converts an inactive Clone in place when its
origin identifies the repository and a linked Worktree or existing registration identifies
the Project. It removes the Git remotes, then imports the Forge refs from the Mirror
without discarding local branches, Worktrees or Leftovers. A Clone that is active, ambiguous,
or borrows objects from another repository is left in place rather than adopted.
For a Clone with Git alternates, back up the Clone and keep its reference repository available.
Run `git repack -a -d` in the stopped Clone to copy the borrowed objects. Move the alternates
file out of `.git/objects/info/`, then run `git fsck --full` and verify the local branch tips and
linked Worktrees before retrying. Restore the alternates file if verification fails.

To roll back, stop starts and drain preparations. Preserve Worktrees, Sessions and locks,
restore the matching Factory and Outpost backups and the previous Agent programs. Use
`--manager-only` if the Outpost still needs Manager access, or restore a pre-rollout
backup for inspection. Do not add a remote or give the Agents Forge credentials to keep
an older Outpost starting Workers.

## 5. End-to-end Pipeline, Evidence, Self-Update, and Retrospectives

- **Pipeline**: The Factory polls the adopted Forge repository and advances issues through
  Triage → Plan → Develop → Review → Merge. The Factory opens a draft on the first observed
  push, marks it ready after development, and completes the merge Step only after confirming the
  Forge merge. To enable automatic merges, set the Project's CI mode and an allowed merge method in
  `.jidoka/merge.toml` on the default branch. For example:

  ```toml
  ci_mode = "forge"
  merge_method = "squash"
  ```

  In a custom Pipeline, the review Step named by `return_to_review` approves a candidate by
  taking a route directly to the merge Step. The outcome's name is up to the Pipeline.

  Treat the target branch as fixed while the Factory owns the merge. The Forge atomically rejects
  a different source commit, but its merge API does not also lock the target branch or the other
  observations. The Factory rechecks the target before dispatch and stops for reconciliation if
  the Forge reports that it changed.
  Configure at least one required Forge check on the default branch. On GitHub, the Factory needs
  to read the test merge commit and its checks, and GitHub must report the pull request as mergeable
  with passing statuses. Use manual merges if classic branch protection restricts which users,
  teams, or apps can update the branch. CI mode `main` does not automatically
  merge until the Factory supports its Repair modes. The merger Role's `merge_returns` in
  `.jidoka/roles.toml` limits automatic returns for failed checks, required rebases, and blocking
  Findings (default: 3).
  Courses already at a legacy Agent-owned merge Step need human reconciliation; the Factory will not
  send legacy merge Intents. Upgrade the Factory before its Outposts so an Outpost can wait for
  explicit acceptance of `done` before closing an Agent terminal. To pause automatic merging,
  remove the Project's merge settings rather than restoring the completion-driven writer.
- **Guarded paths & Findings**: Blocking Findings gate Step progression. Decide Guarded-path
  Handoffs in **Inbox & Failures** or through a Manager. Approval applies only to the displayed head
  and Guarded paths. **Resolve Input** covers the comment text shown; a change to that text can
  reopen the Input. **Merge Waits** in the Inbox shows what is holding an issue.
- **`wrq` Evidence**: Steps declaring `[*.steps.evidence]` require passing `wrq` job ids whose
  content hash matches the pushed branch head tree SHA; missing/stale Evidence returns an actionable
  `done refused:` Reply to the Agent without closing its terminal.
- **Web UI Self-Update**: Factory admins can inspect Factory and Outpost versions/SHAs and trigger
  updates from the **Overview** and **Outposts & Enrolments** tabs. Outpost updates exit cleanly
  without closing active Agent terminals or touching Worktrees; systemd restarts the new binary
  which re-adopts running Workers and reports completion.
- **Offline Retrospectives**:
  - `jidoka-factory --db <path> retro misses` — derive candidate missed Coordinator escalations.
  - `jidoka-factory --db <path> retro usage` — aggregate OpenTelemetry Usage by Worker/issue/Role/Project.
  - `jidoka-outpost retro --db <path>` — rank Session refusal-friction patterns across collected Sessions.
