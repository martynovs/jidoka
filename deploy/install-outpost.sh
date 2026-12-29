#!/usr/bin/env sh
# Atomically install or upgrade the shared jidoka-outpost executable.
# Usage:
#   ./deploy/install-outpost.sh <path-to-jidoka-outpost-binary> [install-bin-dir]
set -eu

if [ "$#" -lt 1 ]; then
  echo "usage: $0 <path-to-jidoka-outpost-binary> [install-bin-dir]" >&2
  exit 2
fi

SRC="$1"
BIN_DIR="${2:-/usr/local/bin}"

if [ ! -f "$SRC" ]; then
  echo "error: binary not found: $SRC" >&2
  exit 1
fi

mkdir -p "$BIN_DIR"
TMP="$BIN_DIR/.jidoka-outpost.new.$$"
trap 'rm -f "$TMP"' EXIT HUP INT TERM
cp "$SRC" "$TMP"
chmod 0755 "$TMP"
mv -f "$TMP" "$BIN_DIR/jidoka-outpost"

echo "installed $BIN_DIR/jidoka-outpost"
