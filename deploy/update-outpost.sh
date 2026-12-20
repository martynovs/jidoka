#!/usr/bin/env sh
# JIDOKA_OUTPOST_UPDATE_COMMAND: takes the jidoka-outpost binary out of the released Factory image and installs it
# atomically with the install-outpost.sh next to this script. Any failure before that leaves the installed binary alone.
# Environment: JIDOKA_OUTPOST_RELEASE_IMAGE (required), JIDOKA_TARGET_VERSION (an image tag; default latest),
# JIDOKA_OUTPOST_BIN_DIR (default ~/.local/bin), JIDOKA_RELEASE_ENGINE (default podman).
set -eu

image="${JIDOKA_OUTPOST_RELEASE_IMAGE:-}"
tag="${JIDOKA_TARGET_VERSION:-latest}"
bin_dir="${JIDOKA_OUTPOST_BIN_DIR:-$HOME/.local/bin}"
engine="${JIDOKA_RELEASE_ENGINE:-podman}"
here=$(dirname "$0")

case "$image" in
  '' | -* | *[!a-z0-9._/:-]*) echo "error: JIDOKA_OUTPOST_RELEASE_IMAGE is unset or invalid" >&2; exit 2 ;;
esac
case "$tag" in
  '' | [!A-Za-z0-9_]* | *[!A-Za-z0-9_.-]*) echo "error: invalid image tag in JIDOKA_TARGET_VERSION: $tag" >&2; exit 2 ;;
esac
[ "${#tag}" -le 128 ] || { echo "error: image tag is longer than 128 characters" >&2; exit 2; }
[ -x "$here/install-outpost.sh" ] || { echo "error: $here/install-outpost.sh is missing or not executable" >&2; exit 1; }

work=$(mktemp -d "$(dirname "$bin_dir")/.jidoka-outpost-update.XXXXXX")
cid=
cleanup() {
  [ -z "$cid" ] || "$engine" rm -f "$cid" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

"$engine" pull -q "$image:$tag" >/dev/null
cid=$("$engine" create "$image:$tag")
"$engine" cp "$cid:/usr/local/bin/jidoka-outpost" "$work/jidoka-outpost"
chmod 0755 "$work/jidoka-outpost"
if ! "$work/jidoka-outpost" --help >/dev/null 2>&1; then
  echo "error: the jidoka-outpost of $image:$tag does not run on this host" >&2
  exit 1
fi
"$here/install-outpost.sh" "$work/jidoka-outpost" "$bin_dir" >/dev/null
