# SPDX-License-Identifier: MPL-2.0
# FS-REMOTE-0 spike: the fs-service image. Build context = the BattalionOS repo root (the binary reuses crates/battalion-host).
#   docker compose -f tools/fs-service/compose.yaml up --build
FROM rust:1-slim-bookworm AS build
WORKDIR /src
# The root workspace is copied whole: battalion-host inherits its version and dependencies from it.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY fixtures ./fixtures
COPY tools/fs-service ./tools/fs-service
RUN cd tools/fs-service && cargo build --release --locked && cp target/release/bos-fs-service /bos-fs-service

FROM debian:bookworm-slim
# A fixed non-root user owns the served folder; nothing runs as root.
RUN useradd --uid 10001 --no-create-home --shell /usr/sbin/nologin fs && mkdir /data && chown fs:fs /data
COPY --from=build /bos-fs-service /usr/local/bin/bos-fs-service
USER fs
ENV FS_SERVICE_ROOT=/data FS_SERVICE_BIND=0.0.0.0:8080
EXPOSE 8080
VOLUME /data
ENTRYPOINT ["/usr/local/bin/bos-fs-service"]
