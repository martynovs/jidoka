# The integration tests that need a system outside the repository: the Postgres engines of the two stores (a throwaway Postgres in Docker
# that this starts and removes) and the `hc` adapter (the `hc` on this machine, whose terminals it starts and ends). Their tests are
# ignored in the gate, which every test in it keeps under five seconds without any such system; this is the small set run on request.

# Run the tests that need Postgres or `hc`.
[no-exit-message]
itest:
    @just/scripts/quiet.sh itest {{ just_executable() }} itest-run

[private]
itest-run:
    #!/usr/bin/env bash
    set -euo pipefail
    name="jidoka-pg-$$"
    docker run -d --rm --name "$name" -e POSTGRES_PASSWORD=jidoka -p 127.0.0.1::5432 postgres:17-alpine >/dev/null
    trap 'docker rm -f "$name" >/dev/null 2>&1 || true' EXIT
    until docker exec "$name" pg_isready -U postgres -h 127.0.0.1 >/dev/null 2>&1; do sleep 0.5; done
    port="$(docker port "$name" 5432/tcp | head -n1 | sed 's/.*://')"
    echo "[progress] postgres is up on port $port"
    JIDOKA_PG_URL="postgres://postgres:jidoka@127.0.0.1:$port/postgres" {{ just_executable() }} itest-nextest {{ itest_packages }} -p jidoka-outpost-driver

# The Postgres and replay tests of `itest` against the Postgres that `JIDOKA_PG_URL` names, in CI's image on wrq: the `hc` adapter's tests need
# the `hc` of a machine and are left to `just itest`.
[private]
itest-ci:
    {{ just_executable() }} itest-nextest {{ itest_packages }}

# The packages whose ignored tests `itest` runs, besides the `hc` adapter's.
itest_packages := "-p jidoka-factory-store-pg -p jidoka-outpost-store-pg -p jidoka-factory-cli -p jidoka-outpost-cli"

[private]
itest-nextest *packages:
    cargo nextest run --profile itest {{ packages }} --run-ignored only --no-tests=fail
