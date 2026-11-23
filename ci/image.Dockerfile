# The image every CI job runs in: Rust and every tool the recipes of the root `justfile` call, installed once here rather than on each run.
# One image per platform, built from this file on the docker host that runs it (the host of wrq's context) and never pushed anywhere:
# `just ci image <rust version>-<image revision>` tags it with the platform, `-amd64` or `-arm64`.
#
# The toolchain is the one rust-toolchain.toml pins and it is the tag's Rust part; the revision after the dash moves with any other change
# here, such as a tool version.

# Node on Debian, pulled through Google's mirror of Docker Hub (Docker Hub itself times out from the CI host): the full image brings the C
# toolchain that `cargo install` below needs, and npm for `bun`.
FROM mirror.gcr.io/library/node:24-trixie

ARG RUST
ENV RUSTUP_HOME=/usr/local/rustup CARGO_HOME=/usr/local/cargo PATH=/usr/local/cargo/bin:$PATH \
    DEBIAN_FRONTEND=noninteractive

RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends jq \
 && rm -rf /var/lib/apt/lists/*

# rustup-init straight from static.rust-lang.org: sh.rustup.rs, the script that only fetches it, times out from some hosts.
RUN test -n "$RUST" \
 && curl -sSf -o /tmp/rustup-init "https://static.rust-lang.org/rustup/dist/$(uname -m)-unknown-linux-gnu/rustup-init" \
 && chmod +x /tmp/rustup-init \
 && /tmp/rustup-init -y -q --profile minimal --default-toolchain "$RUST" \
      --component clippy,rustfmt,llvm-tools-preview \
 && rm /tmp/rustup-init \
 && cargo install --locked --quiet just@1.59.0 cargo-nextest@0.9.151 cargo-llvm-cov@0.9.1 cargo-crap@0.9.0 sccache@0.19.0 \
 && rm -rf "$CARGO_HOME/registry" "$CARGO_HOME/git" \
 && rustc --version && just --version && cargo nextest --version && cargo llvm-cov --version && cargo crap --version && sccache --version

# bun runs TypeSpec for the API contracts (`api/`, `just api-check`): its packages install with `bun install --frozen-lockfile`.
ENV BUN_INSTALL_CACHE_DIR=/usr/local/cargo/registry/bun-cache BUN_CONFIG_HTTP_IDLE_TIMEOUT=1 BUN_CONFIG_HTTP_RETRY_COUNT=0 \
    BUN_CONFIG_MAX_HTTP_REQUESTS=8
RUN npm install -g bun@1.4.4 \
 && bun --version

# The Quint CLI of the replays (`just quint`, and the ignored replay tests of `just itest`). `quint run` fetches its Rust evaluator into
# $QUINT_HOME on first use, so one run of a tiny spec here puts it in the image and a job downloads nothing.
ENV BUN_INSTALL=/usr/local/bun QUINT_HOME=/usr/local/quint
ENV PATH=$BUN_INSTALL/bin:$PATH
RUN bun install -g @informalsystems/quint@0.33.1 \
 && printf 'module m {\n  var x: int\n  action init = x'"'"' = 0\n  action step = x'"'"' = x + 1\n}\n' >/tmp/m.qnt \
 && quint run /tmp/m.qnt --max-samples 1 \
 && rm /tmp/m.qnt \
 && chmod -R a+rX "$QUINT_HOME" \
 && test "$(quint --version)" = 0.33.1
