# Multi-stage release build for jidoka-factory and jidoka-outpost (Debian Trixie x86_64).
FROM localhost/jidoka-ci:1.99.1-1-amd64 AS builder
WORKDIR /work
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN RUSTC_WRAPPER=sccache SCCACHE_DIR=/var/cache/sccache cargo build --release --offline --bin jidoka-factory --bin jidoka-outpost

FROM mirror.gcr.io/library/debian:trixie-slim
RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=builder /work/target/release/jidoka-factory /usr/local/bin/jidoka-factory
COPY --from=builder /work/target/release/jidoka-outpost /usr/local/bin/jidoka-outpost
RUN mkdir -p /data
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/jidoka-factory"]
