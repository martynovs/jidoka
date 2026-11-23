# The CI recipes: `just ci <recipe>` submits the `.wrq.toml` entry of that name to wrq, the CI queue, which runs the recipe of the root `justfile`
# of that name in CI's image on the CI host (`just/ci/run.sh`); `image` builds that image. Rust is built and tested there and nowhere else:
# the output of a run is in `tmp/ci-<recipe>.log`, and only its result and what says why it failed are printed (`just/scripts/quiet.sh`).

# The recipes run in the repository's root, where the paths below are relative to.
set working-directory := ".."

# The docker of the host wrq's client reaches, where `image` builds.
ci_context := env("WRQ_CONTEXT", "")

# The whole check on wrq: `just gate` in CI's image.
[no-exit-message]
gate:
    @just/scripts/quiet.sh ci-gate just/ci/run.sh gate

# Format check, then clippy, on wrq.
[no-exit-message]
check:
    @just/scripts/quiet.sh ci-check just/ci/run.sh check

# Only the tests a nextest filterset selects, on wrq: `just ci test 'test(name)'`.
[no-exit-message]
test filter:
    @just/scripts/quiet.sh ci-test just/ci/run.sh test {{ quote(filter) }}

# The tests that need Postgres, and the replays against the Quint models, on wrq against a throwaway Postgres.
[no-exit-message]
itest:
    @just/scripts/quiet.sh ci-itest just/ci/run.sh itest

# Every model under `specs/` on Quint's simulator, with its replay, on wrq.
[no-exit-message]
quint:
    @just/scripts/quiet.sh ci-quint just/ci/run.sh quint

# Build CI's image, `<rust>-<image revision>`, on the target docker, tagged with its architecture. Moving Rust also moves rust-toolchain.toml.
[no-exit-message]
image tag:
    @just/scripts/quiet.sh ci-image {{ just_executable() }} ci image-run {{ quote(tag) }}

[private]
image-run tag:
    #!/usr/bin/env bash
    set -euo pipefail
    tag='{{ tag }}' context='{{ ci_context }}'
    [[ "$tag" =~ ^[0-9]+\.[0-9]+\.[0-9]+-[0-9]+$ ]] || { echo "the tag is <rust>-<image revision>, e.g. 1.99.1-1: $tag" >&2; exit 1; }
    grep -qx "channel = \"${tag%%-*}\"" rust-toolchain.toml \
        || { echo "the tag's Rust ${tag%%-*} is not rust-toolchain.toml's channel" >&2; exit 1; }
    if [ -z "$context" ]; then context="$(wrq config show | sed -n 's/^context = \([^ ]*\) .*/\1/p')"; fi
    docker=(docker --context "$context")
    arch="$("${docker[@]}" info --format '{{ "{{" }}.Architecture{{ "}}" }}')"
    case "$arch" in
        x86_64|amd64) arch=amd64 ;;
        aarch64|arm64) arch=arm64 ;;
        *) echo "no CI image for a docker on $arch" >&2; exit 1 ;;
    esac
    image="localhost/jidoka-ci:$tag-$arch"
    if "${docker[@]}" image inspect "$image" >/dev/null 2>&1; then
        echo "$image is already on the $context docker: take the next revision of the tag" >&2
        exit 1
    fi
    echo "[progress] building $image on the $context docker"
    # The builder of the context is a container of its own, which keeps the result in its cache unless the build loads it into the daemon's
    # store, where the jobs find it; it is stopped after the build, even on failure.
    trap '"${docker[@]}" buildx stop "$context" >/dev/null 2>&1 || true' EXIT
    "${docker[@]}" buildx build --builder "$context" --load --platform "linux/$arch" --build-arg RUST="${tag%%-*}" \
        -f ci/image.Dockerfile -t "$image" ci
    echo "$image"
