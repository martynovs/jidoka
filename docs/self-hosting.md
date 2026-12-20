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

## 4. Install and enrol an Outpost (Orca + `mise`)

1. Install the binary atomically on the Agent Host:

```sh
./deploy/install-outpost.sh ./tmp/jidoka-outpost
```

2. Ensure `orca` (or `orca-ide` on Linux) and `mise` are installed. The Outpost installs the Agent
   CLIs (`claude`, `codex`, `pi`, `agy`, `opencode`) with `mise` when `JIDOKA_OUTPOST_MISE` is set
   (step 5), and each Project's tools before its Agents start; sign the Agents in as their user.
   Without it the Agent CLIs must be installed and on `PATH`.
3. Create the Outpost state and Host directories:

```sh
mkdir -p ~/.local/share/jidoka-outpost/work ~/.local/share/jidoka-outpost/hosts/agents ~/.config/systemd/user ~/.config/jidoka
```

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
JIDOKA_OUTPOST_HOSTS=agents:4:/home/<user>/.local/share/jidoka-outpost/hosts/agents
JIDOKA_OUTPOST_DRIVERS=orca,hc
# Absolute path of mise: the Outpost installs its Agents and each Project's tools with it
JIDOKA_OUTPOST_MISE=/home/<user>/.local/bin/mise
# Optional: pin an Agent's version (default: the latest, kept by the lock), `kind=version`, comma separated
# JIDOKA_OUTPOST_AGENT_TOOLS=claude-code=2.1.0,codex=0.50.0
# Optional: proxy wrq Evidence calls and enable Web UI self-updates
# JIDOKA_OUTPOST_WRQ_URL=http://<wrq-host>:<port>
# JIDOKA_OUTPOST_WRQ_TOKEN=<wrq token>
# JIDOKA_OUTPOST_UPDATE_COMMAND=/home/<user>/.local/bin/update-jidoka-outpost.sh
```

6. Enrol once on first start using `outpost.env` (keeping the enrolment code out of CLI argv),
   then enable and start the systemd service:

```sh
(set -a; . ~/.config/jidoka/outpost.env; set +a; JIDOKA_OUTPOST_ENROL='jdk_enrol_...' jidoka-outpost run --once)
systemctl --user daemon-reload
systemctl --user enable --now jidoka-outpost.service
```

## 5. End-to-end Pipeline, Evidence, Self-Update, and Retrospectives

- **Pipeline**: The Factory polls the adopted Forge repository and advances issues through
  Triage -> Plan -> Develop -> Review -> Merge according to `.jidoka/pipelines.toml` and
  `.jidoka/roles.toml`.
- **Guarded paths & Findings**: Blocking Findings gate Step progression, and merge requests touching
  Guarded paths hold for human approval in the **Inbox & Failures** tab.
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
