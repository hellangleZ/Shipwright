FROM rust:1-slim-bookworm AS dependencies
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
ENV CARGO_NET_RETRY=5 CARGO_HTTP_TIMEOUT=90
RUN mkdir src && echo 'fn main() {}' >src/main.rs && cargo build --release --locked && rm -rf src

FROM dependencies AS builder
COPY src ./src
COPY tests ./tests
COPY migrations ./migrations
RUN touch src/main.rs && cargo test --locked --release && cargo build --release --locked

FROM python:3.12-slim
WORKDIR /app
RUN apt-get update -o Acquire::ForceIPv4=true \
    && apt-get install -y --no-install-recommends git ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -u 10001 -m appuser \
    && mkdir -p /data/workspaces && chown 10001:10001 /data/workspaces
COPY --from=builder /build/target/release/shipwright-server /usr/local/bin/shipwright-server
USER 10001:10001
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/shipwright-server"]
