# Minimal multi-stage build for Vellum (linux/amd64 & linux/arm64).
# Runtime ships zero headless browser, zero Node.js, zero shell, and zero OS font packages:
# fonts (IBM Plex Sans & JetBrains Mono) and web assets are compiled directly into the binary.

FROM rust:1-bookworm AS builder

WORKDIR /src

# Copy full workspace (excluded dev/doc/tool paths are filtered by .dockerignore).
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY web ./web

RUN cargo build --release --locked -p vellum-server && \
    mkdir -p /data && \
    chown -R 65532:65532 /data

FROM gcr.io/distroless/cc-debian12:nonroot AS runtime

LABEL org.opencontainers.image.title="Vellum" \
      org.opencontainers.image.description="Ultra-lightweight, AI-native TRMNL BYOS e-ink server written in Rust" \
      org.opencontainers.image.licenses="MIT"

WORKDIR /app

COPY --from=builder /src/target/release/vellum-server /usr/local/bin/vellum-server
COPY --from=builder --chown=65532:65532 /data /data

ENV VELLUM_BIND_ADDR=0.0.0.0:2300 \
    VELLUM_METRICS_BIND_ADDR=127.0.0.1:9102 \
    VELLUM_DATA_DIR=/data \
    RUST_LOG=info,vellum_server=info

VOLUME ["/data"]

EXPOSE 2300 9102

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["/usr/local/bin/vellum-server", "--healthcheck"]

ENTRYPOINT ["/usr/local/bin/vellum-server"]
