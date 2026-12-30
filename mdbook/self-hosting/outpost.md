# Install and enrol an Outpost (Orca + `mise`)

A Factory admin reads and updates the complete pin set through authenticated
`GET /api/settings` and `PUT /api/settings`. Keep the current `pollSecs` value.
For example, if it is 60 and you want to advertise only Codex, send this PUT body:

```json
{
  "pollSecs": 60,
  "agentPins": [
    { "agent": "codex", "tool": "codex", "version": "0.180.0" }
  ]
}
```

Omitting `agentPins` preserves it. An empty array withdraws all kinds. Use one entry per
kind with the listed tool and an exact version, not a range or alias. Project settings
cannot change these pins. A change invalidates prior advertisements for new starts;
already running Agents keep their executable. An explicit program after `--` does not
advertise Agent kinds and still goes through Worktree preparation.

**Example Agent pins.** These versions installed as a non-root user on macOS ARM64 with
mise 2026.12.19, an empty home and isolated mise directories. These commands
succeeded for each configuration:

```sh
mise lock --platform macos-arm64
mise install --locked
```

The absolute paths from `mise which` ran `--version` and `--help` without signing in.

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

**Install the Outpost.** These steps use a Linux user service. Create two
separate non-root accounts, `jidoka-outpost` and `jidoka-agents`, and a group
named `jidoka-host` containing only those two accounts.
Install the shared binary atomically on the Agent Host:

```sh
sudo ./deploy/install-outpost.sh ./tmp/jidoka-outpost
```

**Prepare the Agents' account.** Install the terminal driver (`orca-ide` on
Linux, `orca` on macOS, or `hc`) and mise in that account's `~/.local/bin` or a
system location. Project activation and Orca terminal startup need `/bin/bash`.
Start the driver runtime in that account before the Outpost starts.

