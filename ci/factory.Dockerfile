# Multi-stage release build for jidoka-factory and jidoka-outpost (Debian Trixie x86_64).
FROM localhost/jidoka-ci:1.99.1-1-amd64 AS builder
ARG JIDOKA_BUILD_SHA=""
ARG CARGO_FLAGS=""
ENV JIDOKA_BUILD_SHA=${JIDOKA_BUILD_SHA}
WORKDIR /work
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN RUSTC_WRAPPER=sccache SCCACHE_DIR=/var/cache/sccache cargo build --release ${CARGO_FLAGS} --bin jidoka-factory --bin jidoka-outpost

FROM mirror.gcr.io/library/debian:trixie-slim
RUN apt-get update -qq \
 && apt-get install -y -qq --no-install-recommends ca-certificates curl \
 && rm -rf /var/lib/apt/lists/*
COPY --from=builder /work/target/release/jidoka-factory /usr/local/bin/jidoka-factory
COPY --from=builder /work/target/release/jidoka-outpost /usr/local/bin/jidoka-outpost
COPY deploy/update-factory.sh /usr/local/bin/update-factory.sh
RUN mkdir -p /data
WORKDIR /data
ENTRYPOINT ["/usr/local/bin/jidoka-factory"]
