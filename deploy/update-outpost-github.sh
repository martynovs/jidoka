#!/usr/bin/env bash
# Download, SHA-256 verify, and atomically install jidoka-outpost from GitHub Releases.
# Suitable for JIDOKA_OUTPOST_UPDATE_COMMAND (direct exec, no shell metacharacters).
set -euo pipefail

export PATH="/opt/homebrew/bin:/usr/local/bin:${HOME}/.local/bin:${PATH:-/usr/bin:/bin}"
if ! command -v gh >/dev/null 2>&1; then
  echo "update-outpost-github: gh CLI not found on PATH" >&2
  exit 1
fi

REPO="${JIDOKA_RELEASE_REPO:-martynovs/jidoka}"
TAG="${JIDOKA_TARGET_VERSION:-outpost-latest}"
BIN_PATH="${JIDOKA_OUTPOST_BIN:-$HOME/.local/bin/jidoka-outpost}"

if [[ ! "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
  echo "update-outpost-github: invalid release repo: $REPO" >&2
  exit 1
fi

case "$TAG" in
  ""|.|..|*..*|*[!A-Za-z0-9._-]*|-*)
    echo "update-outpost-github: invalid target version: $TAG" >&2
    exit 1
    ;;
esac

if [ -d "$BIN_PATH" ]; then
  echo "update-outpost-github: destination is a directory: $BIN_PATH" >&2
  exit 1
fi

OS="$(uname -s)"
ARCH="$(uname -m)"
case "${OS}/${ARCH}" in
  Darwin/arm64)  TARGET="aarch64-apple-darwin" ;;
  Linux/x86_64)  TARGET="x86_64-unknown-linux-gnu" ;;
  *)
    echo "update-outpost-github: unsupported platform ${OS}/${ARCH}" >&2
    exit 1
    ;;
esac

TARBALL="jidoka-outpost-${TARGET}.tar.gz"
BIN_DIR="$(dirname "$BIN_PATH")"
mkdir -p "$BIN_DIR"

WORK_DIR="$(mktemp -d)"
STAGED=""
cleanup() {
  rm -rf "$WORK_DIR"
  if [ -n "$STAGED" ]; then
    rm -f "$STAGED"
  fi
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

gh release download "$TAG" \
  --repo "$REPO" \
  --pattern "$TARBALL" \
  --pattern "SHA256SUMS.txt" \
  --dir "$WORK_DIR"

EXPECTED="$(awk -v file="$TARBALL" '{
  sub(/\r$/, "")
  f = $2
  sub(/^\*/, "", f)
  if (f == file) { print tolower($1); exit }
}' "$WORK_DIR/SHA256SUMS.txt")"
if [[ ! "$EXPECTED" =~ ^[0-9a-f]{64}$ ]]; then
  echo "update-outpost-github: invalid or missing checksum for $TARBALL" >&2
  exit 1
fi

if command -v sha256sum >/dev/null 2>&1; then
  ACTUAL_LINE="$(sha256sum "$WORK_DIR/$TARBALL")"
elif command -v shasum >/dev/null 2>&1; then
  ACTUAL_LINE="$(shasum -a 256 "$WORK_DIR/$TARBALL")"
else
  echo "update-outpost-github: neither sha256sum nor shasum found on PATH" >&2
  exit 1
fi
ACTUAL="$(printf '%s' "${ACTUAL_LINE%% *}" | tr '[:upper:]' '[:lower:]')"

if [ "$ACTUAL" != "$EXPECTED" ]; then
  echo "update-outpost-github: checksum mismatch for $TARBALL" >&2
  exit 1
fi

tar -xzf "$WORK_DIR/$TARBALL" -C "$WORK_DIR" jidoka-outpost
if [ ! -f "$WORK_DIR/jidoka-outpost" ] || [ -L "$WORK_DIR/jidoka-outpost" ]; then
  echo "update-outpost-github: extracted jidoka-outpost is not a regular file" >&2
  exit 1
fi
chmod 0755 "$WORK_DIR/jidoka-outpost"
"$WORK_DIR/jidoka-outpost" --version >/dev/null

STAGED="$(mktemp "${BIN_DIR}/.jidoka-outpost.XXXXXX")"
cp "$WORK_DIR/jidoka-outpost" "$STAGED"
chmod 0755 "$STAGED"
mv -f "$STAGED" "$BIN_PATH"
STAGED=""
echo "updated $BIN_PATH from $REPO@$TAG ($TARGET)"
