#!/usr/bin/env bash
# `just/scripts/quiet.sh <name> <command…>`: runs a public recipe's work with its whole output in `tmp/<name>.log` and prints only a result
# line and, when it failed, the lines that say why, so a long run does not fill an agent's context. Read the log for the rest.
# While the run lasts it also prints the log's `[progress] …` lines as they come, so a long run does not look stuck.
set -uo pipefail
cd "$(dirname "$0")/../.." || exit 1
name="$1"
shift
mkdir -p tmp
log="tmp/$name.log"
: >"$log"
began="$SECONDS"
set -m
"$@" >>"$log" 2>&1 </dev/null &
pid=$!
set +m
# The job leads its own process group (`set -m`), and an interrupt goes to the whole group: a background job of a non-interactive shell
# would otherwise keep running, with everything it started.
trap 'kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null' INT TERM
shown=0
while kill -0 "$pid" 2>/dev/null; do
    sleep 1
    # The progress lines of the log past those already shown.
    total="$(grep -c '^\[progress\] ' "$log" || true)"
    if [ "$total" -gt "$shown" ]; then
        grep '^\[progress\] ' "$log" | tail -n "+$((shown + 1))" | head -n "$((total - shown))" | sed 's/^\[progress\] //'
        shown="$total"
    fi
done
wait "$pid"
status=$?
took="$((SECONDS - began))s"
total="$(grep -c '^\[progress\] ' "$log" || true)"
[ "$total" -le "$shown" ] || grep '^\[progress\] ' "$log" | tail -n "+$((shown + 1))" | sed 's/^\[progress\] //'
if [ "$status" -eq 0 ]; then
    echo "$name: passed in $took, log $log"
    exit 0
fi
echo "$name: FAILED (exit $status) in $took, log $log"
# In a CI job the log is gone with the container: the whole of it goes to the output of the job, which `just ci` keeps in its own log.
if [ -n "${JIDOKA_CI_RUN:-}" ]; then cat "$log"; [ ! -e tmp/nextest.log ] || cat tmp/nextest.log; exit "$status"; fi
export LC_ALL=C
# What says why, deduplicated and capped; the log's tail when nothing matches.
errors="$(tr '\r' '\n' <"$log" | sed "s/$(printf '\033')\[[0-9;?]*[A-Za-z]//g" \
    | grep -E -A3 '^(error(\[[A-Za-z0-9_-]+\])?: |model |CRAP gate|Coverage floor|Diff in )| (FAIL|TIMEOUT|SIGABRT|SIGSEGV) +\[|panicked at|^ +--> ' \
    | grep -v -E '^(--|error: (recipe|command) )' | awk '!seen[$0]++' | head -40)"
if [ -n "$errors" ]; then echo "$errors"; else tail -n 20 "$log"; fi
exit "$status"
