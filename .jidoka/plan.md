# Plan: release builds and update scripts for Web UI self-update

## What exists

- `ci/factory.Dockerfile` already builds both binaries with `JIDOKA_BUILD_SHA`; `docs/self-hosting.md` §1 shows the `podman build` and `podman cp` by hand.
- The Factory (`crates/factory-cli/src/update.rs`) and the Outpost (`crates/outpost-cli/src/update.rs`) run `JIDOKA_UPDATE_COMMAND` / `JIDOKA_OUTPOST_UPDATE_COMMAND` the same way:
  - the string is split on whitespace and executed directly, with no quoting and no shell, so a path with a space cannot be used;
  - stdout is discarded and the last 4 KiB of stderr is kept, truncated to 512 characters, when the exit is non-zero;
  - the environment carries `JIDOKA_UPDATE_ID` and, only when the admin typed one, `JIDOKA_TARGET_VERSION`, already limited to `[A-Za-z0-9._/@:+-]`, at most 128 characters, not starting with `-`;
  - the timeout is 300 s and the child is killed on expiry;
  - on success the Factory exits (`restart_requested`) and the Outpost writes its marker and exits; the supervisor restarts the process.
- `deploy/install-outpost.sh` already replaces the binary atomically (copy to `.jidoka-outpost.new.$$` in the target directory, `chmod`, `mv -f`, a trap removes the temporary file).
- The Factory runs in a container (Quadlet or Compose), so its update command runs **inside the container**, which has no `podman` and cannot change the image its own supervisor starts.

## Design (smallest thing that works)

The one published artifact is the **Factory image**, tagged with the short commit SHA and `latest`. The Outpost binary is taken out of that same image, as §1 already does by hand, so there is one thing to publish and the two never differ. The meaning of `JIDOKA_TARGET_VERSION` is the **image tag** (default `latest`).

Because the update scripts only pull and swap, they stay far inside the 300 s timeout. The slow Rust build happens in `release.sh`, never in an update.

### New files under `deploy/` (all `#!/usr/bin/env sh`, `set -eu`, mode 0755, executable bit committed)

1. `release.sh [--push] <image-repo>` — repeatable release build.
   - Refuses a dirty tree and an `<image-repo>` outside `[a-z0-9._/:-]` (no leading `-`).
   - `sha=$(git rev-parse --short=12 HEAD)` of the checkout the script lives in.
   - Builds `ci/factory.Dockerfile` with `--build-arg JIDOKA_BUILD_SHA=$sha`, tags `<repo>:$sha` and `<repo>:latest`.
   - Exports `dist/jidoka-outpost` and `dist/jidoka-outpost.sha256` via `create` / `cp` / `rm`, with a trap that removes the container and a half-written `dist/` file on failure. `dist/` is added to `.gitignore`.
   - Pushes both tags only with `--push`. Engine is `${JIDOKA_RELEASE_ENGINE:-podman}`; `docker` honours `DOCKER_CONTEXT` for the CI host, where the base image `localhost/jidoka-ci` lives.
   - `just release *args` in the root `justfile` forwards to it. It is not a gate recipe and not part of `just ci`.
2. `update-factory.sh` — the `JIDOKA_UPDATE_COMMAND`, installed in the image at `/usr/local/bin/update-factory.sh` (one `COPY` line in `ci/factory.Dockerfile`).
   - Validates `JIDOKA_TARGET_VERSION` (default `latest`) against the stricter image-tag set `[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}` and `JIDOKA_UPDATE_ID`; exit 2 and a one-line stderr message on a bad value, before touching anything.
   - Hands the request to the host through the shared data volume: writes `$JIDOKA_UPDATE_DIR/request` (default `/data/update`; `tmp` file then `mv`, containing `<id> <tag>`), removes any stale `result`, and polls for `result` for at most `JIDOKA_UPDATE_WAIT_SECS` (default 240) seconds.
   - `result` is `<id> ok` or `<id> error <short message>`. A result for another id is ignored. On `ok` exit 0 (the Factory then exits and systemd recreates the container from the new tag); on error or timeout print the message to stderr, remove its `request`, exit 1.
3. `update-factory-host.sh` — runs on the host, started by a systemd path unit when `request` appears. Validates the request again (it is untrusted input from a container).
   - Pulls `$JIDOKA_RELEASE_IMAGE:$tag`.
   - Only after the pull succeeds: tags the current `localhost/jidoka-factory:latest` as `:previous` (a rollback point), then tags the pulled image as `localhost/jidoka-factory:latest`.
   - Writes `result` atomically, then removes `request`. On any failure `latest` is untouched and `result` carries the error.
4. `systemd/jidoka-factory-update.path` and `systemd/jidoka-factory-update.service` — user units: `PathExists=%h/.local/share/jidoka-factory/update/request` and a `Type=oneshot` service running `update-factory-host.sh` with `EnvironmentFile=%h/.config/jidoka/factory-update.env`.
5. `update-outpost.sh` — the `JIDOKA_OUTPOST_UPDATE_COMMAND`.
   - Validates the tag like `update-factory.sh`; requires `JIDOKA_OUTPOST_RELEASE_IMAGE`; `JIDOKA_OUTPOST_BIN_DIR` defaults to `$HOME/.local/bin`.
   - `mktemp -d` under the bin dir's parent, trap removes it. `pull`, `create`, `cp` out `/usr/local/bin/jidoka-outpost`, `rm` the container.
   - Smoke-checks that the extracted file runs (`<file> --help`), so a wrong-architecture or truncated binary never replaces a working one.
   - Then `exec`s the sibling `install-outpost.sh <file> <bin dir>`, which does the atomic replace. A failure at any earlier step leaves the installed binary and the bin dir untouched.

