# The Rust that the emitter writes from the TypeSpec contracts in `api/`, committed in the crate that uses it.

# Regenerate the Rust of `api/protocol` and `api/contract` into `crates/protocol` and `crates/contract`.
api:
    #!/usr/bin/env bash
    set -euo pipefail
    (cd api && bun install --frozen-lockfile --omit=dev >/dev/null)
    for contract in protocol contract; do
        (cd api && bunx tsp compile "$contract")
        rustfmt --edition 2024 "crates/$contract"/src/generated/*.rs
    done

# Fail when a fresh generation differs from the committed files.
api-check:
    #!/usr/bin/env bash
    set -euo pipefail
    (cd api && bun install --frozen-lockfile --omit=dev >/dev/null)
    stale=0
    for contract in protocol contract; do
        fresh="$PWD/tmp/api-check/$contract"
        rm -rf "$fresh"
        mkdir -p "$fresh"
        (cd api && bunx tsp compile "$contract" --option "@martynovs/typespec-rust-api.emitter-output-dir=$fresh")
        rustfmt --edition 2024 "$fresh"/*.rs
        diff -r "$fresh" "crates/$contract/src/generated" || { echo "api-check: crates/$contract/src/generated is stale: run just api" >&2; stale=1; }
    done
    exit "$stale"
