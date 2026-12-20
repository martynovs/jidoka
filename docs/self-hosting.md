# Self-hosting and deploying Jidoka

This runbook covers production packaging, installation, and end-to-end operation of a **Factory**
and **Outpost** against a real Forge (GitHub or Forgejo) using the **Orca** terminal driver and
**Claude Code**, **Codex**, **Pi**, and **Antigravity (`agy`)** Agents.

## 1. Build and publish a release

`deploy/release.sh` (or `just release`) builds `ci/factory.Dockerfile` for the checked-out commit with
`JIDOKA_BUILD_SHA` set to its 12-character SHA, tags the Factory image `<image-repo>:<sha>` and
`<image-repo>:latest`, and exports the `jidoka-outpost` binary of that same image to
`dist/jidoka-outpost` with `dist/jidoka-outpost.sha256` beside it. It refuses a working tree with
uncommitted changes, so a tag always names the commit it was built from.

```sh
# Build for a Factory on this machine (the Quadlet unit's Image= is localhost/jidoka-factory:latest):
deploy/release.sh localhost/jidoka-factory

# Build and publish, for Factory and Outpost updates from the Web UI:
podman login registry.example.com
deploy/release.sh --push registry.example.com/jidoka/factory
```

`JIDOKA_RELEASE_ENGINE=docker` selects Docker, which honours `DOCKER_CONTEXT`; the default is `podman`.
The Factory image is the one thing published: Outposts take their binary out of it, so a Factory and
its Outposts built from one release always match.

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
   `JIDOKA_INITIAL_CLIENT_SECRET`), and optional `JIDOKA_WRQ_URL` / `JIDOKA_WRQ_TOKEN`. For
   one-click updates from the Web UI also set `JIDOKA_UPDATE_COMMAND=/usr/local/bin/update-factory.sh`
   (the image carries that script; the command is split on whitespace and run without a shell, so
   it takes no arguments or quotes) and install the update units (step 5).
3. Terminate TLS in your reverse proxy (Traefik / Caddy / Nginx) forwarding `https://<host>` to
   `http://127.0.0.1:8088`, and expose UDP `47123` for the iroh Link.
4. Reload systemd (which generates `jidoka-factory.service` from the Quadlet `[Install]` section)
   and start it:

```sh
systemctl --user daemon-reload
systemctl --user start jidoka-factory.service
curl -fsS https://<host>/api/health
```

5. For one-click updates, install the host side of the update. The container cannot change the
   image its own unit starts, so `update-factory.sh` asks the host through `/data/update` and
   waits for the answer; `update-factory-host.sh` runs on the host, pulls the release image and
   only then moves `localhost/jidoka-factory:latest` to it, keeping the old one as `:previous`:

```sh
install -m 0755 deploy/update-factory-host.sh ~/.local/bin/
mkdir -p ~/.config/systemd/user
cp deploy/systemd/jidoka-factory-update.{path,service} ~/.config/systemd/user/
echo 'JIDOKA_RELEASE_IMAGE=registry.example.com/jidoka/factory' > ~/.config/jidoka/factory-update.env
chmod 600 ~/.config/jidoka/factory-update.env
systemctl --user daemon-reload
systemctl --user enable --now jidoka-factory-update.path
```

   Compose restarts a container on its old image, so one-click Factory updates need the Quadlet
   deployment.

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
./deploy/install-outpost.sh ./dist/jidoka-outpost
```

   For one-click updates also install the update script and set its variables in `outpost.env` (step 5):
   `install-outpost.sh` replaces the binary atomically, and `update-outpost.sh` calls the copy next to it.

```sh
install -m 0755 deploy/update-outpost.sh deploy/install-outpost.sh ~/.local/bin/
```

2. Ensure `orca` (or `orca-ide` on Linux) and the Agent CLIs (`claude`, `codex`, `pi`, `agy`) are
   installed and signed in (provisioned via `mise` or on `PATH`).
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
# Optional: proxy wrq Evidence calls and enable Web UI self-updates
# JIDOKA_OUTPOST_WRQ_URL=http://<wrq-host>:<port>
# JIDOKA_OUTPOST_WRQ_TOKEN=<wrq token>
# JIDOKA_OUTPOST_UPDATE_COMMAND=/home/<user>/.local/bin/update-outpost.sh
# JIDOKA_OUTPOST_RELEASE_IMAGE=registry.example.com/jidoka/factory
```

   `update-outpost.sh` pulls `JIDOKA_OUTPOST_RELEASE_IMAGE` at the tag the admin typed (default
   `latest`) with `podman` (or `JIDOKA_RELEASE_ENGINE=docker`, which then belongs in `outpost.env`
   too), takes `jidoka-outpost` out of it, checks that it runs on this Host and only then installs
   it into `~/.local/bin` (`JIDOKA_OUTPOST_BIN_DIR` overrides). The command is run without a shell,
   so no path in it may contain a space.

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
  which re-adopts running Workers and reports completion. End to end:
  1. Merge to `main`, check it out and run `deploy/release.sh --push <image-repo>` (section 1).
  2. Click **Update Factory** or **Update Outpost**. The optional version is an image tag (the
     short commit SHA the release printed); empty means `latest`. A tag with characters outside
     `[A-Za-z0-9_.-]` is refused before anything changes.
  3. A failed update shows the script's error in the Web UI and changes nothing: the
     Factory keeps `localhost/jidoka-factory:latest` and the Outpost keeps its installed binary.
     After a bad release, roll the Factory back with
     `podman tag localhost/jidoka-factory:previous localhost/jidoka-factory:latest` and restart
     `jidoka-factory.service`.
  4. A command that does not answer within 300 s is killed and reported as timed out.
- **Offline Retrospectives**:
  - `jidoka-factory --db <path> retro misses` — derive candidate missed Coordinator escalations.
  - `jidoka-factory --db <path> retro usage` — aggregate OpenTelemetry Usage by Worker/issue/Role/Project.
  - `jidoka-outpost retro --db <path>` — rank Session refusal-friction patterns across collected Sessions.
