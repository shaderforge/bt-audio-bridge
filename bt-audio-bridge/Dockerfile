# Home Assistant Add-on Dockerfile
# Note: When published to ghcr.io, config.yaml can reference `image: ghcr.io/shaderforge/bt-audio-bridge-{arch}`.
# For local / source builds in Home Assistant Supervisor, this builds the Rust daemon from GitHub.
ARG BUILD_FROM=ghcr.io/home-assistant/amd64-base-debian:bookworm
FROM rust:1-slim-bookworm AS builder

RUN apt-get update && apt-get install -y --no-install-recommends \
    git \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /src
RUN git clone --depth=1 https://github.com/shaderforge/bt-audio-bridge.git . \
    && cargo build --release

FROM ${BUILD_FROM}

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    ffmpeg \
    jq \
    pulseaudio-utils \
    && rm -rf /var/lib/apt/lists/*

COPY --from=builder /src/target/release/bt-audio-bridge /usr/local/bin/bt-audio-bridge
COPY run.sh /run.sh
RUN chmod +x /run.sh

CMD ["/run.sh"]
