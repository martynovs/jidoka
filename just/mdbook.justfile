# Validate the C4 model, open the live editor (ui) or build the interactive site (build).
architecture mode="check":
    #!/usr/bin/env bash
    set -euo pipefail
    case "$1" in
        check) likec4 validate architecture ;;
        ui) likec4 start --no-use-dot architecture ;;
        build)
            likec4 validate architecture
            likec4 build --no-use-dot --no-build-webcomponent --use-hash-history --base ./ --theme dark \
                --title 'Jidoka architecture' -o "$PWD/tmp/mdbook/c4" architecture
            ;;
        *) echo 'usage: just architecture [check|ui|build]' >&2; exit 1 ;;
    esac

# Check the links between decisions, C4 owners, models, contracts and tests.
anchr-check:
    anchr check

# Build the handbook, C4 views and both API contracts together under tmp/mdbook.
mdbook: anchr-check
    mdbook build mdbook
    @just architecture build
    bash api/viewer/build.sh "$PWD/tmp/mdbook/api"
    bun just/scripts/check-book.js

# Serve the complete site, including interactive viewers, on loopback.
mdbook-serve port="3000": mdbook
    bun just/scripts/serve-book.js "$1"
