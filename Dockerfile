# Multi-stage Dockerfile for bt-audio-bridge (Phase 2)
FROM rust:1-slim-bookworm AS builder

WORKDIR /app
COPY Cargo.toml ./
# Cache dependency compilation
RUN mkdir src && echo "fn main() {}" > src/main.rs \
    && cargo build --release \
    && rm -rf src

COPY src ./src
COPY web ./web
RUN touch src/main.rs && cargo build --release

FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    ffmpeg \
    pulseaudio-utils \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /app/target/release/bt-audio-bridge /usr/local/bin/bt-audio-bridge

ENV RUST_LOG=bt_audio_bridge=info
ENV BT_BRIDGE_CONFIG=/etc/bt-audio-bridge/config.toml

ENTRYPOINT ["/usr/local/bin/bt-audio-bridge"]
