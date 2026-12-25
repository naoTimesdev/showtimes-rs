FROM rust:trixie AS build

# The images of Rust can be behind the version that this needs
ARG RUST_VERSION=1.101.0
RUN rustup toolchain install $RUST_VERSION --profile minimal && rustup default $RUST_VERSION

# clang, cmake and Go build the crypto library, nasm the WebP and AVIF decoders
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang cmake golang nasm \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /build
COPY . .

# The history of git is not in here, so this has to be told
ARG GIT_COMMIT=unknown
RUN GIT_COMMIT=$GIT_COMMIT cargo build --locked --profile production --bin showtimes


FROM debian:trixie-slim

LABEL org.opencontainers.image.source=https://github.com/naoTimesdev/showtimes-rs
LABEL org.opencontainers.image.licenses=AGPL-3.0-only

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 1000 --create-home showtimes \
    && install -d -o showtimes /showtimes /showtimes/storages

COPY --from=build /build/target/production/showtimes /usr/local/bin/showtimes
COPY docker-entrypoint.sh /usr/local/bin/

# config.toml is read from here, and logs are written here
WORKDIR /showtimes
EXPOSE 5560

# Starts as root, and continues as the user showtimes
ENTRYPOINT ["docker-entrypoint.sh"]
CMD ["showtimes"]
