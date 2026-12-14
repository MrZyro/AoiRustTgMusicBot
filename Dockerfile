# Multi-stage 100% Rust production Dockerfile — ZERO Python runtime required.
FROM rust:1-bookworm AS builder

WORKDIR /build
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
COPY assets ./assets
COPY strings ./strings

RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev g++ zlib1g-dev ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
# voice-native is a default feature; keep the flag explicit so this can
# never silently regress to a no-voice binary again.
RUN cargo build --release --features voice-native

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
       ca-certificates \
       curl \
       ffmpeg \
       libssl3 \
       libstdc++6 \
       zlib1g \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /build/target/release/aoitgmusicbot /usr/local/bin/aoitgmusicbot
COPY assets ./assets
COPY strings ./strings
RUN mkdir -p cookies downloads cache

ENV RUST_LOG=info,aoitgmusicbot=info
ENV PORT=8080
EXPOSE 8080

HEALTHCHECK --interval=30s --timeout=5s --retries=3 CMD curl -fsS "http://127.0.0.1:${PORT:-8080}/health" || exit 1
CMD ["/usr/local/bin/aoitgmusicbot"]
