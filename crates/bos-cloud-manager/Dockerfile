# SPDX-License-Identifier: MPL-2.0
# bos-cloud-manager: a static musl binary in a distroless image (design CLOUD-MANAGER.md, sections 1.2 and slice B2).
# Build from the repository root (the workspace):
#   docker build -f crates/bos-cloud-manager/Dockerfile -t <tag> .
# Local image only: nothing here pushes to a registry (the image pipeline is phase C).

# ---- build: Alpine's native target is x86_64/aarch64-unknown-linux-musl, so the binary is static without a cross
# toolchain. ring (rustls) and zstd compile their C parts with Alpine's gcc.
FROM rust:1.91-alpine AS build
RUN apk add --no-cache musl-dev gcc
ARG CARGO_JOBS=1
# Test images only (bos-test-c5-*): FEATURES="crash-points test-client". Release images build with none.
ARG FEATURES=""
ENV RUSTFLAGS="-C target-feature=+crt-static" CARGO_TERM_COLOR=never CARGO_BUILD_JOBS=${CARGO_JOBS}
WORKDIR /src
COPY . .
# An explicit --target keeps RUSTFLAGS off host artifacts (proc-macros must stay dynamic libraries).
RUN T="$(rustc -vV | sed -n 's/^host: //p')" \
 && cargo build --release --locked -j ${CARGO_JOBS} -p bos-cloud-manager --target "$T" ${FEATURES:+--features "$FEATURES"} \
 && cp "target/$T/release/bos-cloud-manager" /bos-cloud-manager \
 && rm -rf target

# ---- run: distroless static (no shell, no libc, no package manager). Runs as root: it is the one holder of the host's
# Docker socket, and the helper's restore keeps file ownership.
FROM gcr.io/distroless/static-debian12
COPY --from=build /bos-cloud-manager /bos-cloud-manager
LABEL org.opencontainers.image.title="bos-cloud-manager" \
      org.opencontainers.image.description="BattalionOS Cloud Manager (headless)" \
      org.opencontainers.image.licenses="MPL-2.0"
VOLUME ["/state"]
# The API listens on loopback only (127.0.0.1:18995 by default; --listen refuses any other address). The container runs
# with --network host, so that loopback is the server's, reached only through the SSH tunnel; no port is published.
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD ["/bos-cloud-manager", "hello"]
ENTRYPOINT ["/bos-cloud-manager"]
CMD ["serve"]