For headless Linux, install the [Orca server](https://orca.dev/docs/remote-servers#install-only-the-server-on-linux).
Run it as the Agents' user with that user's own `XDG_RUNTIME_DIR`:

```sh
ORCA_SERVE_RUNTIME=orcad orca-ide serve --bind 127.0.0.1 --no-pairing
```

Provide Subscription access as that user. Do not copy Forge credentials or an
SSH agent socket into the account. The Outpost installs and verifies pinned
CLIs before advertising them. It never substitutes another CLI from `PATH`.
A Manager-only Outpost needs neither mise nor an Agent CLI.

**Set permissions.** Give only the Outpost account passwordless `sudo` to
the Agents' account, never the reverse. As a system administrator, open a
dedicated sudoers file:

```sh
sudo visudo -f /etc/sudoers.d/jidoka-outpost
```

Add this rule:

```text
jidoka-outpost ALL=(jidoka-agents) NOPASSWD: ALL
```

Create a Host directory outside the private Outpost state. The Agents' account
owns it. Give the Outpost read and traversal access through the shared group:

```sh
sudo install -d -o jidoka-agents -g jidoka-host -m 2750 /srv/jidoka/agents
```

**Configure the service.** As the Outpost user, prepare the private state,
database parent and environment file. These commands preserve existing file
contents and do not replace an installed unit:

```sh
mkdir -p ~/.config/systemd/user ~/.config/jidoka
mkdir -p ~/.local/share/jidoka-outpost/work
chmod 700 ~/.local/share/jidoka-outpost ~/.local/share/jidoka-outpost/work
(
  umask 077
  touch ~/.config/jidoka/outpost.env && chmod 600 ~/.config/jidoka/outpost.env
)
cp -n deploy/systemd/jidoka-outpost.service ~/.config/systemd/user/
```

For a new Outpost, generate a separate seed in a private terminal. Do not
reuse the Factory seed or replace an existing Outpost seed. Back it up
securely so the Outpost can reopen its identity key.

```sh
openssl rand -hex 32
```

Edit `~/.config/jidoka/outpost.env` in a private editor. Replace the
angle-bracketed values, account paths, example IP and hostname. Copy the
Factory's 64-digit hexadecimal `endpoint id` from its startup log. Use a
reachable IP address for the direct Link, not the HTTPS proxy address.
List installed drivers in preference order.

```ini
JIDOKA_OUTPOST_DB=/home/jidoka-outpost/.local/share/jidoka-outpost/outpost.db
JIDOKA_OUTPOST_WORK_DIR=/home/jidoka-outpost/.local/share/jidoka-outpost/work
JIDOKA_OUTPOST_SECRET_SEED=<outpost-seed>

JIDOKA_OUTPOST_FACTORY=<factory-endpoint-id>
JIDOKA_OUTPOST_FACTORY_DIRECT=192.0.2.10:47123
JIDOKA_OUTPOST_FACTORY_ORIGIN=https://factory.example.com
JIDOKA_OUTPOST_MCP_BIND=127.0.0.1:47200

JIDOKA_OUTPOST_AGENT_USER=jidoka-agents
JIDOKA_OUTPOST_HOSTS=agents:4:/srv/jidoka/agents
JIDOKA_OUTPOST_DRIVERS=orca,hc

# To proxy wrq Evidence calls:
# JIDOKA_OUTPOST_WRQ_URL=https://wrq.example.com
# JIDOKA_OUTPOST_WRQ_TOKEN=<wrq-token>

# For Web UI updates with a dedicated binary directory:
# JIDOKA_OUTPOST_UPDATE_COMMAND=/home/jidoka-outpost/.local/bin/update-outpost-github.sh
# JIDOKA_OUTPOST_BIN=/srv/jidoka/bin/jidoka-outpost
```

**Enrol once.** In the Factory Web UI, open **Outposts & Enrolments** and
select **Mint Enrolment Code**. As the Outpost user, run this command in an
interactive terminal. Paste the one-time code only at the hidden prompt.
Systemd reads the same environment file as the service. The code stays out
of the file, shell history and command arguments.

```sh
systemd-run --user --wait --pty \
  --property="EnvironmentFile=$HOME/.config/jidoka/outpost.env" \
  /bin/bash -ec '
    read -rs -p "Enrolment code: " JIDOKA_OUTPOST_ENROL
    echo
    export JIDOKA_OUTPOST_ENROL
    exec /usr/local/bin/jidoka-outpost run --once
  '
```

After enrolment succeeds, enable lingering for the Outpost account so its
user services start at boot and survive logout. This may require administrator
approval. Then start the Outpost:

```sh
loginctl enable-linger "$(id -un)"
systemctl --user daemon-reload
systemctl --user enable --now jidoka-outpost.service
```

The Factory waits for an eligible Host before placing an open issue's Triage Worker. A
Project adopted before the first Outpost is enrolled therefore does not receive a Worker
without a Host.

**Optional Web UI updates.** The `deploy/update-outpost-github.sh` updater
uses `gh` and replaces `/usr/local/bin/jidoka-outpost` by default. Do not make
a system-wide executable directory writable for updates. Instead, install the
updater at the configured command path and the Outpost binary in a dedicated
directory writable by the Outpost and readable and traversable by the Agents'
user. Uncomment both update settings above. Set `ExecStart` in the user service
to use the same binary as `JIDOKA_OUTPOST_BIN`. For the example path:

```ini
ExecStart=/srv/jidoka/bin/jidoka-outpost run
```

Reload systemd and restart the service after changing the unit:

```sh
systemctl --user daemon-reload
systemctl --user restart jidoka-outpost.service
```

## Upgrade existing Hosts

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
In the stopped Clone, copy the borrowed objects:

```sh
git repack -a -d
```

After the repack succeeds, move the alternates file out of `.git/objects/info/`,
then check the Clone:

```sh
git fsck --full
```

Verify the local branch tips and linked Worktrees before retrying. Restore the
alternates file if verification fails.

To roll back, stop starts and drain preparations. Preserve Worktrees, Sessions and locks,
restore the matching Factory and Outpost backups and the previous Agent programs. Use
`--manager-only` if the Outpost still needs Manager access, or restore a pre-rollout
backup for inspection. Do not add a remote or give the Agents Forge credentials to keep
an older Outpost starting Workers.
