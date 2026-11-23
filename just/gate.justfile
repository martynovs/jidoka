# The gate: the suite under coverage, then CRAP and the per-function coverage floor.

# Per-function line-coverage floor (percent).
cov_floor := "90"

# Take the first integer only: digits in a trailing comment must not enter the threshold.
crap_threshold := shell("v=$(sed -nE 's/^threshold[[:space:]]*=[[:space:]]*([0-9]+).*/\\1/p' .cargo-crap.toml 2>/dev/null | head -n1); echo ${v:-30}")

# `tmp/` holds what the recipes generate (the API check's fresh copy) and `target/` the build scripts' output: a checkout with no `.git`, as
# CI's, would not have them ignored.
# Build scripts run outside the instrumented binary. Keep main.rs: integration tests cover the binary end to end.
crap_excludes := "--exclude '**/tmp/**' --exclude '**/target/**' --exclude '**/tests/**' --exclude '**/examples/**' --exclude '**/benches/**' --exclude '**/build.rs' --exclude '**/generated/**' --exclude '**/factory-store-pg/**' --exclude '**/outpost-store-pg/**' --exclude '**/factory-cli/src/engine.rs' --exclude '**/outpost-cli/src/engine.rs'"

# Instrument and lint in one build: clippy alone only checks types and cannot supply the test build's objects.
# The workspace wrapper limits clippy to our crates; RUSTFLAGS carries -D warnings into the instrumented build.
lint_env := "env RUSTC_WORKSPACE_WRAPPER=clippy-driver RUSTFLAGS='-D warnings'"

# Collect tmp/lcov.info: the suite under coverage, linted in the same build.
lcov:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p tmp
    # Prefer installed llvm-tools: a toolchain without the component (Homebrew's) cannot merge profiles.
    if command -v llvm-profdata >/dev/null 2>&1; then
        export LLVM_COV="$(command -v llvm-cov)"
        export LLVM_PROFDATA="$(command -v llvm-profdata)"
    fi
    cargo llvm-cov clean --workspace
    {{ lint_env }} cargo llvm-cov nextest --workspace --no-fail-fast --lcov --output-path tmp/lcov.info 2>&1 | tee tmp/nextest.log | tail -50

# Generate a CRAP report.
crap: lcov
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }}

# Gate CRAP against the committed baseline.
crap-gate: lcov crap-check

# Check the per-function coverage floor.
coverage: lcov coverage-check

# Regenerate the committed CRAP baseline.
crap-baseline: lcov
    #!/usr/bin/env bash
    set -euo pipefail
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }} --format json --output tmp/crap-full.json
    WS_ROOT="$(pwd)"
    # Normalize paths; cargo-crap diagnostics carry host paths and do not enter the baseline predicate.
    jq --argjson t {{ crap_threshold }} --arg ws "$WS_ROOT/" \
        '.entries |= (map(select(.crap > $t)) | map(.file |= sub("^" + $ws; "")))
         | del(.diagnostics)' \
        tmp/crap-full.json > .cargo-crap.json
    echo "Wrote .cargo-crap.json with $(jq '.entries | length' .cargo-crap.json) over-threshold entries"

# The whole check: format, clippy, the suite under coverage, then CRAP and the coverage floor.
[no-exit-message]
gate:
    @just/scripts/quiet.sh gate {{ just_executable() }} gate-run

[private]
gate-run: fmt-check clippy layers api-check lcov crap-check coverage-check

# Fail on a CRAP regression, or a new function over the threshold, against `.cargo-crap.json`. Reads tmp/lcov.info.
[private]
crap-check:
    #!/usr/bin/env bash
    set -euo pipefail
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }} \
        --baseline .cargo-crap.json --format json --output tmp/crap-delta.json >/dev/null
    bad=$(jq --argjson t {{ crap_threshold }} \
        '[.entries[] | select(.status == "regressed" or (.status == "new" and .crap > $t))] | length' \
        tmp/crap-delta.json)
    if [ "$bad" -gt 0 ]; then
        echo "CRAP gate FAILED: $bad offending entries (regressed or new-over-threshold)"
        jq -r --argjson t {{ crap_threshold }} \
            '.entries | map(select(.status == "regressed" or (.status == "new" and .crap > $t))) | sort_by(-.crap) | .[]
             | "  crap \(.crap) (\(.status), cyclomatic \(.cyclomatic), coverage \(.coverage)%)  \(.function)  [\(.file):\(.line)]"' \
            tmp/crap-delta.json
        exit 1
    fi
    echo "CRAP gate PASSED: no regressions, no new over-threshold functions"

# Fail naming each function below the coverage floor. Reads tmp/lcov.info.
[private]
coverage-check:
    #!/usr/bin/env bash
    set -euo pipefail
    # cargo-crap reports percentages, not fractions: compare against 90, never 0.90.
    cargo crap --lcov tmp/lcov.info {{ crap_excludes }} --format json --output tmp/crap-now.json >/dev/null
    under=$(jq --argjson f {{ cov_floor }} -r '[.entries[] | select(.coverage < $f)] | length' tmp/crap-now.json)
    if [ "$under" -gt 0 ]; then
        echo "Coverage floor FAILED: $under function(s) below {{ cov_floor }}%"
        # null means absent data, not a low percentage.
        jq --argjson f {{ cov_floor }} -r '.entries[] | select(.coverage < $f)
            | "  \(if .coverage == null then "no coverage data" else "\(.coverage)%" end)  \(.function)  [\(.file)]"' \
            tmp/crap-now.json | sort -n
        exit 1
    fi
    echo "Coverage floor PASSED: every function ≥{{ cov_floor }}% line coverage"
