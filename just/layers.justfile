# The layers of the crates, from the lowest: a crate depends only on its own layer or a lower one, and nothing outside `tooling` depends on
# `tooling` except as a dev-dependency (`docs/architecture.md`).

# Fail when a crate names no layer, or depends on a higher one.
layers:
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p tmp
    cargo metadata --format-version 1 --no-deps | jq -r '
      ["domain", "protocol", "transport", "services", "process", "tooling"] as $order
      | def rank($layer): ($order | index($layer));
      . as $meta
      | [.packages[] | {name, layer: .metadata.jidoka.layer, deps: [.dependencies[] | {name, kind}]}] as $crates
      | ($crates | map({(.name): .layer}) | add) as $layers
      | [ $crates[]
          | . as $crate
          | if $crate.layer == null or rank($crate.layer) == null then "\($crate.name): names no layer, or one that is not in \($order | join(", "))"
            else
              $crate.deps[]
              | select($layers[.name] != null)
              | select(rank($layers[.name]) > rank($crate.layer) and .kind != "dev")
              | "\($crate.name) (\($crate.layer)) depends on \(.name) (\($layers[.name]))"
            end
        ]
      | if length == 0 then empty else .[] end' >tmp/layers.out
    if [ -s tmp/layers.out ]; then cat tmp/layers.out >&2; echo "layers: a crate depends on a higher layer" >&2; exit 1; fi
    echo "layers: every crate depends only on its own layer or a lower one"
