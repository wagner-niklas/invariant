# syntax=docker/dockerfile:1.7
# Invariant: one static-ish binary with the web UI embedded. Multi-stage, non-root runtime.

FROM oven/bun:1.5.0 AS frontend
WORKDIR /src
COPY package.json bun.lock ./
COPY apps/web/package.json apps/web/package.json
RUN bun install --frozen-lockfile
COPY apps/web ./apps/web
COPY scripts/api-types.mjs scripts/
RUN bun run --filter @invariant/web build

FROM rust:1-bookworm AS build
# RocksDB (via Oxigraph) is compiled from source and needs a C++ toolchain and libclang.
RUN apt-get update && apt-get install -y --no-install-recommends clang libclang-dev cmake \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY tests ./tests
COPY vocab ./vocab
COPY apps ./apps
COPY --from=frontend /src/apps/web/dist ./apps/web/dist
COPY docs ./docs
COPY plugins ./plugins
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p server \
    && cp target/release/invariant /usr/local/bin/invariant

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates tini \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home /data invariant \
    && mkdir -p /data && chown invariant /data
COPY --from=build /usr/local/bin/invariant /usr/local/bin/invariant
USER invariant
ENV INVARIANT_DATA=/data \
    INVARIANT_ADDR=0.0.0.0:8080 \
    RUST_LOG=info
VOLUME /data
EXPOSE 8080
ENTRYPOINT ["/usr/bin/tini", "--", "invariant"]
CMD ["serve"]
