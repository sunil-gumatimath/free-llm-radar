# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder

WORKDIR /build

# Pre-build dependencies for better layer caching.
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src && \
    printf 'pub fn _stub() {}\n' > src/lib.rs && \
    printf 'fn main() {}\n' > src/main.rs && \
    cargo build --release --locked && \
    rm -rf src

# Build the real release binary.
COPY src ./src
RUN touch src/lib.rs src/main.rs && \
    cargo build --release --locked --bin free-llm-radar && \
    strip target/release/free-llm-radar

FROM debian:bookworm-slim AS runtime

RUN apt-get update && \
    apt-get install -y --no-install-recommends ca-certificates && \
    rm -rf /var/lib/apt/lists/* && \
    groupadd --gid 10001 --system radar && \
    useradd --uid 10001 --gid radar --system --no-create-home --shell /usr/sbin/nologin radar && \
    mkdir -p /app/data /app/public && \
    chown -R radar:radar /app

WORKDIR /app

COPY --from=builder /build/target/release/free-llm-radar /usr/local/bin/free-llm-radar
COPY --chown=radar:radar public/favicon.svg public/logo.svg public/logo-light.svg /app/public/
COPY --chown=radar:radar public/fonts /app/public/fonts
COPY --chown=radar:radar README.md /app/README.md

ENV RADAR_DATA_DIR=/app/data \
    RADAR_PUBLIC_DIR=/app/public \
    RADAR_README_PATH=/app/README.md \
    RADAR_SERVE_HOST=0.0.0.0 \
    RADAR_SERVE_PORT=8080 \
    RUST_LOG=warn

USER radar:radar

EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/free-llm-radar"]
CMD ["--help"]
