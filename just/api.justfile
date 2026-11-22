# The Rust that the emitter writes from the TypeSpec contracts in `api/`, committed in the crate that uses it.

# Regenerate the Rust of `api/protocol` into `crates/protocol`.
api:
    #!/usr/bin/env bash
    set -euo pipefail
    (cd api && bun install --frozen-lockfile >/dev/null && bunx tsp compile protocol)
    rustfmt --edition 2024 crates/protocol/src/generated/*.rs

# Fail when a fresh generation differs from the committed files.
api-check:
    #!/usr/bin/env bash
    set -euo pipefail
    fresh="$PWD/tmp/api-check"
    rm -rf "$fresh"
    mkdir -p "$fresh"
    (cd api && bun install --frozen-lockfile >/dev/null && bunx tsp compile protocol --option "@martynovs/typespec-rust-api.emitter-output-dir=$fresh")
    rustfmt --edition 2024 "$fresh"/*.rs
    diff -r "$fresh" crates/protocol/src/generated || { echo "api-check: crates/protocol/src/generated is stale: run just api" >&2; exit 1; }
