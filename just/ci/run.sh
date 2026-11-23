#!/usr/bin/env bash
# `just ci <recipe> [argument]`: the entry of that name in `.wrq.toml`, submitted to wrq, the CI queue, and waited for. The entry is the job's
# only configuration; the argument is the run's input (a filterset), never a limit. The job's output is this script's, and its exit status is
# wrq's: the container's, else 137 (memory), 124 (timeout), 130 (cancelled), 70 (a fault of wrq or its host).
set -euo pipefail
cd "$(dirname "$0")/../.."
recipe="$1"
shift
case "$recipe" in
    test) [[ "${1:-}" =~ [^[:space:]] ]] || { echo "ci test needs a non-empty nextest filterset: just ci test '<filterset>'" >&2; exit 1; } ;;
esac
command=(wrq run "$recipe")
[ -z "${1:-}" ] || command+=(-- "$1")
# `wrq run` cancels its job on TERM or INT but dies on HUP with the job still queued: it ignores HUP, and this script passes all three on as TERM.
(trap '' HUP; exec "${command[@]}") &
wrq_pid=$!
cancel() { kill -s TERM "$wrq_pid" 2>/dev/null || true; }
trap cancel TERM INT HUP
status=0
wait "$wrq_pid" || status=$?
# A trapped signal ends the first `wait` early: wrq is still cancelling the job, and the second returns its status.
while kill -0 "$wrq_pid" 2>/dev/null; do wait "$wrq_pid" || status=$?; done
exit "$status"
