# SPDX-License-Identifier: MPL-2.0
# FS-REMOTE-1: the fs-service image, a static musl binary on scratch. Build context = the BattalionOS repo root.
#   docker compose -f tools/fs-service/compose.yaml up --build      (or tools/fs-service/check.sh)
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
# The workspace manifests are needed to resolve it; only bos-fs-service and battalion-fs are compiled (no host, no ureq/zip).
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY fixtures ./fixtures
COPY tools/fs-service ./tools/fs-service
RUN cargo build --release --locked -p bos-fs-service && cp target/release/bos-fs-service /bos-fs-service \
 && mkdir -p /out/data

FROM scratch
COPY --from=build /bos-fs-service /bos-fs-service
# A fixed non-root uid owns the served folder; nothing runs as root.
COPY --from=build --chown=10001:10001 /out/data /data
USER 10001:10001
ENV FS_SERVICE_ROOT=/data FS_SERVICE_BIND=0.0.0.0:8080
EXPOSE 8080
VOLUME /data
ENTRYPOINT ["/bos-fs-service"]
