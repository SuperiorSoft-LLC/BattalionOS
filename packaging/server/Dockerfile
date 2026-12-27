# SPDX-License-Identifier: MPL-2.0
# WEB-8 (docs/web-version.md section 4): the bos-server image. Build from the repo root:
#   docker build -f packaging/server/Dockerfile -t bos-server:dev .
#   docker build -f packaging/server/Dockerfile --target load -t bos-server:load .   (+ the load driver: a test image, never shipped)
# Bundled apps: run `pwsh packaging/fetch-bundled.ps1 -Platform linux-x86_64 -OutDir packaging/server/bundled` first (signed
# with the OS key outside the image build). The verify stage checks every package against the OS public key and that every app
# of packaging/bundled-apps.json is there; a build without them fails, unless --build-arg ALLOW_NO_BUNDLED=1 (a dev image).
# WEB-APPS-1: bos-server installs them at every start (--bundled); the other apps' linux packages: packaging/server/build-linux-apps.sh.
ARG NODE_IMAGE=node:22-slim
ARG RUST_IMAGE=rust:1-bookworm
ARG RUNTIME_IMAGE=debian:bookworm-slim

FROM ${NODE_IMAGE} AS ui
WORKDIR /src/crates/battalion-desktop/ui
RUN corepack enable
COPY crates/battalion-desktop/ui/ ./
# the web entry imports packages outside the ui root (the kit's frame transport)
COPY packages/ /src/packages/
RUN pnpm install --frozen-lockfile && pnpm exec vite build --mode web

FROM ${RUST_IMAGE} AS src
WORKDIR /src
COPY . .

FROM src AS build
ARG FEATURES=""
# SERVER-KIT-2: the release this program belongs to (0.2.22-dev.4); empty = the crate's version. Without it a server from a -dev.N kit
# calls itself the release after it, and takes no later -dev.N.
ARG BOS_VERSION=""
# BuildKit caches: a code change recompiles only the changed crates, not every dependency.
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git --mount=type=cache,target=/src/target \
    if [ -n "$BOS_VERSION" ]; then export BOS_VERSION; else unset BOS_VERSION; fi \
 && cargo build --release -p battalion-server --locked ${FEATURES:+--features $FEATURES} \
 && mkdir -p /out && cp target/release/bos-server /out/bos-server

# WEB-FIX-11: the load driver (`bos-server load`, feature `load`) is built only for `--target load`; the default image never has it.
FROM src AS build-load
RUN --mount=type=cache,target=/usr/local/cargo/registry --mount=type=cache,target=/usr/local/cargo/git --mount=type=cache,target=/src/target \
    cargo build --release -p battalion-server --locked --features load \
 && mkdir -p /out && cp target/release/bos-server /out/bos-server

FROM ${NODE_IMAGE} AS verify
ARG ALLOW_NO_BUNDLED=0
WORKDIR /v
COPY packaging/verify-minisig.mjs packaging/bundled-apps.json ./
COPY crates/battalion-desktop/tauri.conf.json ./tauri.conf.json
# the context's bundled/ folder may hold only a .gitkeep; the glob copy never fails on an empty folder
COPY packaging/server/bundled/ ./bundled/
RUN node -e ' \
  const fs=require("fs"),{execFileSync}=require("child_process"); \
  const key=JSON.parse(fs.readFileSync("tauri.conf.json","utf8")).plugins.updater.pubkey; \
  const apps=JSON.parse(fs.readFileSync("bundled-apps.json","utf8")).apps; \
  const files=fs.readdirSync("bundled").filter(f=>f.endsWith(".bosapp")); \
  if(process.env.ALLOW_NO_BUNDLED==="1"&&files.length===0){console.log("DEV IMAGE: no bundled apps");process.exit(0)} \
  for(const a of apps){ \
    const m=files.filter(f=>f.startsWith(a.id+"-")&&f.endsWith("-linux-x86_64.bosapp")); \
    if(m.length!==1){console.error(a.id+": expected one linux-x86_64 package, found "+m.length);process.exit(1)} \
  } \
  for(const f of files){ \
    execFileSync("node",["verify-minisig.mjs","bundled/"+f,key],{stdio:"inherit"}); \
    if(!fs.existsSync("bundled/"+f+".minisig")){console.error(f+": no .minisig");process.exit(1)} \
    console.log("verified "+f) \
  }' 

FROM ${RUNTIME_IMAGE} AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends tini ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --home-dir /data --shell /usr/sbin/nologin bos \
    && mkdir -p /data /usr/share/bos/ui /usr/share/bos/bundled && chown bos:bos /data
COPY --from=ui /src/crates/battalion-desktop/ui/dist-web/ /usr/share/bos/ui/
COPY --from=verify /v/bundled/ /usr/share/bos/bundled/
ENV BATTALION_HOME=/data
VOLUME /data
USER bos
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=20s --retries=3 CMD curl -fsS http://127.0.0.1:8080/v1/health || exit 1
# WEB-FIX-10: --first-run, so a plain `docker run` on a fresh volume opens to "Create your account" (SETUP-2: no token or link;
# login is on while it waits). A home whose owner has a password starts normally, and BOS_OWNER_USER + BOS_OWNER_PASSWORD_FILE
# (a Docker secret) set the account at deploy on a fresh volume: use that for any server others can reach.
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/bos-server", "--listen", "0.0.0.0:8080", "--web-root", "/usr/share/bos/ui", "--bundled", "/usr/share/bos/bundled", "--first-run"]

# WEB-FIX-11: `docker build --target load -t bos-server:load .`: the same image plus the load driver, for check.sh CHECK_LOAD=1
# (`docker exec <c> bos-server load ...` next to the real server, health check on). Never shipped.
FROM runtime AS load
COPY --from=build-load /out/bos-server /usr/local/bin/bos-server

# The default (last) stage: the shipped image, no load driver.
FROM runtime
COPY --from=build /out/bos-server /usr/local/bin/bos-server
