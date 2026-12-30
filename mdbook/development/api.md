# API contracts and code generation

Use the [API reference](../api.md) to inspect a call. Change the TypeSpec contract that owns it, not the generated Rust or the viewer's JSON.

- **[UI API](../api/#contract):** edit `api/contract/main.tsp`. The types, Axum server bindings and client live in `crates/contract/src/generated/`.
- **[Outpost Link](../api/#protocol):** edit `api/protocol/main.tsp`. The types, irpc service and client live in `crates/protocol/src/generated/`.

The Outpost initiates Link calls over iroh. An operation shown as a path in the viewer does not add an HTTP endpoint to the Factory.

## Check the contract locally

With the [mise environment](./environment.md) active, run this from the repository root:

```sh
(cd api && bun install --frozen-lockfile && bun run check)
```

This compiles both contracts with `--no-emit`. It catches TypeSpec errors without writing generated files. For a change to an operation, follow both ends: who constructs the request, who handles it, and how the caller handles the response or refusal.

## Regenerate Rust on wrq

Each contract's `tspconfig.yaml` selects the Rust emitter and output directory. The regular wrq jobs don't copy files back to your checkout. For a one-off generation, run this Bash block from the repository root. It uses the image and limits of the `check` wrq job, runs `just api` and returns the formatted files through standard output.

```bash
mkdir -p tmp && stage=$(mktemp -d ./tmp/api-example.XXXXXXXX) && (
  set -eo pipefail
  awk '
    /^\[jobs.check\]$/ { print "[jobs.api]"; job=1; next }
    /^\[/ { job=0 }
    job && /^command =/ { print "command = [\"--command\", \"bash\", \"-c\"]"; next }
    job { print }
  ' .wrq.toml > "$stage/job.toml"

  wrq run -f "$stage/job.toml" api -- '
    set -eo pipefail
    rm -rf crates/{contract,protocol}/src/generated
    BUN_CONFIG_HTTP_IDLE_TIMEOUT=30 just api >&2
    tar cz crates/{contract,protocol}/src/generated | base64
  ' > "$stage/output"
  base64 --decode < "$stage/output" | tar xz -C "$stage"
  echo "Generated files: $stage"
)
```

The job clears the generated directories **only in its disposable checkout**. In the same shell, compare each result with your checkout:

```sh
diff -ru crates/contract/src/generated "$stage/crates/contract/src/generated"
diff -ru crates/protocol/src/generated "$stage/crates/protocol/src/generated"
```

Apply the reviewed additions, updates **and deletions** to each local directory. Copying new files over the old ones would leave obsolete files behind. Update the callers and commit the regenerated Rust with the TypeSpec change. Remove the staging directory when done.

## Check generated Rust

`just ci gate` generates a fresh copy under the job's `tmp/api-check/` and compares it with both committed directories. If `api-check` reports a difference, inspect `tmp/ci-gate.log` for the affected crate. Passing `bun run check` alone doesn't establish that the generated Rust is current.

Both jobs need registry access or a warm Bun cache on the runner. The generation example allows a longer idle timeout for downloads than the CI image's default. A download failure doesn't tell you whether the Rust is stale.

## Check the published reference

`just mdbook` runs `api/viewer/build.sh`. The two TypeSpec files in `api/viewer/` import the contracts and add presentation and authentication details for OpenAPI. This build writes `contract.json` and `protocol.json` under `tmp/mdbook/api/`, independently of Rust generation.

[Start the preview](../handbook.md) and check the operation in the correct contract. For a new public UI call, check that the viewer describes its authentication requirements correctly.
