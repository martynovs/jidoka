#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || $1 != /* ]]; then
    echo "usage: $0 <absolute-output-directory>" >&2
    exit 2
fi
out=$1
cd "$(dirname "$0")/.."
bun install --frozen-lockfile
mkdir -p "$out"

for name in contract protocol; do
    bunx --no-install tsp compile "viewer/$name.tsp" --emit @typespec/openapi3 \
        --output-dir "$out" --option '@typespec/openapi3.emitter-output-dir={output-dir}' \
        --option "@typespec/openapi3.output-file=$name.json"
done

scalar=node_modules/@scalar/api-reference
cp viewer/index.html "$scalar/LICENSE" "$scalar/THIRD_PARTY_NOTICES" "$out/"
cp "$scalar/dist/browser/standalone.js" "$out/scalar.js"
