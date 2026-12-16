# --- Этап сборки -----------------------------------------------------------
FROM rust:1.94-slim-bookworm AS builder
WORKDIR /app

# Кэширование зависимостей: сначала собираем «пустой» проект
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && echo "" > src/lib.rs \
    && cargo build --release \
    && rm -rf src target/release/deps/*taskflow* target/release/.fingerprint/taskflow-*

COPY src ./src
COPY migrations ./migrations
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

# --- Этап выполнения -------------------------------------------------------
FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home taskflow

COPY --from=builder /app/target/release/taskflow /usr/local/bin/taskflow
USER taskflow
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=10s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8080/health || exit 1
ENTRYPOINT ["/usr/local/bin/taskflow"]
