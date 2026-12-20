#!/usr/bin/env sh
# JIDOKA_UPDATE_COMMAND of a Quadlet Factory. Runs inside the container, which cannot change the image its own
# systemd unit starts, so it hands the request to the host through the data volume and waits for the answer:
# deploy/update-factory-host.sh, started by jidoka-factory-update.path, pulls the image and moves the local tag.
# The Factory exits when this succeeds, and systemd recreates the container from the new tag.
# Environment: JIDOKA_UPDATE_ID, JIDOKA_TARGET_VERSION (an image tag; default latest), JIDOKA_UPDATE_DIR
# (default /data/update), JIDOKA_UPDATE_WAIT_SECS (default 240, inside the Factory's 300 s limit).
set -eu

valid() {
  case "$1" in
    '' | [!A-Za-z0-9_]* | *[!A-Za-z0-9_.-]*) return 1 ;;
  esac
  [ "${#1}" -le 128 ]
}

id="${JIDOKA_UPDATE_ID:-}"
tag="${JIDOKA_TARGET_VERSION:-latest}"
dir="${JIDOKA_UPDATE_DIR:-/data/update}"
wait_secs="${JIDOKA_UPDATE_WAIT_SECS:-240}"

valid "$id" || { echo "error: invalid JIDOKA_UPDATE_ID" >&2; exit 2; }
valid "$tag" || { echo "error: invalid image tag in JIDOKA_TARGET_VERSION: $tag" >&2; exit 2; }
case "$wait_secs" in
  '' | *[!0-9]*) echo "error: invalid JIDOKA_UPDATE_WAIT_SECS: $wait_secs" >&2; exit 2 ;;
esac

mkdir -p "$dir"
trap 'rm -f "$dir/request.tmp"' EXIT
trap 'exit 1' HUP INT TERM
rm -f "$dir/result"
printf '%s %s\n' "$id" "$tag" >"$dir/request.tmp"
mv -f "$dir/request.tmp" "$dir/request"

elapsed=0
while :; do
  if [ -f "$dir/result" ]; then
    rid=
    status=
    msg=
    read -r rid status msg <"$dir/result" || true
    if [ "$rid" = "$id" ]; then
      rm -f "$dir/result"
      [ "$status" = "ok" ] && exit 0
      rm -f "$dir/request"
      echo "error: ${msg:-the host update failed}" >&2
      exit 1
    fi
  fi
  [ "$elapsed" -lt "$wait_secs" ] || break
  sleep 1
  elapsed=$((elapsed + 1))
done

rm -f "$dir/request"
echo "error: no answer from the host within ${wait_secs}s; is jidoka-factory-update.path active?" >&2
exit 1
