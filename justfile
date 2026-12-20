# The recipe arguments reach the shell as "$@", so a nextest filterset with parentheses is not parsed by it.
set positional-arguments

mod ci 'just/ci.justfile'
import 'just/api.justfile'
import 'just/gate.justfile'
import 'just/layers.justfile'
import 'just/itest.justfile'
import 'just/quint.justfile'

# List available recipes.
default:
    @just --list

# Build the Factory image of HEAD and export its jidoka-outpost to dist/ (deploy/release.sh): `just release [--push] <image-repo>`.
release *args:
    deploy/release.sh "$@"

# Format all code.
fmt:
    cargo fmt --all

# Check formatting, changing nothing.
fmt-check:
    cargo fmt --all --check

# Lint the workspace (pedantic + strict), warnings denied.
clippy:
    cargo clippy --workspace --all-targets -- -D warnings

# Format check, then clippy with warnings as errors.
[no-exit-message]
check:
    @just/scripts/quiet.sh check {{ just_executable() }} check-run

[private]
check-run: fmt-check clippy

# Run the suite with nextest; extra arguments go to it, e.g. `just test -E 'test(prints)'`.
[no-exit-message]
test *args:
    @just/scripts/quiet.sh test {{ just_executable() }} test-run "$@"

[private]
test-run *args:
    cargo nextest run --workspace --no-fail-fast "$@"
