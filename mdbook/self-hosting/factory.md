# Deploy the Factory behind TLS

The `__Host-signin` cookie requires HTTPS. Choose one deployment below. Both
examples use `factory.example.com` for the Factory and GitHub for the first
sign-in. Register an OAuth app on the Forge with this callback URL, replacing
both hostnames as needed:

```text
https://factory.example.com/api/sign-in/github.com/callback
```

Supply all four `JIDOKA_INITIAL_*` settings together. Use the first Factory
admin's Forge username and the OAuth app's client ID and secret.

For a new installation, generate a separate value for each seed and database
password. Run this once per value in a private terminal:

```sh
openssl rand -hex 32
```

Each result encodes 32 random bytes using only letters and digits, so it also
works in the Postgres URL. Replace the angle-bracketed values in a private
editor, not on the command line. Keep existing secrets when upgrading. Back up
the seed securely: the Factory needs it to open its sealed secrets.

Uncomment the wrq settings to verify Evidence, supplying a token if required.
Only enable Web UI updates if you provide an executable **inside the container**.
The image does not include an updater. The Factory runs the command without a
shell. Omit unused settings rather than leaving their values empty.

## Option A: Compose + Postgres 17 + Caddy TLS (`deploy/compose.yml`)

Point the Factory hostname at the server. Caddy needs TCP ports 80 and 443.
Allow UDP port 47123 for the iroh Link. From the repository root, prepare the
git-ignored environment file without clearing any existing settings:

```sh
(umask 077; touch deploy/.env && chmod 600 deploy/.env)
```

Edit `deploy/.env`. Use a bare hostname: Compose supplies the HTTPS origin,
the database URL and the listening addresses. In this Compose file's `.env`,
single-quote a secret containing `$` to prevent variable expansion.

```ini
JIDOKA_DOMAIN=factory.example.com
JIDOKA_SECRET_SEED=<factory-seed>
JIDOKA_POSTGRES_PASSWORD=<postgres-password>

JIDOKA_INITIAL_FORGE=https://github.com
JIDOKA_INITIAL_USER=<forge-username>
JIDOKA_INITIAL_CLIENT_ID=<oauth-client-id>
JIDOKA_INITIAL_CLIENT_SECRET=<oauth-client-secret>

# JIDOKA_WRQ_URL=https://wrq.example.com
# JIDOKA_WRQ_TOKEN=<wrq-token>
# JIDOKA_UPDATE_COMMAND=/usr/local/bin/update-factory
```

Start the stack. Once Caddy has obtained a certificate, check the public URL:

```sh
podman compose -f deploy/compose.yml --env-file deploy/.env up -d
curl -fsS https://factory.example.com/api/health
```

## Option B: Rootless Podman Quadlet (`deploy/quadlet/jidoka-factory.container`)

Use the account that owns the `localhost/jidoka-factory:latest` image.
Create the data directory and private environment file, then copy the unit
without overwriting an existing one:

```sh
mkdir -p ~/.config/containers/systemd
mkdir -p -m 700 ~/.local/share/jidoka-factory ~/.config/jidoka
(
  umask 077
  touch ~/.config/jidoka/factory.env && chmod 600 ~/.config/jidoka/factory.env
)
cp -n deploy/quadlet/jidoka-factory.container ~/.config/containers/systemd/
```

Edit `~/.config/jidoka/factory.env`. The unit mounts the data directory at
`/data` in the container. For an existing Postgres server, replace the SQLite
line with the commented Postgres setting, using your own connection URL.

```ini
JIDOKA_DB=/data/factory.db
# JIDOKA_POSTGRES=postgres://jidoka:<postgres-password>@db.example.com:5432/jidoka
JIDOKA_BIND=0.0.0.0:47123
JIDOKA_HTTP=0.0.0.0:8088
JIDOKA_ORIGIN=https://factory.example.com
JIDOKA_SECRET_SEED=<factory-seed>

JIDOKA_INITIAL_FORGE=https://github.com
JIDOKA_INITIAL_USER=<forge-username>
JIDOKA_INITIAL_CLIENT_ID=<oauth-client-id>
JIDOKA_INITIAL_CLIENT_SECRET=<oauth-client-secret>

# JIDOKA_WRQ_URL=https://wrq.example.com
# JIDOKA_WRQ_TOKEN=<wrq-token>
# JIDOKA_UPDATE_COMMAND=/usr/local/bin/update-factory
```

Terminate TLS in your reverse proxy (Traefik, Caddy or Nginx). Forward the
public HTTPS origin to `http://127.0.0.1:8088` on the host and allow UDP
port 47123 for the iroh Link.

Enable lingering for the account running the Quadlet so its user services
start at boot and survive logout. This may require administrator approval.

```sh
loginctl enable-linger "$(id -un)"
```

Reload systemd to generate the service from the Quadlet, then start it and
check the public URL:

```sh
systemctl --user daemon-reload
systemctl --user start jidoka-factory.service
curl -fsS https://factory.example.com/api/health
```
