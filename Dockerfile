FROM rust:bookworm AS build
WORKDIR /app
COPY . .
RUN cargo build --locked --release --bin repost

FROM debian:bookworm-slim
LABEL org.opencontainers.image.source="https://github.com/repost-rs/repost"
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0750 -o 10001 -g 10001 /data
COPY --from=build /app/target/release/repost /usr/local/bin/repost
ENV REPOST_LISTEN=0.0.0.0:8080 \
    REPOST_DATABASE=/data/repost.db
USER 10001:10001
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s \
    CMD curl --fail --silent --show-error --max-time 2 "http://127.0.0.1:${REPOST_LISTEN##*:}/healthz" || exit 1
ENTRYPOINT ["/usr/local/bin/repost"]
