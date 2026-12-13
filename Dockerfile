# Multi-stage 100% Rust production Dockerfile — ZERO Python runtime required.
FROM rust:1.85-bookworm AS builder

WORKDIR /build
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
COPY assets ./assets
COPY strings ./strings

RUN cargo build --release

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
       ca-certificates \
       ffmpeg \
       libssl3 \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /build/target/release/aoitgmusicbot /usr/local/bin/aoitgmusicbot
COPY assets ./assets
COPY strings ./strings
COPY cookies ./cookies

ENV RUST_LOG=info,aoitgmusicbot=info
ENV PORT=8080
EXPOSE 8080

CMD ["/usr/local/bin/aoitgmusicbot"]
