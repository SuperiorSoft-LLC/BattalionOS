# SPDX-License-Identifier: MPL-2.0
# bos-backup: the backup helper image (CM-BKP-1, design section 7.4). The engine runs it as a short-lived container with
# the backups volume at /backup, the service's volumes under /vol and, for a provisioned database, the provider's private
# network; it drives it with exec only (argv, never a shell string from outside):
#   - busybox (tar, gzip, sha256sum, find, stat, du, ls, cat, rm, sleep) for volume tarballs, checksums and retention;
#   - pg_dump / pg_restore / psql (PostgreSQL 17 client: dumps servers 9.2 to 17) through /bos-backup, a static musl
#     binary that keeps the password out of every argv and makes dumps atomic and restores one transaction.
# Build from the repository root (the workspace), like the manager:
#   docker build -f crates/bos-backup/Dockerfile -t <tag> .
# Published and cosign-signed by scripts/image-publish.sh (scripts/local-catalog.sh step "bos-backup").

FROM rust:1.91-alpine AS build
RUN apk add --no-cache musl-dev
ARG CARGO_JOBS=1
ENV RUSTFLAGS="-C target-feature=+crt-static" CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=${CARGO_JOBS}
WORKDIR /src
COPY . .
RUN T="$(rustc -vV | sed -n 's/^host: //p')" \
 && cargo build --release --locked -j ${CARGO_JOBS} -p bos-backup --target "$T" \
 && cp "target/$T/release/bos-backup" /bos-backup \
 && rm -rf target

FROM alpine:3.21
RUN apk add --no-cache postgresql17-client
COPY --from=build /bos-backup /bos-backup
LABEL org.opencontainers.image.title="bos-backup" \
      org.opencontainers.image.description="BattalionOS backup helper (volume tarballs, pg_dump/pg_restore)" \
      org.opencontainers.image.licenses="MPL-2.0"
# The engine gives the command (sleep) and runs each step with exec.
CMD ["sleep", "3600"]
