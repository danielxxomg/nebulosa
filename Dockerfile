FROM rust:1.100.1-slim-bookworm AS builder

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    gcc \
    libc6-dev \
    pkg-config \
    ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY locales ./locales

RUN cargo build --release --locked --bin nebulosa

FROM debian:bookworm-slim AS runtime

ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    tzdata \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --home-dir /home/container --shell /sbin/nologin container

WORKDIR /home/container
COPY --from=builder /build/target/release/nebulosa /usr/local/bin/nebulosa
COPY --chown=container:container Nebulosa-Assets/assets/fonts/ /home/container/Nebulosa-Assets/assets/fonts/
COPY --chown=container:container Nebulosa-Assets/assets/images/banana/*.webp /home/container/Nebulosa-Assets/assets/images/banana/
COPY --chown=container:container Nebulosa-Assets/logo/Nebulosa-4x4-512.webp /home/container/Nebulosa-Assets/logo/Nebulosa-4x4-512.webp

RUN mkdir -p /home/container/data && chown container:container /home/container/data

USER container
ENV NEBULOSA_ASSETS_DIR=/home/container/Nebulosa-Assets \
    TURSO_DB_PATH=/home/container/data/nebulosa.db \
    RUST_LOG=info

ENTRYPOINT ["nebulosa"]
CMD ["run"]