### Edits to existing files

- `ci/factory.Dockerfile`: `COPY deploy/update-factory.sh /usr/local/bin/update-factory.sh`.
- `deploy/quadlet/jidoka-factory.container`: header comment names the update units and `JIDOKA_UPDATE_COMMAND=/usr/local/bin/update-factory.sh`; no new `Volume=` (the data volume already carries `/data/update`).
- `deploy/compose.yml`: header says `JIDOKA_UPDATE_COMMAND` applies to the Quadlet deployment only (a Compose restart keeps the container's image), instead of listing it as an optional variable.
- `deploy/systemd/jidoka-outpost.service`: comment on `JIDOKA_OUTPOST_UPDATE_COMMAND` / `JIDOKA_OUTPOST_RELEASE_IMAGE` in `outpost.env`.
- `deploy/install-outpost.sh`: unchanged unless a test shows a gap (it already cleans up its temporary file).
- `.gitignore`: `/dist/`.
- `justfile`: the `release` recipe.
- `docs/self-hosting.md`:
  - §1 replaced by `just release` / `deploy/release.sh` and the publish step (`--push`, registry login);
  - §2B gets the host update units and the `factory.env` line;
  - §4 gets the Outpost `outpost.env` lines (`JIDOKA_OUTPOST_UPDATE_COMMAND=<absolute path>/deploy/update-outpost.sh`, `JIDOKA_OUTPOST_RELEASE_IMAGE`), noting that no path may contain a space;
  - §5's self-update bullet becomes a short end-to-end "release, then click Update" walk-through with the failure behaviour (what the admin sees, `:previous` rollback).
- `CONTEXT.md`: no new term (`Factory`, `Outpost` are enough); the docs avoid the `_Avoid_` words and name no issue number.

## Tests (the gate runs only Rust, so the scripts are exercised from Rust integration tests that spawn `sh` with a stub `podman` on `PATH`; each test uses its own directory under `std::env::temp_dir()`, as other tests here do)

`crates/factory-cli/tests/deploy_scripts.rs`:
- `release.sh`: a dirty tree is refused with no build; a clean temporary git repo with a copy of the script builds with `JIDOKA_BUILD_SHA=<that sha>`, tags `<repo>:<sha>` and `:latest`, writes `dist/jidoka-outpost` with a matching `.sha256`, and does not push without `--push` but pushes both tags with it; a bad repo name or a failing build leaves no `dist/` file and no leftover container.
- `update-factory.sh`: a bad tag (`-x`, `a;b`, empty id) exits 2 with no `request` written; a thread playing the host writes `<id> ok` and the script exits 0; `<id> error boom` gives exit 1 with `boom` on stderr; a result for another id is ignored; no result within `JIDOKA_UPDATE_WAIT_SECS=1` gives a timeout error and removes `request`.
- `update-factory-host.sh`: a failing pull writes an error result, runs no `tag`, removes `request`; success tags `:previous` before `:latest` and writes `<id> ok`; a tampered request is rejected.
- Contract test: `jidoka_factory_cli::update::run_command` run directly on `update-factory.sh` with `JIDOKA_UPDATE_ID` / `JIDOKA_TARGET_VERSION` in the environment, proving the script works under the real shell-free runner and that its stderr reaches the error string.

`crates/outpost-cli/tests/deploy_scripts.rs`:
- `update-outpost.sh`: success installs an executable at `JIDOKA_OUTPOST_BIN_DIR` and leaves no `.jidoka-outpost.new.*` or temp directory; a failing pull, a failing `cp`, and a non-runnable extracted file each leave an existing installed binary byte-for-byte unchanged, exit non-zero with a concise stderr; an invalid tag and a missing `JIDOKA_OUTPOST_RELEASE_IMAGE` are refused before any engine call.
- `install-outpost.sh`: missing source exits 1; success replaces atomically with no temporary left behind.
- Contract test: `jidoka_outpost_cli::update::run_update_command` runs `update-outpost.sh` end to end against the stub.

Verification: `just ci test 'binary(deploy_scripts)'` for each crate, then `just ci gate`. The scripts add no `src/` Rust, so the CRAP and coverage floors are unaffected.

## Out of scope

- A CI workflow that publishes releases, signing, and multi-architecture images (the Dockerfile's base is `amd64` only).
- A one-click Compose Factory update (see below), and any change to the updater contract in `update.rs`.
- Changing `parse_command_argv` to honour quotes.

## Unsure / for the developer to confirm

- **Compose.** A restarted Compose container keeps its old image, so one-click Factory update is documented for Quadlet only. Making Compose work needs a host-side `compose up -d` that races with the Factory writing its `completed` row; I left it out rather than pick a racy design.
- **The relay.** It exists only because the update command runs inside the container. If the Factory is later run directly on the host, `update-factory.sh` could pull and tag itself; the relay's request/result files are the part to delete then.
- **Outpost hosts need `podman` or `docker`** (`JIDOKA_RELEASE_ENGINE`, default `podman`) to pull the image. If Outposts must work without one, the release would also have to publish `dist/jidoka-outpost` to a URL and `update-outpost.sh` would `curl` it and check the `.sha256`; I chose the single artifact.
- **`--help` as the smoke test** assumes the Outpost CLI exits 0 on `--help` (clap); check before relying on it.
- **Timeout.** The Factory's 300 s covers the 240 s default wait; a very slow registry pull would show as a timeout error and the pull may finish afterwards without the `latest` tag moving (the host worker still tags it). The developer should decide whether the host worker should skip tagging when it finds no live `request` after the pull.
- The `:latest` default for an admin who types no version trusts the registry's `latest`; the UI shows no tag for it.
