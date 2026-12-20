#!/usr/bin/env sh
# Build the Factory image of the checked-out commit, tag it with that commit and `latest`, and export the matching
# jidoka-outpost binary to dist/. Publishes both tags only with --push.
# Usage:
#   ./deploy/release.sh [--push] <image-repo>        e.g. registry.example.com/jidoka/factory
# JIDOKA_RELEASE_ENGINE selects the container engine (default podman; docker honours DOCKER_CONTEXT).
set -eu

push=0
if [ "${1:-}" = "--push" ]; then
  push=1
  shift
fi
if [ "$#" -ne 1 ]; then
  echo "usage: $0 [--push] <image-repo>" >&2
  exit 2
fi
repo="$1"
case "$repo" in
  '' | -* | *[!a-z0-9._/:-]*)
    echo "error: invalid image repository: $repo" >&2
    exit 2
    ;;
esac

engine="${JIDOKA_RELEASE_ENGINE:-podman}"
root=$(cd "$(dirname "$0")/.." && pwd)

if [ -n "$(git -C "$root" status --porcelain)" ]; then
  echo "error: the working tree is not clean; commit or stash first so the image matches its commit" >&2
  exit 1
fi
sha=$(git -C "$root" rev-parse --short=12 HEAD)

"$engine" build -f "$root/ci/factory.Dockerfile" --build-arg "JIDOKA_BUILD_SHA=$sha" \
  -t "$repo:$sha" -t "$repo:latest" "$root"

dist="$root/dist"
mkdir -p "$dist"
cid=
cleanup() {
  [ -z "$cid" ] || "$engine" rm -f "$cid" >/dev/null 2>&1 || true
  rm -f "$dist/jidoka-outpost.new" "$dist/jidoka-outpost.sha256.new"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

cid=$("$engine" create "$repo:$sha")
"$engine" cp "$cid:/usr/local/bin/jidoka-outpost" "$dist/jidoka-outpost.new"
chmod 0755 "$dist/jidoka-outpost.new"
hash=$(sha256sum "$dist/jidoka-outpost.new" | cut -d ' ' -f 1)
printf '%s  jidoka-outpost\n' "$hash" >"$dist/jidoka-outpost.sha256.new"
mv -f "$dist/jidoka-outpost.new" "$dist/jidoka-outpost"
mv -f "$dist/jidoka-outpost.sha256.new" "$dist/jidoka-outpost.sha256"

if [ "$push" -eq 1 ]; then
  "$engine" push "$repo:$sha"
  "$engine" push "$repo:latest"
fi

echo "built $repo:$sha (also :latest) and $dist/jidoka-outpost"
