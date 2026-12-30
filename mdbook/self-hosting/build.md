# Build the binaries and image

The release Dockerfile targets Linux x86-64. Its builder image is local to the
[wrq runner's Docker context](../development/testing.md), not a public registry.
On the packaging host, use the same Podman account for both steps. If the builder
is missing, load it from an authorized amd64 runner. Replace `runner-context`
with its Docker context name:

```sh
docker --context runner-context image save localhost/jidoka-ci:1.99.1-1-amd64 |
  podman load
```

If you don't have access to the runner, ask its maintainer for the saved image
and load the archive instead:

```sh
podman load -i jidoka-ci.tar
```

From the repository root, build the release image. This compiles both
`jidoka-factory` and `jidoka-outpost` and embeds the current Git commit:

```sh
podman build \
  -f ci/factory.Dockerfile \
  --build-arg "JIDOKA_BUILD_SHA=$(git rev-parse --short HEAD)" \
  -t localhost/jidoka-factory:latest .
```

The builder ships without a Cargo registry cache. To keep Cargo offline,
use this variant instead. The host cache must already contain the registry
index, sources and archives for the locked dependencies. Podman still needs
the runtime base image and access to Debian packages.

```sh
podman build \
  -f ci/factory.Dockerfile \
  --build-arg "JIDOKA_BUILD_SHA=$(git rev-parse --short HEAD)" \
  --volume "$HOME/.cargo/registry:/usr/local/cargo/registry:O" \
  --build-arg CARGO_FLAGS=--offline \
  -t localhost/jidoka-factory:latest .
```

Extract `jidoka-outpost` from the built image for Host installation:

```sh
mkdir -p tmp
cid=$(podman create localhost/jidoka-factory:latest)
podman cp "$cid:/usr/local/bin/jidoka-outpost" ./tmp/jidoka-outpost
podman rm "$cid"
```
