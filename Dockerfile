FROM rust:latest

# clang, cmake and Go build the crypto library, nasm the WebP and AVIF decoders
RUN apt-get update \
    && apt-get install -y --no-install-recommends clang cmake golang nasm \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /showtimes
COPY . .

RUN cargo build --locked --profile production --bin showtimes

EXPOSE 5560

CMD ["./target/production/showtimes"]
