# syntax=docker/dockerfile:1
FROM rust:alpine AS build
RUN apk add --no-cache build-base cmake linux-headers
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY src/ src/
COPY static/ static/
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    cargo build --locked --release --bin repost

FROM alpine:3.25
LABEL org.opencontainers.image.source="https://github.com/repost-rs/repost"
RUN apk add --no-cache ca-certificates-bundle \
    && addgroup -S -g 10001 repost \
    && adduser -S -D -H -u 10001 -G repost repost \
    && install -d -m 0750 -o repost -g repost /data
COPY --from=build /app/target/release/repost /usr/local/bin/repost
ENV REPOST_DEFAULT_LISTEN=0.0.0.0:8080 \
    REPOST_DEFAULT_DATABASE=/data/repost.db
USER 10001:10001
VOLUME ["/data"]
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s \
    CMD ["/usr/local/bin/repost", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/repost"]
