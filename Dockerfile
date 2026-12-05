# syntax=docker/dockerfile:1

# bookworm и в сборке, и в рантайме — одна версия glibc.
FROM rust:1-slim-bookworm AS build
WORKDIR /app
ENV SQLX_OFFLINE=true

# Кэш зависимостей: сначала собираем пустой main с нашим Cargo.lock.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src target/release/.fingerprint/dsa_tracker-* target/release/deps/dsa_tracker-* target/release/dsa_tracker

COPY .sqlx ./.sqlx
COPY migrations ./migrations
COPY templates ./templates
COPY static ./static
COPY src ./src
RUN touch src/main.rs && cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 app
COPY --from=build /app/target/release/dsa_tracker /usr/local/bin/dsa_tracker
USER app
ENV PORT=8080
EXPOSE 8080
CMD ["dsa_tracker"]
