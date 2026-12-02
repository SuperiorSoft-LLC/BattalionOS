# SPDX-License-Identifier: MPL-2.0
# bos-cloud-manager: a static musl binary in a distroless image (design CLOUD-MANAGER.md, sections 1.2 and slice B2).
# Build from the repository root (the workspace):
#   docker build -f crates/bos-cloud-manager/Dockerfile -t <tag> .
# Local image only: nothing here pushes to a registry (the image pipeline is phase C).

# ---- build: Alpine's native target is x86_64/aarch64-unknown-linux-musl, so the binary is static without a cross
# toolchain. ring (rustls) and zstd compile their C parts with Alpine's gcc.
FROM rust:1.91-alpine AS build
RUN apk add --no-cache musl-dev gcc
ARG CARGO_JOBS=2
ENV RUSTFLAGS="-C target-feature=+crt-static" CARGO_TERM_COLOR=never
WORKDIR /src
COPY . .
# An explicit --target keeps RUSTFLAGS off host artifacts (proc-macros must stay dynamic libraries).
RUN T="$(rustc -vV | sed -n 's/^host: //p')" \
 && cargo build --release --locked -j ${CARGO_JOBS} -p bos-cloud-manager --target "$T" \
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
# This process has its container's own network namespace: it listens on 0.0.0.0:18995 there, and the host publishes the
# port to its own loopback only (-p 127.0.0.1:18995:18995). On --network host the manager sees the host's docker0 and
# listens on loopback only. A plain process (no BOS_MANAGER_NETNS) always listens on loopback only.
ENV BOS_MANAGER_NETNS=container
EXPOSE 18995
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD ["/bos-cloud-manager", "hello"]
ENTRYPOINT ["/bos-cloud-manager"]
CMD ["serve"]
