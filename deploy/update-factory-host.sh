#!/usr/bin/env sh
# Host side of the Factory update, run by jidoka-factory-update.service when the Factory container writes
# <update dir>/request (see update-factory.sh). The request comes from a container, so it is validated again.
# Pulls $JIDOKA_RELEASE_IMAGE:<tag>; only then tags the running image :previous and the pulled one :latest.
# Environment: JIDOKA_RELEASE_IMAGE (required), JIDOKA_UPDATE_DIR (default ~/.local/share/jidoka-factory/update),
# JIDOKA_RELEASE_ENGINE (default podman).
set -eu

valid() {
  case "$1" in
    '' | [!A-Za-z0-9_]* | *[!A-Za-z0-9_.-]*) return 1 ;;
  esac
  [ "${#1}" -le 128 ]
}

image="${JIDOKA_RELEASE_IMAGE:-}"
dir="${JIDOKA_UPDATE_DIR:-$HOME/.local/share/jidoka-factory/update}"
engine="${JIDOKA_RELEASE_ENGINE:-podman}"
local_image=localhost/jidoka-factory
req="$dir/request"

case "$image" in
  '' | -* | *[!a-z0-9._/:-]*) echo "error: JIDOKA_RELEASE_IMAGE is unset or invalid" >&2; exit 2 ;;
esac
[ -f "$req" ] || exit 0

trap 'rm -f "$req" "$dir/result.tmp"' EXIT
trap 'exit 1' HUP INT TERM

id=
tag=
extra=
read -r id tag extra <"$req" || true
if ! valid "$id" || [ -n "$extra" ]; then
  echo "error: malformed update request" >&2
  exit 1
fi

reply() {
  printf '%s %s\n' "$id" "$*" >"$dir/result.tmp"
  mv -f "$dir/result.tmp" "$dir/result"
}

if ! valid "$tag"; then
  reply error "invalid image tag: $tag"
  exit 1
fi
if ! out=$("$engine" pull -q "$image:$tag" 2>&1 >/dev/null); then
  reply error "pull of $image:$tag failed: $(printf '%s' "$out" | tail -n 1 | tr -d '\r' | cut -c 1-200)"
  exit 1
fi

# The Factory stopped waiting (its script timed out): it has reported the failure, so the image stays.
if [ "$(cat "$req" 2>/dev/null)" != "$id $tag" ]; then
  echo "error: the update request is gone; $image:$tag pulled but not activated" >&2
  exit 1
fi
if ! out=$("$engine" tag "$local_image:latest" "$local_image:previous" 2>&1 &&
  "$engine" tag "$image:$tag" "$local_image:latest" 2>&1); then
  reply error "tagging failed: $(printf '%s' "$out" | tail -n 1 | cut -c 1-200)"
  exit 1
fi
reply ok
