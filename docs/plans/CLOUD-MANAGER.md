# CLOUD-MANAGER: the BattalionOS Cloud Manager (design)

Ticket CLOUD-MGR-1 (ticket-f0f62d54). Design only: no product code, no droplets, no WebServices or Stripe changes.
Date: 2026-12-02. Author: Architect (Infantry AI Project).

Sources read:

- The joint proposal `C:\Users\<you>\BattalionOS Files\Dev\proposals\cloud-manager\cloud-manager.html` (BattalionOS PM + WebServices PM, Dec 2, 2026).
- WebServices `docs/plans/DEPLOY-FACTS.md` at `a3c4ac1` (after `be88187`), read with `git show`.
- BattalionOS `origin/main @ 1770dc7`, read with `git show`: `battalion-host` (`paths.rs`, `journal.rs`, `state.rs`, `supervisor.rs`, `armory/*`, `armory/devicekey.rs`, `armory/pcrepo/{mod,pairing,peers,tls,server,approvals}.rs`, `roots.rs`), `battalion-app-api` (`manifest.rs`, `catalog.rs`), `docs/apps/armory.md`, `docs/plans/ARMORY-APP.md`, `docs/plans/FS-REMOTE-PLAN.md`, `docs/commands.md`.

Where this file lives: the ticket asks for `docs/plans/CLOUD-MANAGER.md` on the ticket's branch, and that branch is in the
Infantry AI repository. The code it describes goes in the BattalionOS repository. When phase A starts, copy this file to the
BattalionOS repo's `docs/plans/` (question Q12).

---

## Summary for the owner (one page)

**What it is.** The Cloud Manager is a small BattalionOS service that installs, updates and runs other services as Docker
containers: StarbaseCMS, Postgres, runners, the Infantry daemon, or anything you add. It starts bare: the manager and an empty
catalog. You add what you want. In the long run this is a self-hosted alternative to Wix: your site, blog and store on your own
server.

**Where it runs.** The same engine code runs in three places:

1. **Your PC.** It runs inside BattalionOS and drives Docker Desktop. Nothing extra to install.
2. **Your existing server.** BattalionOS connects over SSH with your own key and starts the manager as one container. The manager
   lists the containers already running there. It does not touch them unless you choose "Adopt".
3. **Hosted droplets** from SuperiorSoft WebServices (phase D, only on your word). WebServices installs Docker and the manager on
   first boot.

**How you use it.** A **Services** app in BattalionOS shows your targets on the left (This PC, your servers, later your
droplets). For each target it shows the installed services, a catalog, and for each service its status, logs, updates, rollback
and backups. Agents get the same actions as tools (`services_install`, ...), and you approve them the same way as everything
else. Apps connect by name: the Blog asks for "starbase" and BattalionOS connects it. The Blog never holds a password or an
address. This is the StarbaseCMS fast connect layer.

**Why it is safe.**

- The manager listens on the server's own loopback address only. No new open ports, no firewall changes.
- BattalionOS reaches it through an SSH tunnel. The SSH client is built into BattalionOS, so nothing goes in `~/.ssh`, ssh-agent
  or Windows Credential Manager.
- Every install, update and remove is **signed by one of your devices**, and the manager checks the signature itself. A stolen
  WebServices account or a broken API therefore cannot install anything on your server. The API alone can only stop, suspend
  or destroy.
- Images are pinned to an exact digest and signed. An update that fails its health check rolls back on its own.
- All keys, the trusted-servers list, configs and audit logs live in the BattalionOS folder, locked by a BattalionOS
  passphrase.

**What I need from you** (section 11 has the full list):

1. **Keystore unlock.** Pick one:
   - passphrase only, asked at every start;
   - passphrase plus an optional "remember on this device" switch (TPM on the PC, Android Keystore on the phone).

   I recommend the second, with the switch off by default. Even when remembered, adding or removing devices always asks for the
   passphrase (section 4.6).
2. **Which server is your existing server?** Its OS, memory, and whether it uses docker compose today.
3. **Who builds and signs the images?** You said "nothing runs on GitHub", so GitHub Actions is out. I propose our own build
   machine, with the signing key in its BattalionOS keystore.
4. **Lost devices.** If you lose every device, anyone with a root shell on the server can reset the manager's device list. Is
   that acceptable? (Root already controls Docker, so nothing stronger is possible.)

**Build order.**

- **Phase A:** your PC with Docker Desktop. 12 tickets, no production.
- **Phase B:** your existing server. 8 tickets, no production.
- **Phase C:** the image pipeline to ghcr.io (storage only). 6 tickets.
- **Phase D:** WebServices droplets. 7 tickets, only on your word.

---

## Contents

1. Components and process model
2. The manifest
3. The engine API and state storage
4. Security model
5. Transport
6. Adoption of existing containers
7. Install and update flows, with rollback
8. Services app, agent tools, service discovery
9. WebServices integration points (later phases)
10. Phased build plan
11. Open questions for the owner
12. Decisions that are expensive to reverse
13. What exists and is reused

---

## 1. Components and process model

### 1.1 One engine, two forms

| Form | Where | Holds the Docker socket | Who calls it | Authorizer |
|---|---|---|---|---|
| **Embedded** | Inside the BattalionOS desktop process (`battalion-desktop`), for the target "This PC" | Docker Desktop's named pipe `\\.\pipe\docker_engine` (Windows), or `/var/run/docker.sock` | The OS itself: the Services app, agents (after the person's approval), apps resolving a service | `LocalTrust`: the caller is the OS, the same trust as the Armory |
| **Headless** | A container `battalion-cloud-manager` on a server or droplet | The host socket, mounted only into this container | BattalionOS devices through the SSH tunnel (later the dial-home channel) | `DeviceSigned`: section 4 |

The engine is a library. It does not know which form it runs in. It takes two interfaces and nothing else from its host:

```rust
/// Everything the engine asks of Docker. One implementation talks to the Docker Engine API; a fake runs every unit test.
trait ContainerRuntime: Send + Sync {
    fn info(&self) -> Result<RuntimeInfo>;                    // os, arch, total memory, engine version
    fn pull(&self, image: &ImageRef, auth: Option<&RegistryAuth>) -> Result<Digest>;  // by digest only
    fn list(&self, filter: &ListFilter) -> Result<Vec<ContainerView>>;   // all, or by label
    fn inspect(&self, id: &str) -> Result<ContainerInspect>;
    fn create(&self, spec: &ContainerSpec) -> Result<String>;
    fn start(&self, id: &str) -> Result<()>;
    fn stop(&self, id: &str, timeout_ms: u64) -> Result<()>;
    fn remove(&self, id: &str) -> Result<()>;                 // never removes volumes
    fn rename(&self, id: &str, name: &str) -> Result<()>;
    fn exec(&self, id: &str, cmd: &[String], timeout_ms: u64) -> Result<ExecResult>;
    fn put_archive(&self, id: &str, path: &str, tar: &[u8]) -> Result<()>;
    fn logs(&self, id: &str, opts: &LogOptions) -> Result<LogStream>;
    fn events(&self) -> Result<EventStream>;                  // die, health_status, oom
    fn ensure_network(&self, name: &str, internal: bool) -> Result<()>;
    fn ensure_volume(&self, name: &str, labels: &Labels) -> Result<VolumeCreated>;  // tells whether it was new
    fn remove_volume(&self, name: &str) -> Result<()>;        // only called for a volume this transaction created
}

/// Who may run a command. The embedded form trusts the OS; the headless form checks device signatures.
trait Authorizer: Send + Sync {
    fn authorize(&self, cmd: &Command, proof: &Proof, plan_sha256: Option<&str>) -> Result<Principal, Refusal>;
}
```

**Option considered:** run the headless container on the PC too (one code path, the same transport everywhere).
**Rejected for now.** It costs:

- an extra container on Docker Desktop;
- a socket mount;
- a local authentication step between the OS and its own manager.

All that for no security gain: on your own PC the OS already is the trusted principal, as it is for the Armory. The engine stays
the same code, so moving the PC to the headless form later is cheap (section 12, item 6).

**The embedded engine is a controller, not a supervisor.** Containers run under Docker's restart policy (`unless-stopped`), so
they keep running when BattalionOS is closed. When BattalionOS starts, the engine **reconciles**:

- it reads its state;
- it lists the containers that carry its labels;
- it finishes or undoes any journaled action left half done, the same rule as the Armory journal.

### 1.2 Crate layout (BattalionOS repository)

| Crate | Kind | License | Holds |
|---|---|---|---|
| `battalion-services-api` | lib | Apache-2.0 | The wire contract: the manifest types (`service.json`) and their checks, catalog types, commands, results, the signed message format, refusal codes, the JSON schemas. No I/O. The desktop, the phone, the headless binary and later WebServices depend on it. It mirrors `battalion-app-api`. |
| `battalion-services` | lib | MPL-2.0 | The engine: resolver, planner (plan + `planSha256`), executor (journaled steps), state store, health watcher, rollback, adoption, Caddy routes, backups, audit log, the `ContainerRuntime` and `Authorizer` traits, `DeviceSigned` (device set, nonces, sessions). Uses `battalion-host`'s generic `store` (atomic write), `journal` and `lock`. |
| `battalion-docker` | lib | MPL-2.0 | `ContainerRuntime` over the Docker Engine API (named pipe on Windows, unix socket on Linux). Built on `bollard`, behind the trait. |
| `battalion-ssh` | lib | MPL-2.0 | The in-process SSH client (`russh`): key or OpenSSH-certificate login, `known_hosts` under the BattalionOS folder, `direct-tcpip` channels, and an HTTP client over a channel. |
| `battalion-keystore` | lib | MPL-2.0 | The vault under `<home>/keystore/`: passphrase (Argon2id) and the optional device latch (TPM / Android Keystore). Hands out signing operations, never key bytes. |
| `bos-cloud-manager` | bin | MPL-2.0 | The headless form: engine + `DeviceSigned` + a loopback HTTP API + the `/state` volume + self-update takeover. Built static (musl) into a distroless image. |
| `battalion-desktop` (existing) | app | MPL-2.0 | Embeds the engine for This PC. Holds the tunnel pool for remote targets. New `os_services_*` / `os_frame_services` commands. |
| `battalionos-services` (new repo) | app | Apache-2.0 | The Services app: a preinstalled privileged app like the Armory (`ARMORY-APP.md` pattern), permission `services.manage`, signed by the OS publisher key. |

**Docker client choice.** I chose `bollard` over writing our own client: it supports both the named pipe and the unix socket,
and it is widely used. The cost is a large dependency tree. It sits behind `ContainerRuntime`, so swapping it later touches one
crate.

**Weight risk.** The headless image pulls in `battalion-host`, which brings `zip`, `libloading`, `ureq` and `windows-sys`. If
the image grows past the size budget, a later ticket can move `store`, `journal` and `lock` into a small crate. This design does
not do that move (SCOPE rule).

### 1.3 How the pieces talk

```text
BattalionOS desktop
  Services app ──┐
  Agents ────────┼──> os_services_* ──┬──> Engine (embedded) ──> Docker Desktop        (target: This PC)
  Other apps ────┘   (resolve/fetch)  │
                                      └──> Tunnel pool (battalion-ssh + keystore)
                                                 │
                                                 │ SSH, port 22 (the only way in)
                                                 ▼
Server / droplet (Linux + Docker)
  sshd ── direct-tcpip ──> 127.0.0.1:18995 ──> battalion-cloud-manager (only socket holder, /state volume)
                                                     │ docker.sock
                                                     ▼
  caddy (80/443) ── bos-edge ── starbase ── bos-postgres ── postgres

Phone ──> PC (PCREPO channel)                       phase B
Phone ──> WebServices relay ──> dial-home wss       phase D (outbound from the manager)
```

---

## 2. The manifest (`service.json`, schema 1)

### 2.1 Rules

- **One file per service version.** It is minisign-signed by its publisher, the same scheme as Armory packages
  (`armory/sig.rs`). The catalog entry pins the publisher key.
- **Unknown fields are ignored**, so a newer manifest still loads (the `manifest.rs` rule). `schema` changes only for a breaking
  change.
- **The image is pinned by digest.** A tag is display text only. The engine pulls `ref@digest` and refuses a mismatch.
- **Values may use placeholders**, filled at plan time:
  - `${secret.<name>}`, `${dep.<alias>.<key>}`, `${self.<key>}`;
  - `${target.domain}` and `${proxy.url}`.

  An unknown placeholder fails the plan; it never becomes an empty string.
- **Refused fields.** The engine refuses any manifest that asks for any of these:
  - `privileged`;
  - host network, host PID or host IPC;
  - devices;
  - the Docker socket;
  - a bind mount of a host path;
  - a capability outside the allow-list (`NET_BIND_SERVICE`, `CHOWN`, `SETUID`, `SETGID`, `DAC_OVERRIDE`, `FOWNER`).

  Only the manager holds the socket, and a manifest cannot change that. An adopted container may keep its bind mounts
  (section 6).

### 2.2 Fields

| Field | Required | Meaning |
|---|---|---|
| `schema` | yes | `1`. |
| `id` | yes | `a-z0-9-`, 2 to 63 characters (the Armory id rule). It becomes container, volume and network names. |
| `name`, `publisher`, `license`, `summary`, `icon`, `homepage` | name yes | Shown in the app. |
| `version` | yes | Semver. Updates compare it. |
| `image` | yes | `{ref, digest, platforms}`. `platforms` lists `linux/amd64`, `linux/arm64`. The target's arch must be listed. |
| `signature.cosign` | no | `{key}`: the cosign public key (PEM) that must have signed `digest`. Present on every SuperiorSoft catalog image (phase C). |
| `stateSchema` | no | An integer. It goes up when a version changes its data in a way the previous version cannot read. It controls rollback (section 7.3). Default 1. |
| `ports` | no | `[{name, container, protocol, expose}]`. `expose`: `internal` (default, other services only), `proxy` (Caddy routes to it), `loopback` (published to `127.0.0.1:<auto>` on the host; the default on This PC when there is no Caddy), `host` (published on all interfaces; only the edge service, Caddy, may ask for this). |
| `volumes` | no | `[{name, mount, backup}]`: named volumes `bos-<id>-<name>`. `backup: true` puts the volume in snapshots. |
| `env` | no | A map. Values may use placeholders. |
| `secrets` | no | `[{name, generate: {bytes} \| ask: {label} , as: "env:VAR" \| "file:/run/secrets/x"}]`. Generated once at install, kept on updates. `ask` secrets are typed by the person in the app and signed into the command as ciphertext (section 4.5). |
| `health` | yes | `{http: {port, path, expect}} \| {tcp: {port}} \| {exec: [..]}` plus `intervalMs`, `timeoutMs`, `retries`, `startPeriodMs`. The engine also writes it as the container's Docker `HEALTHCHECK`. |
| `depends` | no | `[{alias, service, version, needs, params, shared}]`: `needs` names a capability of the provider (for example `database`). `shared` defaults to true (section 2.4). |
| `provides` | no | `{<capability>: {provision: [exec..], deprovision: [exec..], outputs: {key: template}}}`: how this service serves a dependent. |
| `web` | no | `{port, path, domain}`: a Caddy route. `domain: "auto"` means `<id>.<target.domain>`. |
| `discover` | no | `{name, url, credentials: [secret names], kind}`: what `services.resolve(name)` gives an app (section 8.3). |
| `resources` | no | `{memoryMb, memoryMinMb, cpus}`. `memoryMb` becomes the container limit. `memoryMinMb` is used by the planner's fit check. |
| `run` | no | `{user, command, entrypoint, readOnlyRoot, tmpfs, capAdd, stopTimeoutMs}`. `capDrop: ALL` is always applied. |
| `update` | no | `{strategy: "recreate" \| "parallel", backup: bool, settleMs}`. Defaults: `recreate`, `backup: true` when a volume has `backup`, `settleMs` 120000. |
| `role` | no | `edge` for Caddy only (the one service allowed `expose: host` on 80/443). |

### 2.3 Examples

**postgres** (a provider; the image comes from our signed mirror in phase C):

```json
{
  "schema": 1,
  "id": "postgres",
  "name": "PostgreSQL",
  "version": "17.2.0",
  "publisher": "SuperiorSoft (mirror of postgres:17-alpine)",
  "license": "PostgreSQL",
  "image": { "ref": "ghcr.io/superiorsoft-llc/mirror/postgres", "digest": "sha256:<64 hex>", "platforms": ["linux/amd64", "linux/arm64"] },
  "signature": { "cosign": { "key": "-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----" } },
  "stateSchema": 17,
  "ports": [ { "name": "pg", "container": 5432, "protocol": "tcp", "expose": "internal" } ],
  "volumes": [ { "name": "data", "mount": "/var/lib/postgresql/data", "backup": true } ],
  "secrets": [ { "name": "superuser_password", "generate": { "bytes": 24 }, "as": "file:/run/secrets/pg_password" } ],
  "env": {
    "POSTGRES_PASSWORD_FILE": "/run/secrets/pg_password",
    "POSTGRES_INITDB_ARGS": "--auth-host=scram-sha-256"
  },
  "run": {
    "user": "70:70",
    "command": ["postgres", "-c", "shared_buffers=64MB", "-c", "max_connections=30", "-c", "work_mem=2MB", "-c", "maintenance_work_mem=32MB"],
    "stopTimeoutMs": 60000
  },
  "health": { "exec": ["pg_isready", "-U", "postgres"], "intervalMs": 5000, "timeoutMs": 3000, "retries": 5, "startPeriodMs": 30000 },
  "resources": { "memoryMb": 256, "memoryMinMb": 128 },
  "provides": {
    "database": {
      "provision": [
        ["psql", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", "CREATE ROLE \"${params.user}\" LOGIN PASSWORD '${binding.password}'"],
        ["psql", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-c", "CREATE DATABASE \"${params.database}\" OWNER \"${params.user}\""]
      ],
      "deprovision": [
        ["psql", "-U", "postgres", "-c", "DROP DATABASE IF EXISTS \"${params.database}\""],
        ["psql", "-U", "postgres", "-c", "DROP ROLE IF EXISTS \"${params.user}\""]
      ],
      "outputs": {
        "host": "postgres", "port": "5432",
        "user": "${params.user}", "password":
          "${binding.password}", "database": "${params.database}",
        "url": "postgres://${params.user}:${binding.password}@postgres:5432/${params.database}"
      }
    }
  },
  "update": { "strategy": "recreate", "backup": true }
}
```

`params` values are checked against `^[a-z][a-z0-9_]{0,62}$` before they reach a template. The engine passes `${binding.password}`
to `exec` as an argument, never through a shell, so no quoting attack reaches a shell. Deprovision runs only on a remove that the
person confirmed with "delete data".

**starbase** (depends on postgres; web route; discovery):

```json
{
  "schema": 1,
  "id": "starbase",
  "name": "StarbaseCMS",
  "version": "1.0.0",
  "publisher": "SuperiorSoft",
  "license": "Apache-2.0",
  "image": { "ref": "ghcr.io/superiorsoft-llc/starbase", "digest": "sha256:<64 hex>", "platforms": ["linux/amd64"] },
  "signature": { "cosign": { "key": "-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----" } },
  "stateSchema": 1,
  "depends": [
    { "alias": "db", "service": "postgres", "version": ">=16 <18", "needs": "database",
      "params": { "database": "starbase", "user": "starbase" } }
  ],
  "ports": [ { "name": "http", "container": 3000, "protocol": "tcp", "expose": "proxy" } ],
  "volumes": [ { "name": "uploads", "mount": "/app/uploads", "backup": true } ],
  "secrets": [
    { "name": "admin_api_key", "generate": { "bytes": 32 }, "as": "env:STARBASE_ADMIN_KEY" },
    { "name": "session_secret", "generate": { "bytes": 32 }, "as": "env:STARBASE_SESSION_SECRET" }
  ],
  "env": {
    "DATABASE_URL": "${dep.db.url}",
    "STARBASE_PUBLIC_URL": "${proxy.url}"
  },
  "run": { "user": "1000:1000", "readOnlyRoot": true, "tmpfs": ["/tmp"] },
  "health": { "http": { "port": "http", "path": "/api/health", "expect": 200 }, "intervalMs": 5000, "timeoutMs": 3000, "retries": 3, "startPeriodMs": 60000 },
  "resources": { "memoryMb": 384, "memoryMinMb": 192 },
  "web": { "port": "http", "path": "/", "domain": "auto" },
  "discover": { "name": "starbase", "kind": "http", "url": "${proxy.url}", "credentials": ["admin_api_key"] },
  "update": { "strategy": "recreate", "backup": true, "settleMs": 120000 }
}
```

The Starbase health path and env names here are placeholders. The Starbase team fixes the real ones when they build the image
(slice C6).

**caddy** (the edge; the manager owns its config):

```json
{
  "schema": 1,
  "id": "caddy",
  "name": "Caddy",
  "version": "2.9.1",
  "publisher": "SuperiorSoft (mirror of caddy:2-alpine)",
  "license": "Apache-2.0",
  "role": "edge",
  "image": { "ref": "ghcr.io/superiorsoft-llc/mirror/caddy", "digest": "sha256:<64 hex>", "platforms": ["linux/amd64", "linux/arm64"] },
  "signature": { "cosign": { "key": "-----BEGIN PUBLIC KEY-----\n...\n-----END PUBLIC KEY-----" } },
  "ports": [
    { "name": "http", "container": 80, "protocol": "tcp", "expose": "host" },
    { "name": "https", "container": 443, "protocol": "tcp", "expose": "host" },
    { "name": "h3", "container": 443, "protocol": "udp", "expose": "host" }
  ],
  "volumes": [
    { "name": "data", "mount": "/data", "backup": true },
    { "name": "config", "mount": "/config", "backup": false }
  ],
  "run": { "command": ["caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"], "capAdd": ["NET_BIND_SERVICE"] },
  "health": { "exec": ["caddy", "validate", "--config", "/etc/caddy/Caddyfile"], "intervalMs": 30000, "timeoutMs": 5000, "retries": 3, "startPeriodMs": 10000 },
  "resources": { "memoryMb": 96, "memoryMinMb": 48 },
  "update": { "strategy": "recreate", "backup": false, "settleMs": 60000 }
}
```

**How the manager drives Caddy.** The manager writes the whole `Caddyfile` into the Caddy container with `put_archive`, then
runs `caddy reload` with `exec`. Caddy's admin endpoint stays on its own loopback (`admin localhost:2019`). No other container
can reconfigure it, and no shared volume is needed.

The `Caddyfile` is generated from the `web` blocks of the installed services. For each route Caddy obtains a certificate by
itself (HTTP-01 or TLS-ALPN-01), so no DNS token lives on the server.

### 2.4 Dependencies

- **The resolver** reads `depends`, picks an installed provider that satisfies the `version` range, or adds one from the catalog
  to the plan. It orders creation topologically and refuses cycles.
- **Shared by default.** One Postgres per target serves every dependent, each with its own database and role. This is what fits
  Small (1 GB).
- **Own provider on request.** `shared: false` gives the dependent its own provider instance (`postgres-<dependent>`).
- **Trade-off:** shared saves 100 to 200 MB per extra dependent but couples their Postgres upgrades. Moving a database out of the
  shared instance later is a data migration (section 12, item 7).
- **Bindings.** A binding (dependent, alias, provider, params, generated password) is stored in the state. Its `outputs` fill
  `${dep.<alias>.*}`.
- **Removing a provider** that still has dependents is refused, with the list of dependents.

### 2.5 Networks

| Network | Members | Why |
|---|---|---|
| `bos-edge` | caddy and every service with a `proxy` port | Caddy reaches the web services, and nothing else |
| `bos-<provider>` | one provider instance and its dependents | Starbase reaches Postgres; a service that does not depend on Postgres cannot reach it |

Only Caddy publishes host ports (80/443). The manager publishes `127.0.0.1:18995`. On This PC, a `loopback` port publishes to
`127.0.0.1:<auto>` only.

---

## 3. The engine API and state storage

### 3.1 Commands

The same command set serves both forms:

- **embedded:** Rust calls behind `os_services_*`;
- **headless:** `POST /v1/cmd` with a JSON body, and `GET` for reads.

Every write follows the same two-step shape: **plan, then apply.**

```text
plan(op, args)  -> {plan, planSha256}          pure: what would happen (images, containers, volumes, secrets made,
                                               dependencies provisioned, routes, memory fit, warnings)
apply(op, args, planSha256, proof) -> {rid}    the engine re-plans; it runs only if the new plan hashes the same
```

So a device signs exactly what it saw. If anything changed between showing and signing (a new catalog version, a container
that died), the hash differs and the apply is refused with `plan-changed`. This is the REMOTE-APPROVE-1 "sha256 must match"
rule, applied to a whole plan.

| Command | Kind | Auth (headless) | Notes |
|---|---|---|---|
| `hello` | read | none | Manager version, `instanceId`, pairing state (`unpaired` / `paired`), device-set version. Nothing secret. |
| `pair` | write | the one-time code (section 4.2) | The first device becomes admin. |
| `session` | auth | device signature (challenge) | A 15-minute session token for reads and low-risk actions. |
| `status` | read | session | Runtime info, memory, each service's state and health. |
| `services.list`, `service.get` | read | session | Installed and adopted services. Secrets are never included. |
| `catalog.list` | read | session | Sources and entries (section 7.5). |
| `adoptable.list` | read | session | Unmanaged containers, read-only (section 6). |
| `logs` | read | session | A stream: `since`, `tail`, `follow`. |
| `audit.list` | read | session | Paged. |
| `devices.list` | read | session | Ids, names, roles, key fingerprints, added by whom and when. |
| `plan` | read | session | Any write op below, dry run. |
| `start`, `stop`, `restart` | write | session | Low risk. They change no image, data or trust. |
| `credentials.get` | read | session + unlock on the device | Used by the OS's discovery proxy (section 8.3). |
| `install`, `update`, `rollback`, `remove` | write | **signed** | `remove` takes `deleteData` (default false). |
| `configure` | write | **signed** | Change env or an `ask` secret. Recreates the container. |
| `backup.run` | write | session | Writes a snapshot. Destroys nothing. |
| `backup.restore` | write | **signed** | Overwrites data. |
| `adopt`, `release` | write | **signed** | Section 6. |
| `devices.add`, `devices.remove`, `devices.role`, `devices.rotate` | write | **signed by an admin** | `rotate` is signed by the old key and carries a signature by the new key. |
| `pairing.open` | write | **signed by an admin** | A fresh one-time code (rarely needed: `devices.add` is the normal path). |
| `settings.set` | write | **signed by an admin** | Manager settings (limits, ports, catalog sources). |
| `manager.update` | write | **signed** | Self-update to a signed, digest-pinned manager release (section 7.6). |
| `api.stop`, `api.suspend`, `api.resume`, `api.destroy` | write | **WebServices control key** (phase D) | The only things the API may do alone (section 4.7). |
| `health.rollback` | internal | none | The engine's own automatic rollback. Never accepted from outside. |

Every result carries `{ok, rid?, state?, error?: {code, message}}`. Each error `code` has one fixed sentence, the
`approvals::Refusal` pattern. Nothing internal (paths, stack traces, secrets) goes back.

### 3.2 State on the server: one volume

Everything the manager knows lives in the volume `battalion-manager-state`, mounted at `/state`:

```text
/state/manager.json              {schema, instanceId (uuid, made once), settings: {port, limits, sources, domain}}
/state/devices.json              {schema, version, devices: [{id, name, role, key, addedBy, addedAt, lastSeen}], setHash}
/state/pairing.json              {codeSha256, expiresAt, attemptsLeft}  (absent once paired)
/state/nonces.json               {"<nonce>": expiresAt}   pruned past the window
/state/journal.jsonl             write-ahead journal (battalion-host::journal format)
/state/audit.jsonl               append-only, hash-chained: {seq, at, actor, op, subject, planSha256, outcome, prevHash, hash}
/state/services/<id>/installed.json   {version, manifestSha256, imageDigest, containerId, state, previous: {...}, adopted?: {...}}
/state/services/<id>/manifest.json    the exact signed manifest installed (+ manifest.minisig)
/state/services/<id>/previous/        the previous manifest (kept for rollback)
/state/bindings.json             dependency bindings (dependent, alias, provider, params)
/state/secrets/<id>.json         generated and asked secrets, mode 0600
/state/catalog/                  last good copy of each catalog source
/state/edge/Caddyfile            the last generated Caddy config (the source of what was put into Caddy)
/state/lock                      one writer (battalion-host::lock); used by the self-update takeover
```

Backups are data, not manager state. They go in their own volume `battalion-backups` (section 7.4), so a full backups volume
never stops the manager from writing its state.

**Secrets at rest on the server are not encrypted, and that is a choice.** Any key that could decrypt them would sit beside them
in the same volume, and the same values are in the containers' environment, which every socket holder can read. The file mode
and the single socket holder are the real protection. Root on the host can read them, as root can read any container.

### 3.3 State on the desktop

```text
<home>/services/targets.json          [{id, label, kind: "local"|"ssh"|"droplet", host, port, user, auth: "key"|"ws-cert",
                                         sshKeyRef, hostKeyPin, managerInstanceId, deviceId}]
<home>/services/local/                This PC's engine state: the /state layout above, minus devices/pairing/nonces
<home>/services/audit.jsonl           what this device signed, for every target (its own copy)
<home>/services/catalog/              cached catalogs
<home>/ssh/known_hosts                OpenSSH format, one pinned host key per target
<home>/keystore/                      section 4.6
os.json "services": {...}             settings: managerPort (18995), tunnelIdleMs, lockAfterMs, sources, ...
```

Every number is a setting with a default, in `os.json` (the battalion-host rule: unknown keys ignored, missing keys default).
Setting names:

- `services.applyWindowMs` (3600000);
- `services.sessionMs` (900000);
- `services.pairCodeTtlMs` (600000);
- `services.healthSettleMs` (120000);
- `services.tunnelIdleMs` (600000);
- `services.keepBackups` (7);
- `services.maxLogBytes`;
- `services.requestsPerMinute`.

---

## 4. Security model

### 4.1 Principals and keys

| Who | Key | Where it lives | Can do |
|---|---|---|---|
| A device (PC, phone) | ed25519 **services device key**, minisign format (the `devicekey.rs` format) | The device's BattalionOS vault (`<home>/keystore/`), unlocked by passphrase or latch | Sign commands. With role `admin`, also change the device set |
| The device's SSH identity | ed25519 SSH key, one per device | The same vault | Open the SSH tunnel to a server whose `authorized_keys` has it (an existing server), or get a 1-hour WebServices certificate for it (droplets) |
| The manager | `instanceId` (not secret). Phase D adds a client certificate from the WebServices CA, rotated | `/state` | Answer and act. Phase D: dial home |
| WebServices API | **control key** (ed25519). Its public half is pinned at provisioning | WebServices secret store; public half in `/state/manager.json` | `api.stop` / `api.suspend` / `api.resume` / `api.destroy` only |
| Image publisher | cosign key (ECDSA P-256) | The build machine's BattalionOS vault (phase C) | Sign image digests |
| Manifest / catalog publisher | minisign key | The same | Sign `service.json` and catalogs |

**A new key for services, not the existing device key.** Today `keys/local-repo.key` is stored unencrypted and signs personal
apps. A key that controls servers must sit behind the passphrase, so the services key is a new key in the vault. Moving the
existing key into the vault would change PERSONAL-APPS-1 behaviour, which is outside this ticket (Q11).

### 4.2 Pairing (first admin)

There are two ways to get the first admin.

**A. Pinned at install (preferred, no code to type).**

1. BattalionOS installs the manager over SSH (section 5.3) and passes `--admin-key <public line> --admin-name "<device name>"`.
2. Droplets use the same flag in cloud-init. The key is public, so being readable in user_data is harmless.
3. The manager writes `devices.json` with that one admin at its first start. The pairing state is `paired` from the first
   second.

**B. One-time code (manual install).**

1. With no device and no `--admin-key`, the manager makes a pairing code. The format is PCREPO-2's: 16 symbols of Crockford-style
   base32 (80 bits), shown `XXXX-XXXX-XXXX-XXXX`.
2. It stores only `sha256(code)`.
3. It prints the code once to its log (`docker logs battalion-cloud-manager`).
4. The code lives `services.pairCodeTtlMs` (10 minutes) and is spent by the first attempt, right or wrong. Attempts are
   rate-limited.
5. The device sends `pair {code, deviceId, name, key, at, nonce, signature}`. The signature, by the device key over
   `battalionos-services-pair-v1\n<instanceId>\n<code>\n<deviceId>\n<at>\n<nonce>\n`, proves the device holds the key.
6. An expired code is renewed only by restarting the manager with `--new-pair-code`, which needs a shell on the host.

After the first admin, `pair` answers `already-paired` forever. New devices join through `devices.add` (section 4.4).

### 4.3 Signed commands

The signed message extends the REMOTE-APPROVE-1 `message()` to services. The fields are fixed lines, so no field can bleed into
another:

```text
battalionos-services-v1\n
<instanceId>\n          which manager (a signature for one server never works on another)
<deviceId>\n
<rid>\n                 request id, chosen by the device (also the audit key)
<op>\n                  install | update | rollback | remove | configure | backup.restore | adopt | release |
                        devices.add | devices.remove | devices.role | devices.rotate | pairing.open | settings.set | manager.update
<subject>\n             service id, container id (adopt), or device id
<planSha256>\n          lower-case hex sha256 of the canonical plan JSON the device was shown
<at>\n                  ms since the epoch, the device's clock
<nonce>\n               16 to 64 of [A-Za-z0-9_-]
```

The signature is minisign prehashed (`ED`), made by `DeviceKey::sign` and checked by `minisign_verify`, both already used.

The manager accepts only when **every** check passes, in this order. Each failure has one code and one sentence, like
`approvals::Refusal`:

1. The device is in `devices.json` (`unknown-device`).
2. Its role allows the op (`not-allowed`).
3. The signature holds for that device's key (`bad-signature`).
4. `instanceId` is this manager's (`wrong-manager`).
5. `|at - now| <= services.applyWindowMs`, 1 hour (`expired`).
6. The nonce is well formed and unseen (`replayed`). Nonces are kept until `at + window + margin`.
7. A fresh plan hashes to `planSha256` (`plan-changed`).

Then the nonce is recorded, the action is journaled, and the audit line is written **before** the action runs. A refusal is
audited too.

**Roles.**

- `admin`: everything, including the device set.
- `member`: install, update, rollback, remove, configure, restore, adopt.
- `start` / `stop` / `restart` / `backup.run` / reads: any paired device, through a session.

The last admin cannot be removed or demoted (`last-admin`).

**Sessions.**

1. `session {deviceId, at, nonce, signature}` signs `battalionos-services-session-v1\n<instanceId>\n<deviceId>\n<at>\n<nonce>\n`.
2. The answer is a random token, held in memory only, valid `services.sessionMs` (15 minutes).
3. Sessions die when the device is removed or the manager restarts.

### 4.4 Changing the device set, rotation, revocation

- **Add.** `devices.add {id, name, role, key}`, signed by an admin.
  - Normal path for a phone: the PC already knows the phone from PCREPO pairing and holds its REMOTE-APPROVE `approveKey`. The PC
    shows "Let <phone> manage <server>?" and signs the add itself.
  - A device the PC does not know shows its key fingerprint as a short code. The admin types or scans it.
- **Remove (revoke).** `devices.remove {id}`, signed by an admin. It takes effect at once: the device's sessions are dropped, and
  its not-yet-applied signed commands are refused (they fail check 1).
- **Rotate.** `devices.rotate {id, newKey, newKeySignature}`, signed by the old key. `newKeySignature` is the new key's signature
  over `battalionos-services-rotate-v1\n<instanceId>\n<id>\n<oldKeyFingerprint>\n<at>\n`, which proves the new key exists and
  agrees.
  - Rotation is offered when a device's vault is re-keyed.
  - It is offered on a schedule only if the owner asks for it (a setting, off by default).
- **Hash chain.** Each change bumps `devices.json` `version` and records `setHash = sha256(prevSetHash || canonical(devices))`.
  The Services app shows the version and fingerprints, so a change nobody made is visible.
- **Recovery (all admins lost).** On the host:
  - `docker exec battalion-cloud-manager bos-cloud-manager recover --new-pair-code` clears the device set (audited as
    `recover`) and prints a fresh code.
  - This needs a root shell on the server. Root controls the socket anyway, so recovery adds no new power (Q4).

### 4.5 Secrets typed by the person

An `ask` secret (for example an SMTP password) is entered in the Services app. It is sent inside the signed `configure` or
`install` args and covered by `planSha256`, so it cannot be swapped on the way. It is never written to the desktop's disk, and
it travels only inside the SSH channel. Over the later relay (phase D), it is sealed to the manager's public key (X25519, sealed
box) so the relay cannot read it. That needs a manager encryption key, added in slice D5.

### 4.6 The keystore under the BattalionOS folder

```text
<home>/keystore/vault.json      {schema, kdf: {alg: "argon2id", m, t, p, salt}, created,
                                 wraps: {passphrase: <XChaCha20-Poly1305 of the VMK>,
                                         latch?: {kind: "tpm"|"android-keystore", keyName, blob: <the VMK wrapped by the latch key>}}}
<home>/keystore/vault.bin       XChaCha20-Poly1305 under the VMK: {keys: {services-device: <ed25519>, ssh-device: <ed25519>,
                                 cosign?: <p256>, minisign-publisher?: <ed25519>}, imported: {...}}
<home>/ssh/known_hosts          pinned host keys (not secret)
<home>/services/targets.json    targets (not secret; names key refs, never keys)
```

- **The vault master key (VMK)** is 32 random bytes. It exists in memory only while the vault is unlocked.
  - The passphrase wrap is the only required wrap: Argon2id, with parameters tuned to about 0.5 s on the device and stored in
    `vault.json`.
  - The latch wrap is optional: a TPM key (Windows: NCrypt with the Microsoft Platform Crypto Provider) or an Android Keystore
    key wraps a copy of the VMK, and that blob lives in `vault.json`. **Only the latch key lives in the TPM or Keystore. It is
    non-exportable and never holds our keys.** Without the BattalionOS folder it opens nothing. Without that machine's TPM, the
    blob is useless.
- **`battalion-keystore` never returns key bytes.** It offers `sign(keyRef, bytes)`, `ssh_sign(keyRef, data)` and
  `public(keyRef)`, the `devicekey.rs` rule ("no command, event or result hands the secret out").
- **Locking.**
  - The vault locks after `services.lockAfterMs` of no use (default 30 minutes), when the OS locks, and on "Lock now".
  - While locked, read-only views still work: `known_hosts` and targets are not secret, and open tunnels stay up. Anything that
    needs a signature asks to unlock first.
  - Agents asking for a signed action while the vault is locked get `locked`. Their request waits in the approval queue, and the
    person unlocks while approving.

**Unlock options (your decision, Q1):**

| | Passphrase only | Passphrase + "remember on this device" (latch) |
|---|---|---|
| Daily use | Type the passphrase after each start and after each auto-lock | Unlocks itself on that device after start and auto-lock; the passphrase is still asked for device-list changes |
| Stolen disk or copied BattalionOS folder | Safe while the passphrase is strong (Argon2id) | Safe: the latch blob opens only with that machine's TPM |
| Malware running as you on the device | Can sign only while the vault is unlocked, and must catch it unlocked | Can unlock it any time the latch works: the TPM cannot tell BattalionOS from malware unless a PIN or Windows Hello is required |
| Stolen unlocked phone | Signs until auto-lock | Signs until revoked |
| Forgotten passphrase | Vault lost: re-create keys, re-add the device from another device | The latch still unlocks; you set a new passphrase from inside |
| Build cost | Low | Medium: TPM via NCrypt on Windows, Android Keystore through the Android shell; one slice each |

**My recommendation:** passphrase plus latch, with the latch **off by default**, offered per device. In both modes, `devices.*`,
`settings.set` and `manager.update` always ask for the passphrase, even when the latch is on. A possible middle step is a latch
that requires Windows Hello or the phone's biometric prompt before it unwraps; I would add it later if the plain latch feels too
loose.

### 4.7 What the WebServices API may do alone

The manager's code holds a fixed list of what the API may do: `api.stop`, `api.suspend`, `api.resume`, `api.destroy`. The list
is not a setting, so neither the API nor a setting can widen it.

| Op | Effect |
|---|---|
| `api.stop` | Stop one service or all services. |
| `api.suspend` | Stop all services and refuse every start until `api.resume`. A signed device command still works for read, backup and remove, so you can take your data out of a suspended server. |
| `api.resume` | Lift the suspension. |
| `api.destroy` | Stop all services, write a final audit line, and stop the manager. The data dies with the droplet, which WebServices deletes. |

These commands are signed by the WebServices control key with domain `battalionos-services-api-v1` and the same
`instanceId`, nonce and window rules. Phase B has no API principal at all: the control-key field is absent on your own server.

**Automatic rollback after a failed health check needs no signature** (section 7.3). It can only return to the exact previous
version that a device signed earlier.

### 4.8 Audit log

- `/state/audit.jsonl` holds one line per accepted or refused command, automatic rollback, recovery and device change:
  `{seq, at, actor: device id | "api" | "engine" | "host-shell", op, subject, rid, planSha256, outcome, refusal?, prevHash, hash}`.
- `hash = sha256(prevHash || canonical line without hash)`. A deleted or edited line breaks the chain, and the Services app says
  so.
- Root can rewrite the whole chain. Phase D therefore forwards each line to WebServices as it is written (an off-box copy).
- The desktop keeps its own `<home>/services/audit.jsonl` of what it signed.

### 4.9 Threat table

| # | Threat | What stops it | What remains |
|---|---|---|---|
| T1 | Stolen PC disk or copied BattalionOS folder | Vault under Argon2id passphrase; the latch blob needs that machine's TPM | A weak passphrase is guessable offline: enforce a minimum length and a strength meter |
| T2 | Malware running as the user on the PC | Signing needs an unlocked vault; every signed command shows a plan the person approves; `devices.*` always need the passphrase | While unlocked (or with the latch on), malware can ask for signatures and approve its own prompt by driving the UI. Mitigations: auto-lock, latch off by default, phone approval for remote targets |
| T3 | Stolen phone | Phone is `member` by default; revoke from the PC (`devices.remove`) takes effect at once; vault auto-lock | Signed commands it made before the revoke within the hour: each was a real approval |
| T4 | Compromised WebServices API or account | Manager accepts installs, updates and device changes only with device signatures; the API key is limited to stop/suspend/resume/destroy in code; SSH certs give a shell, not signing keys | An API attacker can stop or destroy (availability), and an attacker with an SSH cert gets root on the droplet (section 4.10) |
| T5 | Compromised registry or ghcr account, or a network attacker on the pull | Digest pinning (the bytes must match); cosign signature checked against the manifest's key; manifest minisign-signed by the publisher | A stolen publisher signing key: rotate keys, revoke via a catalog update (phase C) |
| T6 | Malicious or broken manifest in a catalog | Manifest checks refuse privileged, host network, socket, host binds and extra capabilities; the plan shows ports, memory and volumes before signing | A malicious image with an allowed manifest can still misuse its own data and network: catalog trust is per publisher key |
| T7 | Malicious container already on the server (adoption) | Listing is read-only; adoption is signed; a privileged or socket-mounting container can be adopted only as `watch` (not read-only: start, stop, restart), never recreated | It was already running before us |
| T8 | Network attacker between PC and server | SSH with a pinned host key (`known_hosts` under the BattalionOS folder; TOFU with confirmation, or the pin from WebServices); manager on loopback only | First-contact TOFU on your own server: confirm the fingerprint shown by the server's console |
| T9 | Replay of a signed command | Nonce + 1-hour window + `instanceId` + `planSha256` | none |
| T10 | Clock skew or a clock attack | The window is symmetric; the manager uses the host clock (NTP); the device shows "check your clock" on `expired` | A host with a badly wrong clock refuses everything: visible, not silent |
| T11 | Bad manager release (it holds the socket = root) | Self-update only to a signed, digest-pinned release; takeover health-checked; the old manager stays until the new one is healthy | A signed bad release: the same as T5, plus rollback to the previous digest |
| T12 | Leaked bootstrap token (phase D, readable in user_data) | Single use; traded once for a short-lived cert; dead after the trade; the manager's first-boot trade happens before any customer use | A trade raced by something on the droplet before the manager: only root on the droplet can do that, and root already wins |
| T13 | Prompt-injected agent asks for an install | Agents never hold keys; every write action is a person-approved request (CAL-AGENT-1 seam) with the plan shown | A person who approves without reading |
| T14 | DoS on the manager API | Loopback only (only SSH users reach it); rate limits per session; bounded request size | none beyond SSH access |
| T15 | Let's Encrypt rate limits (50 certs/week/domain) | One cert per service host, renewed by Caddy | Many customer servers on one parent domain: WebServices watches the count (phase D) |
| T16 | Data loss on a failed update | Pre-update snapshot when `stateSchema` goes up or `update.backup` is set; restore is part of rollback | Snapshots on the same disk: off-site backups come later (Q13) |
| T17 | Secrets visible via `docker inspect` | Only the manager holds the socket on servers | On the PC, Docker Desktop's pipe is open to the user's other tools: same-user processes can read container env (section 4.10) |

### 4.10 What this model does not protect

- **Root on the server.** Root controls the Docker socket, the `/state` volume and every container. Device signing protects the
  server from the API, the network and stolen accounts. It cannot protect it from its own root. On droplets the customer has
  root through `sudo NOPASSWD` (DEPLOY-FACTS section 3). That is their own server.
- **On your PC, the manager is not the only socket holder.** Docker Desktop's pipe is open to any process of your user. The rule
  "the manager is the only socket holder" holds on servers. On the PC it means the only *BattalionOS* component that uses the
  socket. Containers made by other tools show up as unmanaged and adoptable.

---

## 5. Transport

### 5.1 Now: SSH tunnel (phases A to C, and D for desktop)

- **Client.** `battalion-ssh`, built on `russh`, in the BattalionOS process. No `ssh.exe`, no `~/.ssh`, no ssh-agent, no
  Windows OpenSSH.
- **Login.**
  - *Existing server:* the device's SSH key from the vault. BattalionOS shows its public line (`ssh-ed25519 AAAA... battalionos:<device>`)
    for you to add to the server's `authorized_keys`. It can also import an existing private key file into the vault once, and
    the file is never read again.
  - *Droplet:* BattalionOS asks WebServices `POST /hosting/v1/servers/{id}/ssh/certificate` with the device's SSH public key.
    The route exists today. It gets a 1-hour OpenSSH user certificate plus the endpoint, the login user and the pinned host-key
    fingerprint, and logs in with key + certificate.
  - **Technical risk to prove first (slice B1):** `russh` OpenSSH-certificate client auth. If it is missing in the pinned version,
    B1 adds it (a small patch upstream or a local extension) before phase D needs it. Phase B does not need it.
- **Host key.** Pinned in `<home>/ssh/known_hosts`.
  - *Existing server:* first contact shows the fingerprint and asks you to confirm it (TOFU).
  - *Droplet:* the pin comes from the WebServices certificate route (the host-key report already exists, DEPLOY-FACTS 1.8).
  - A mismatch is a hard stop, with no "continue anyway" button. Settings has "Forget this server's key" for a real re-install.
- **The channel.** One SSH connection per target, held by a `TunnelPool` in the desktop host. Each API call opens a
  `direct-tcpip` channel to `127.0.0.1:18995` on the server, and the HTTP request is spoken **over the channel stream**.
  - **No local listening port is opened on the PC**, so other local programs cannot use the tunnel.
  - Log follow uses one long-lived channel.
- **Lifetime.**
  - The pool connects on first use and keeps the connection alive with SSH keepalives.
  - It closes after `services.tunnelIdleMs` of no use (10 minutes).
  - It reconnects with backoff on network loss.
  - With certificates, a new certificate is fetched for each new connection (an open SSH session survives the cert's expiry,
    since sshd checks the cert only at login).
- **Server requirement.** sshd must allow TCP forwarding (`AllowTcpForwarding` defaults to yes; DEPLOY-FACTS shows our cloud-init
  does not change it). The Services app's "Check server" step tests it and says so plainly if it is off.

### 5.2 Later: dial-home websocket (phase D)

- The manager opens `wss://<api-domain>/api/superiorsoft/hosting/v1/managers/connect` out to WebServices. Only outbound traffic,
  so no inbound port is needed.
- **Bootstrap.**
  1. cloud-init passes a single-use token: 32 random bytes; WebServices stores only its sha256, with a 24-hour TTL, the same
     pattern as the host-key report token.
  2. At first boot the manager calls `POST .../managers/bootstrap {token, instanceId, csr}` and gets back a client certificate
     from a WebServices manager CA, valid 24 hours. The token is burned.
  3. The certificate is renewed over the open channel before half its life is gone. A manager offline past its certificate's life
     re-pairs only through a device-signed command over SSH (`settings.set` with a fresh bootstrap token).
- **What travels.**
  - Device-signed commands relayed opaque. The API cannot read `ask` secrets (sealed, section 4.5) and cannot forge signatures.
  - API control commands (section 4.7).
  - Audit lines forwarded.
  - Status summaries for the phone and offline devices.
- **The relay is not trusted.** The manager verifies device signatures exactly as over SSH. A relay that drops or delays messages
  can only cause commands to time out (`expired`).
- **Contract v1 additions (CM-A1c, agreed with WebServices for D5/D7).** The code and vectors are the authority:
  `crates/battalion-services-api/src/dialhome.rs`, `schemas/dialhome.schema.json`, `fixtures/dialhome/` (a test keeps every
  vector equal to the code).
  - **`ack {v, type:"ack", rid}`**, manager to API, sent on receipt of a `command` or `relay`, before any work. `result` is
    `{v, type, rid, ok, data?, error?{code, message?}}`; `data` is free-form JSON, at most 64 KiB as compact JSON.
    **Redelivery rule:** a rid seen before gets its stored ack (and result, if done) sent again and is never executed again.
  - **`audit {v, type, lines}`**, manager to API, up to 100 lines of `/state/audit.jsonl`: the same `AuditLine` type and hash
    chain as `battalion-services-auth` (`hash = sha256_hex(prevHash || canonical_json(line without hash))`, the log's first
    `prevHash` is empty). A batch is consecutive and chained; the API links its first line to the last one it stored.
    The API answers **`audit-ack {v, type:"audit-ack", upTo}`** with the highest stored `seq`; the manager resends from
    `upTo + 1`.
  - **`registry {v, type, host, username, token, expiresAt?}`**, API to manager, and the clear form `{v, type, host, clear:true}`.
    Held in memory only (W9); never logged (`Debug` hides the token).
  - **Identity key.** The manager has an ed25519 identity key in `/state`, an `ssh-ed25519 <base64>` line (no comment) on the
    wire. Its fingerprint (lower-case hex sha256 of the line, the `devices.list` rule) is in the `hello` answer
    (`identityKey`, `identityFingerprint`) and in the pairing answer (the device, flattened, plus the same two fields); the
    device pins the fingerprint.
  - **`sealKey {v, type:"sealKey", x25519, at, sig}`**, manager to device through the relay: the X25519 key that seals `ask`
    secrets (section 4.5). `sig` is plain ed25519 by the identity key over
    `battalionos-manager-sealkey-v1
<instanceId>
<x25519 b64>
<at>
` (standard base64 throughout). `SealKey::build`
    signs through a closure; `SealKey::verify` is the device's check (pinned fingerprint, then signature).
  - **Expiry rule:** the API stops delivering a relay at its device-signed `proof.at + services.applyWindowMs`
    (`relay_deliverable`); the manager would refuse it as `expired` past that point anyway.

### 5.3 Installing the manager on an existing server (phase B)

BattalionOS does it over the SSH connection, with your confirmation of each step:

1. **Check:** OS, arch, memory, free disk, `docker version`, whether the login user may use Docker (in the `docker` group or
   sudo), and whether TCP forwarding works.
2. **Run** one command:

   ```text
   docker run -d --name battalion-cloud-manager --restart unless-stopped \
     -v /var/run/docker.sock:/var/run/docker.sock \
     -v battalion-manager-state:/state \
     -p 127.0.0.1:18995:18995 \
     ghcr.io/superiorsoft-llc/cloud-manager@sha256:<digest> \
     serve --admin-key '<this device public line>' --admin-name '<device name>'
   ```

3. **Verify:** `hello` through the tunnel shows `paired`, and the device set holds exactly this device.

The same command, without `--admin-key`, is the manual install. It prints a pairing code to `docker logs`.

---

## 6. Adoption of existing containers

- **Listing (read-only, any session).** `adoptable.list` returns every container without the label
  `org.battalionos.managed=true`: name, image (ref and `RepoDigests`), state, health, ports, mounts, networks, created, and the
  compose project/service labels when present. Env values are **not** returned, only their names. Nothing is changed.
- **Adopt (signed).** `adopt {containerId, mode}`:
  - `watch`: the manager shows status and logs and offers start, stop and restart. **Watch is not read-only** (CM-SEC4 L3):
    a paired device can start, stop and restart the container, and the app says so on every Watch button. It never recreates
    the container, so updates and configure are not offered. Any container may be adopted in this mode.
  - `manage`: the manager writes an **adopted manifest** from `inspect`: image digest (from `RepoDigests`; an image with no
    registry digest can only be watched), ports, volumes and bind mounts as they are, env (values moved into
    `/state/secrets/<id>.json`), restart policy, networks. After that it may recreate the container for update, configure and
    rollback.
    - Bind mounts are kept as they are and flagged in the app. The manifest checks of section 2.1 are relaxed for adopted
      manifests on exactly those fields, and nowhere else.
    - A container that is privileged, mounts the Docker socket or uses the host network can be adopted only as `watch`.
- **Adoption touches nothing at adopt time.** Docker cannot add labels to a running container, so adoption is recorded in
  `/state/services/<id>/installed.json` (`adopted: {containerId, mode, adoptedAt, source: "compose:<project>/<service>" | "plain"}`).
  The managed labels appear only when the manager first recreates the container.
- **Compose projects.** Containers sharing `com.docker.compose.project` are shown as a group and can be adopted together.
  The app warns plainly: once managed, running `docker compose up` for that project will fight the manager. Use one or the other.
- **Update of an adopted `manage` container.** Pick a newer digest (from a catalog entry that matches the image, or a digest you
  enter). It follows the normal update flow with rollback (section 7). The first update recreates the container under the
  manager's labels and name scheme. The old container is kept stopped as the rollback copy.
- **Release (signed).** `release {id}`: the manager forgets the record. The container keeps running as it is. A container the
  manager already recreated keeps its labels with `org.battalionos.managed=false`, so it lists as unmanaged again.

---

## 7. Install and update flows, with rollback

### 7.1 Labels and names

Every object the manager creates carries labels:

- `org.battalionos.managed=true`
- `org.battalionos.instance=<instanceId>`
- `org.battalionos.service=<id>`
- `org.battalionos.version=<version>`
- `org.battalionos.rid=<rid>`

Names:

- container `bos-<id>`; during an update `bos-<id>-next`, and `bos-<id>-prev` for the kept copy;
- volumes `bos-<id>-<volume>`;
- networks `bos-edge` and `bos-<provider>`.

A container or volume with our name but **another `instance` label, or no label**, is never touched. It is reported as a
conflict, the supervisor's "foreign process: refused, never killed" rule.

### 7.2 Install

```text
plan:   resolve deps -> fit check (memoryMinMb sum vs the target's free memory; warn, refuse below a floor)
        -> names free? -> list: images to pull, networks, volumes, secrets to generate, bindings to provision, routes
        -> planSha256
apply (signed, journaled; each step is written before it runs):
  1 pull        each image by digest (registry auth for private images, section 9)
  2 verify      digest matches; cosign signature against the manifest's key (when the manifest names one)
  3 networks    ensure bos-edge / bos-<provider>
  4 volumes     ensure; remember which were NEW in this transaction
  5 secrets     generate missing ones -> /state/secrets/<id>.json
  6 deps        for each dependency, in order: install it first (the same steps, nested), wait healthy,
                run its `provides.<cap>.provision` with exec, store the binding
  7 create      container spec from the manifest + filled placeholders + labels + limits + capDrop ALL
  8 secret files  put_archive into the secret volume when `as: file:` is used (a helper run, section 7.4)
  9 start
 10 health      wait for healthy within startPeriodMs + retries x intervalMs
 11 route       regenerate the Caddyfile, put it, `caddy reload` (only when the service has `web`)
 12 commit      installed.json, audit "installed"
undo on any failure (reverse order): remove the route, remove containers made in this tx,
  deprovision bindings made in this tx, remove volumes that were NEW in this tx, keep pulled images
  (cheap to keep, and the next try is faster), audit "install-failed: <step>".
```

A crash mid-install is found in the journal at the next start and undone the same way (the Armory rule).

### 7.3 Update and automatic rollback

**`recreate` strategy** (stateful services, the default):

```text
plan:   new manifest, same id; diff of env, ports, volumes and resources; stateSchema old -> new; a backup step when needed
apply (signed, journaled):
  1 pull + verify the new digest (the old version keeps running)
  2 backup      snapshot of the `backup: true` volumes (+ the provider's dump hook, for example pg_dump) when
                update.backup is set OR stateSchema goes up. A backup that fails stops the update before any change
  3 stop old    stop bos-<id> (stopTimeoutMs), rename it to bos-<id>-prev
  4 create new  bos-<id> from the new manifest on the same volumes
  5 start + health   within startPeriodMs + retries x intervalMs
  6 route       Caddy upstream is the container name, so no change is needed unless `web` changed
  7 settle      watch for services.healthSettleMs (2 minutes): any unhealthy or exit -> automatic rollback
  8 commit      installed.json {version: new, previous: old}; bos-<id>-prev is kept, stopped, for a manual rollback
```

**Automatic rollback** (unsigned, audited `actor: engine`), if step 5 or 7 fails:

| stateSchema | Rollback |
|---|---|
| unchanged | Stop and remove the new container. Rename `bos-<id>-prev` back to `bos-<id>` and start it. Audit `rolled-back`. The update reports `update-failed {rolledBack: true}`. |
| went up, and the backup exists | Stop and remove the new container. **Restore the snapshot** into the volumes, then start `-prev`. Audit `rolled-back-restored`. |
| went up, and no backup | Leave the service `failed` with the reason, the old container and the new one both stopped. A person decides (the Armory's "state schema went up" rule). This case cannot happen through the normal path, because step 2 forces a backup when the schema goes up. It covers a backup that was deleted by hand. |

**`parallel` strategy** (stateless web services):

1. Create and start `bos-<id>-next` alongside the old container.
2. Wait for health.
3. Point the Caddy upstream at `-next`.
4. Watch for the settle period.
5. Stop and rename the old container to `-prev`, then rename `-next` to `bos-<id>`.

Rollback is: point Caddy back, remove `-next`. There is no downtime, but it needs memory for both containers at once. The fit
check refuses `parallel` when that does not fit, and the plan says so.

**Manual rollback (signed).** `rollback {id}` goes back to `previous` the same way. It is offered while `-prev` exists. It is
refused when `stateSchema` differs and no snapshot exists.

**Dependencies on update.** Updating a provider (Postgres) checks the version ranges of every dependent first. A provider update
outside a dependent's range is refused, with the list.

### 7.4 Backups and helper runs

- **Snapshot.** For each `backup: true` volume, the manager runs a short-lived **helper container from its own image**
  (`bos-cloud-manager helper snapshot`). It mounts the volume read-only and the `battalion-backups` volume, and writes
  `<id>/<time>/<volume>.tar.zst` plus a `manifest.json`: version, digest, stateSchema, sha256 of each file. A provider's dump
  hook (Postgres: `pg_dump -Fc` with `exec`) runs first, so a live database is captured consistently.
  - Reusing the manager image means no extra image to pull, sign or trust.
  - On This PC the embedded engine needs the same helper image. It is pulled once, signed like any service.
- **Retention.** The newest `services.keepBackups` (7) per service are kept.
- **Restore (signed).** Stop the service, restore the files into the volumes (the helper, `restore` mode), start, wait for health.
- **Secret files** (`as: file:`) use the same helper to write into the per-service secret volume `bos-<id>-secrets`, mounted
  read-only at `/run/secrets`.
- **Off-site copies are not in this design** (Q13). A later service (for example an S3-compatible target) can be a catalog entry.

### 7.5 Catalog sources

- `services.sources` in `os.json` (desktop) and in `/state/manager.json` (server) lists catalog urls (`https:` / `file:`), the
  Armory's source model: lenient reading, a last good copy kept, a bad entry skipped and reported.
- A catalog entry is `{id, name, publisher, publicKey (minisign), versions: [{version, manifestUrl, manifestSigUrl}]}`, with the
  whole catalog file minisign-signed.
- **Starts bare.** No source is configured by default. The Services app's "Add catalog" offers the SuperiorSoft catalog
  (phase C) with one click, and "Add from file" installs a single signed `service.json`.
- **A manifest with an unsigned image** (no `signature.cosign`, for example an image you made yourself) installs only after a
  plain warning ("this image is not signed by its publisher; the digest is pinned"). The warning is part of the signed plan, so
  a device approved it knowingly.

### 7.6 The manager's own update (self-update takeover)

The manager cannot replace its own container while it runs. The update works by takeover:

1. `manager.update` (signed) names a manager release: a signed `service.json` with `id: battalion-cloud-manager`.
2. The old manager pulls and verifies the new digest, then creates `battalion-cloud-manager-next` with the same socket and
   `/state` mounts and `serve --takeover`, **without a published port**.
3. The new manager waits for `/state/lock`. The old manager finishes its in-flight work, writes a handover line to the journal,
   releases the lock, and moves its loopback port: it stops and is renamed `-prev`. The new manager is recreated with the
   published port.
4. The new manager answers `hello` and passes its self-check: it reads the state and the runtime list. Then it commits.
5. Before step 3, the old manager starts a short-lived **watchdog helper** from its own (old, trusted) image. If the new manager
   is not healthy within the window, the watchdog removes the new container and restarts `-prev` with the published port. The
   old manager wins and audits `manager-rolled-back`. On success, the new manager stops the watchdog.

The exact port handover is the riskiest piece. Slice C5 builds and tests it first, with a crash test at each step (the
`crash-points` feature pattern of `battalion-host`).

---

## 8. Services app, agent tools, service discovery

### 8.1 The Services app (outline)

It is a preinstalled privileged app like the Armory (BOS-ARMORY-APP-1 pattern):

- its own repo (`battalionos-services`);
- permission `services.manage` added to `PRIVILEGED_PERMISSIONS`, held only by a package signed with the OS publisher key;
- the page calls `os_frame_services(cmd, args)`, which the host authorizes and routes to the embedded engine or the tunnel pool.

It reuses BattalionOS UI parts: the standard window, `AppDialog`, and the PcApprovalSheet pattern for approvals.

```text
┌ Targets ─────────┐ ┌ This PC · Docker Desktop 4.x · 3 services · 1.1 GB used ───────────────────────────────┐
│ ● This PC        │ │ [Installed] [Catalog] [Adopt] [Activity]                                                │
│ ● home-server    │ │ ┌ StarbaseCMS 1.0.0 ● healthy  https://starbase.localhost  384 MB ─ [Open] [⋯] ┐      │
│ ○ (droplets: D)  │ │ └──────────────────────────────────────────────────────────────────────────────┘      │
│ + Add server     │ │ ┌ PostgreSQL 17.2 ● healthy  internal  used by: starbase ───────────── [⋯] ┐           │
└──────────────────┘ │ └──────────────────────────────────────────────────────────────────────────┘           │
                     └──────────────────────────────────────────────────────────────────────────────────────────┘
```

| Screen | What it shows and does |
|---|---|
| Targets list | This PC, servers (phase B), droplets (phase D, hidden until then). Each shows reachability, manager version and pairing. "Add server": host, port, user; show this device's SSH public line; check; install the manager (section 5.3); pin the host key. |
| Installed | A card per service: name, version, health dot, URL, memory, "used by". |
| Service page: Overview | Status, health history, URL, dependencies, credentials ("Reveal" asks to unlock; copy only). |
| Service page: Logs | Live tail, search, download. |
| Service page: Updates | Available version, what changes (the plan diff), "Update", "Roll back" (when `-prev` exists). |
| Service page: Backups | List, "Back up now", "Restore". |
| Service page: Settings | Env and `ask` secrets: "Save" makes a signed `configure`. |
| Service page: Remove | "Keep data" is on by default. "Delete data" needs typing the service name. |
| Catalog | Sources, entries, "Install" -> the plan sheet. |
| Adopt | Unmanaged containers, read-only. "Adopt (watch)" / "Adopt (manage)". Compose groups. |
| Activity | The audit log of the target (manager side) and of this device, with the hash-chain check. |
| Devices (per server) | Device list, roles, fingerprints, set version. Add a device (my phone / by code), remove, change role. |
| Plan sheet (every signed command) | What will change: images (ref, digest, signed by), containers, ports, volumes, memory fit, warnings (unsigned image, bind mounts, data deleted). Buttons: "Approve and sign", "Send to phone", "Cancel". |

**Phone (phase B, through the PC).** The phone already pairs with the PC (PCREPO) and has its own device key
(REMOTE-APPROVE-1). The PC lists the phone as an approver for a server: the PC signs `devices.add` for the phone's key as
`member`. The phone receives plan sheets as notices, the REMOTE-APPROVE flow with `pc.services` notices, and signs with its own
key. **The phone's signature goes to the server through the PC's tunnel**, and the manager checks it against the phone's entry.
The PC is only a pipe for that command. Phase D adds the WebServices relay for when the PC is off.

### 8.2 Agent tools

**The seam already exists.** CAL-AGENT-1 app actions: `actions` in `app.json`, `bos-app action`, Infantry `infantry_app_action`,
and a person's Allow/Decline for `write` actions (`os_action_requests`, `os_action_answer`). The Services app declares its
actions. No new agent channel is built.

| Tool (app action) | write | Does |
|---|---|---|
| `services_targets` | no | List targets and their reachability |
| `services_list` | no | Installed and adopted services of a target |
| `services_status` | no | One service: state, health, version, URL |
| `services_catalog` | no | Catalog entries |
| `services_logs` | no | Last N lines (bounded by a setting) |
| `services_plan` | no | The plan of an install, update or remove (what the person would approve) |
| `services_install` | yes | `{service, target, version?}`: shows the plan sheet; on Allow the OS signs and applies |
| `services_update` | yes | `{service, target, version?}` |
| `services_rollback` | yes | `{service, target}` |
| `services_remove` | yes | `{service, target, deleteData?}`: `deleteData` is shown in red in the sheet |
| `services_restart` | yes | Session-level, so no signature, but still a person's Allow (owner rule: same approval as everything else) |
| `services_resolve` | no | `{name}` -> `{url, target}`. **Never credentials**: an agent that needs to call the service goes through the app or the OS proxy |

Agents never hold a key and never see a secret. A `write` action becomes a plan sheet. The Allow is the person's approval, and
only then does the OS sign. Whether Infantry lists each declared action as its own MCP tool named `services_<action>` (rather
than one generic `infantry_app_action`) is a small Infantry-side slice (A10). It is not a new mechanism.

### 8.3 Service discovery for apps (the StarbaseCMS fast connect layer)

- **Permission.** An app declares `services.connect:<name>` in `app.json` (for example `services.connect:starbase`). The person
  sees it at install, like any permission.
- **Resolve.** `bos.services.resolve("starbase")` -> `{target, url, kind, healthy}`. Resolution order:
  1. the target the person picked for this app (per-app setting);
  2. else This PC;
  3. else the only target that has the service;
  4. else ask the person.
- **Call (the default way).** `bos.services.fetch("starbase", "/api/posts", {method, body})`. The OS adds the credential from
  the service's `discover.credentials` and makes the call:
  - to This PC: on loopback;
  - to a server: over the tunnel, to the service's internal address.

  **The app never holds the credential or the server address.** This mirrors FS-REMOTE-PLAN's decision that "the page never
  holds a remote token", for the same reason: if pages held credentials, every installed app would be a credential holder, and
  that cannot be taken back from shipped apps (section 12, item 8).
- **Direct credentials (rare, opt-in).** An app with a process part that must open its own connection (for example a database
  driver) declares `services.credentials:<name>`, shown at install as "can read the password of <name>". The OS hands the
  binding outputs to the app's process only, never to its page.
- **How the call reaches a remote service.** A remote service's internal address is reachable from the server, not from the
  PC. The OS asks the manager to open a channel to the service's internal port: `direct-tcpip` to the service's container
  address on `bos-edge` (or the manager proxies). Slice B4 decides and tests which one. The manager-proxied form is the
  fallback that always works with a strict sshd.

---

## 9. WebServices integration points (later phases; none implemented here)

Each point names the side that builds it. All WebServices work lands in the Rust port (Kotlin prod is frozen, DEPLOY-FACTS
section 1) and needs your word (phase D).

| # | Point | WebServices side | Cloud Manager side |
|---|---|---|---|
| W1 | First boot | cloud-init gains: Docker install (`packages:` or the convenience script, version pinned), the manager `docker run` with digest, `--admin-key` (the owner device's services public key, given at server create), `--domain <server>.<customer root>`, the bootstrap token, per-tier swap. The host-key report stays the last step, so "SSH ready" also means "manager started". Golden `cloud_init.json` changes deliberately (DEPLOY-FACTS 7.11) | `serve` flags exist (phase B). `hello` reports ready |
| W2 | Server create carries the device key | `POST /hosting/v1/servers` takes `deviceKey` (public line) and `deviceName`; validated, stored on the doc, put in user_data | none |
| W3 | Per-server DNS | At create: an A record `<server>.<customer root>` through the DNS provider's API (provider abstraction like `ServerProvider`). At destroy: delete it. Domain and DNS host: Q5 | Caddy routes `<service>.<server>.<root>`, or path-based under one host name. Per-service A records or one record + paths: decided in D3 |
| W4 | Dial-home | `POST .../managers/bootstrap` (token -> 24 h client cert from a manager CA), `wss .../managers/connect`, cert rotation, a stored hashed per-server credential, revocation on destroy (DEPLOY-FACTS 7.5 and 7.14 gaps) | `dialhome` module: connect, renew, relay, forward audit |
| W5 | API-only commands | Routes `POST /hosting/v1/servers/{id}/manager/{stop,suspend,resume,destroy}`; the reconciler's teardown calls `suspend` before `power_off`, and `destroy` before delete | Fixed allow-list (section 4.7) |
| W6 | Device relay | Opaque store-and-forward of device-signed commands and sealed secrets, for the phone and offline devices; per-account rate limits | Same verification as over SSH |
| W7 | SSH certificates for the tunnel | Exists (`/ssh/certificate`, 1 h, principal `server-<id>`). No change | `battalion-ssh` cert login (B1 proves it) |
| W8 | Plans and sizes | `small-1g` / `standard-2g` sizes and plans in `hosting.json` and `plans.json`, Stripe TEST prices, `liveCatalog` price caps raised (DEPLOY-FACTS 8.3) | The planner's fit check uses the target's real memory, never the plan name |
| W9 | Private image pulls | A read-only registry token sent over the dial-home channel, never in user_data (DEPLOY-FACTS 7.4) | `RegistryAuth` for `pull`, held in memory only |
| W10 | Audit | Stores forwarded manager audit lines per server | Forwards each line as written |
| W11 | Firewall | No change: the manager is reached through SSH (22) and Caddy serves 80/443, already open (DEPLOY-FACTS section 6) | Never asks for another port |
| W12 | Runners | Runners get their own droplet (proposal), kept apart from customer data | A runner is just another catalog service on that droplet |

---

## 10. Phased build plan (ticket-sized slices)

Each slice is one ticket, about one worker-day. It lists what proves it done. The tests are the slice's own tests; full suites
run at staging.

### Phase A: your PC with Docker Desktop (no production)

| Slice | Builds | Done when |
|---|---|---|
| **A1 services-api** | `battalion-services-api`: manifest types, checks (refused fields, id rules, placeholders), canonical JSON + `planSha256`, the signed message builders, refusal codes, JSON schema; fixtures `starbase`, `postgres`, `caddy` | Unit tests: every refused field refused; every example passes; canonical hash stable across key order |
| **A2 engine core on a fake** | `battalion-services`: `ContainerRuntime` + an in-memory fake, the state store (`/state` layout via `battalion-host` store and journal), the resolver (ranges, cycles, shared provider), the planner | Unit tests on the fake: plans for starbase pull in postgres; cycle refused; fit check |
| **A3 Docker runtime** | `battalion-docker` on `bollard`: named pipe and unix socket, labels, networks, volumes, exec, put_archive, logs, events | An opt-in test against Docker Desktop with a tiny image on a test-only name prefix; never ports 8787/8788/18990/8797/8798/9222 |
| **A4 install and remove** | The journaled install and remove of section 7.2, undo, dependency provisioning (postgres `provides.database`), secrets, a local registry for real digests (`registry:2` in Docker Desktop on port 0 / a random port) | Opt-in e2e: install starbase-test + postgres from the local registry by digest, remove with and without data; a crash at each journal step undone at the next start |
| **A5 update and rollback** | `recreate` and `parallel`, health settle, automatic rollback, `stateSchema` rule, snapshot and restore via the helper run | e2e: a "broken" next version rolls back on its own; a schema bump restores the snapshot; manual rollback |
| **A6 keystore** | `battalion-keystore`: vault (Argon2id + XChaCha20-Poly1305), passphrase, auto-lock, `sign` / `ssh_sign` / `public` only. The latch is behind a trait, with the TPM implementation only if you pick it (Q1) | Unit tests: wrong passphrase refused; no API returns key bytes; a copied vault without the passphrase opens nothing |
| **A7 desktop embedding** | `os_services_*` / `os_frame_services` commands, Docker Desktop detection ("Start Docker Desktop" offered), reconcile at start, events to the UI | Commands documented in `docs/commands.md`; reconcile test |
| **A8 Services app (This PC)** | `battalionos-services` app: targets (This PC), Installed, Catalog (from file), service page, plan sheet | Seen working in the real BattalionOS window |
| **A9 service discovery** | `services.connect:<name>` permission, `bos.services.resolve` / `bos.services.fetch`, the OS proxy, `services.credentials:<name>` | A test app calls Starbase through the OS without holding the key |
| **A10 agent actions** | The Services app's `actions` (section 8.2); the Infantry side lists them as `services_*` tools if it does not already | An agent's `services_install` shows the plan sheet and installs only after Allow |
| **A11 backups** | Backup page, `backup.run` / `backup.restore`, retention | e2e: back up, break data, restore |
| **A12 measure Small** | Run manager + caddy + starbase + postgres under container memory limits that add up to a 1 GB machine (minus OS and Docker), plus a load script; record peak memory per container | A short report with numbers. It decides the Small tier's real limits (the proposal says "must be measured") |

### Phase B: your existing server (no production)

| Slice | Builds | Done when |
|---|---|---|
| **B1 battalion-ssh** | `russh` client: key login from the vault, `known_hosts` under `<home>/ssh/`, TOFU confirm, `direct-tcpip`, HTTP over a channel, the tunnel pool; **prove OpenSSH-certificate login** | Tests against a throwaway sshd container on a random port; cert login proven or a patch planned |
| **B2 headless binary** | `bos-cloud-manager serve`: engine + loopback HTTP API + `/state` + `hello` + helper modes; static musl build; distroless Dockerfile; local image only (no registry push yet) | Runs on Docker Desktop's Linux VM: `hello` answers on 127.0.0.1 only |
| **B3 auth layer** | `DeviceSigned`: pairing (pinned key and code), sessions, signed commands (section 4.3), roles, device-set changes, nonces, audit hash chain, `recover` | Unit tests for every refusal; replay, wrong manager, expired, plan-changed, last admin |
| **B4 remote targets** | "Add server" flow, manager install over SSH (section 5.3), automatic pairing, the remote half of `os_frame_services`, the discovery proxy over the tunnel (choose direct-tcpip or a manager proxy) | On the real existing server, with your word for the SSH step: manager installed, paired, status visible |
| **B5 adoption** | `adoptable.list`, `adopt` watch/manage, compose groups, `release` | Watch and manage tested on throwaway containers made for the test |
| **B6 Caddy edge** | The caddy service, route generation, put + reload, your own DNS A record for the server (a manual step on your existing server) | Starbase reachable over HTTPS on the server's name |
| **B7 app: servers** | Targets: servers, Adopt tab, Activity tab, Devices page | Seen working in the real window |
| **B8 phone through the PC** | `devices.add` for the paired phone, `pc.services` notices, the phone's plan sheet (the PcApprovalSheet pattern), signature relayed through the PC's tunnel | Phone approves an update on the server; the manager's audit shows the phone as signer |

### Phase C: image pipeline (ghcr.io is storage only)

**Nothing runs on GitHub.** The proposal's "CI in each service repo" therefore means **our own build runner**. GitHub Actions is
not used, and that also rules out keyless cosign: keyless needs a CI identity (OIDC) such as GitHub Actions. Images are signed
with a cosign **key** kept in the build machine's BattalionOS vault.

| Slice | Builds | Done when |
|---|---|---|
| **C1 build host** | A build script (`scripts/image-publish.*`): build (amd64; arm64 later), push to `ghcr.io/superiorsoft-llc/<name>`, print the digest. Runs on the machine you pick (Q3) | One test image pushed; digest recorded |
| **C2 signing** | cosign key-based signing pushed to ghcr; the engine's cosign verifier. **Choice:** our own small verifier for the key-based cosign format (the `simple signing` payload, ECDSA P-256, the `.sig` tag) over `sigstore-rs`. It is about 200 lines with fixtures, against a large dependency tree; `sigstore-rs` stays the fallback if the format grows. | Verifier fixtures made by real `cosign sign --key`; a tampered digest is refused |
| **C3 mirrors** | `postgres` and `caddy` re-published under `ghcr.io/superiorsoft-llc/mirror/*`, signed by us, so every catalog image is signed | Mirror digests in the catalog |
| **C4 catalog** | A signed SuperiorSoft catalog (minisign, reusing the Armory signing), hosted as a static file; "Add SuperiorSoft catalog" in the app | Install starbase from the catalog on This PC and on the server |
| **C5 manager releases and takeover** | Signed manager release manifests; `manager.update`; the takeover of section 7.6 with a crash test at each step | Update and failed-update tests on Docker Desktop |
| **C6 Starbase image** | In the Starbase repo, by its team: Dockerfile, health route, env names, then publish through C1/C2 | starbase manifest uses the real digest |

### Phase D: WebServices droplets (only on your word)

| Slice | Side | Builds |
|---|---|---|
| **D1 first boot** | WebServices (Rust) | W1 + W2: Docker + manager in cloud-init, the device key at create, golden updated |
| **D2 tiers** | WebServices (Rust) | W8: `small-1g`, `standard-2g`, Stripe TEST prices, swap per tier, using A12's numbers |
| **D3 DNS** | WebServices (Rust) | W3: per-server A record at create, removed at destroy; the DNS provider adapter |
| **D4 dial-home** | both | W4 + W5: bootstrap, manager CA, wss channel, rotation, API-only commands, teardown hooks |
| **D5 relay and sealed secrets** | both | W6 + section 4.5: device relay, manager encryption key, phone works with the PC off |
| **D6 droplet targets** | BattalionOS | Droplets in the Services app; cert-based tunnel (W7); create-server hand-off to the WebServices app |
| **D7 audit forwarding** | both | W10 |

---

## 11. Open questions for the owner

| # | Question | My recommendation |
|---|---|---|
| Q1 | Keystore unlock: passphrase only, or passphrase plus "remember on this device"? | Passphrase + latch, latch off by default; device changes always need the passphrase (section 4.6) |
| Q2 | Which server is your existing server? OS, arch, memory, Docker version; does it run docker compose today; may BattalionOS SSH to it with a new key? | Needed before slice B4 |
| Q3 | Nothing runs on GitHub: which machine builds and signs images, and where does the cosign key live? | A build machine we control (your PC or a small build droplet), key in its BattalionOS vault |
| Q4 | If you lose every device, may a root shell on the server reset the manager's device list? | Yes: root already controls Docker, so nothing stronger is possible |
| Q5 | Domain and DNS host for customer servers, and the real API domain | (from the proposal, still open) |
| Q6 | Prices for Small (1 GB) and Standard (2 GB); does Basic stay on sale? | Decide after A12's measurement |
| Q7 | Upgrading a server to a bigger plan: now or later? | Later (DEPLOY-FACTS 8.4: no resize exists; it is large) |
| Q8 | Manager image: public or private? | Public: it holds no secret, users can inspect what holds their socket, and it needs no pull token at first boot |
| Q9 | May a phone be an `admin` (change the device list), or only a `member`? | Member by default; you can promote it |
| Q10 | User-added services with unsigned images: allowed with a warning, or catalog-only? | Allowed with the warning (it is your server); catalog images always signed |
| Q11 | Should the existing unencrypted device key (`keys/local-repo.key`, personal apps) move into the vault too? | Yes, as its own ticket later; not part of this work |
| Q12 | Where should this design live long-term? | Copy to the BattalionOS repo's `docs/plans/` when phase A starts |
| Q13 | Off-site backups: where to (S3-compatible, another server, your PC)? | Later; a catalog service, not core |
| Q14 | One shared Postgres per server (saves memory), or one per app? | Shared by default; per-app on request (section 2.4) |

---

## 12. Decisions that are expensive to reverse

| # | Decision | Why it is hard to undo |
|---|---|---|
| 1 | The signed message format and its domain line (`battalionos-services-v1`) | Every device and manager in the field speaks it. A change needs a `-v2` domain and both versions accepted for a while |
| 2 | The manifest field names (`service.json` schema 1) | Third-party manifests ship against them. Unknown fields are ignored, so adding is cheap; renaming is not |
| 3 | The `/state` layout on servers | Every running manager must migrate it on update. Each file carries `schema` for that reason |
| 4 | Container labels `org.battalionos.*` and the name scheme `bos-<id>` | Once on real containers, a rename means recreating them all |
| 5 | The manager on loopback + SSH as the only way in | Opening a public port later changes the whole security posture. The relay (phase D) is outbound-only so this stays true |
| 6 | Embedded on the PC, headless on servers | Cheap to change: one engine, two `Authorizer`s. Listed because it looks expensive but is not |
| 7 | One shared Postgres per target | Splitting later is a data migration per app per server |
| 8 | Apps never hold service credentials (the OS proxy is the default) | If apps ever get credentials by default, every shipped app becomes a credential holder; that cannot be taken back |
| 9 | ghcr namespace and image names | Manifests and catalogs pin them; moving means re-signing and re-publishing every manifest |
| 10 | The first admin key pinned at provisioning | A wrong pin locks you out until host-shell recovery. The Services app shows the pinned fingerprint on the first connection, so a wrong pin is seen at once |
| 11 | A services key separate from the existing device key | Merging them later means re-adding every device on every server |

---

## 13. What exists and is reused (searched first)

| Need | Already there (BattalionOS `origin/main @ 1770dc7`) | Used for |
|---|---|---|
| Atomic writes, a write-ahead journal, one-writer locks | `battalion-host` `store::write_atomic`, `journal` (Begin/Step/Commit/Abort, torn line ignored), `lock` | Engine state, install/update journal, the takeover lock |
| An install/update/rollback state machine | `state.rs` (`current.json` `{version, previous, state}`), `armory/update.rs` (staged, switch, roll back unless the state schema went up) | The same rules for containers (section 7.3) |
| Foreign processes refused, never killed | `supervisor.rs` (`proc.json` pid + start time) | Foreign containers and volumes refused (section 7.1) |
| A device key, minisign format, secret never handed out | `armory/devicekey.rs` (`DeviceKey::sign`, `public_line`) | The format of the services device key; signing |
| Signed decisions with a nonce and a 1-hour window, fixed refusal sentences, an audit file | `armory/pcrepo/approvals.rs` (`message`, `verify`, `Refusal`, `valid_nonce`, `approvals-audit.jsonl`) | The signed command format and checks (section 4.3) |
| A one-time pair code, hashed secrets, rate limits | `armory/pcrepo/pairing.rs` (16-symbol base32 code, TTL, spent by first attempt) | Manager pairing (section 4.2) |
| Phone pairing and its device key | PCREPO-5/8 (`battalion://pair`), REMOTE-APPROVE-1 `approveKey` | Phone as a member; phone approval sheets (B8) |
| A pinned identity with no CA | `armory/pcrepo/tls.rs` (pin = sha256 of the DER) | The pinning idea for SSH host keys |
| Catalog sources, last good copy, lenient reading, minisign checks | `armory/catalog.rs`, `armory/sig.rs`, `docs/apps/armory.md` | Service catalogs (section 7.5) |
| A privileged first-party app signed by the OS key | BOS-ARMORY-APP-1 (`armory.manage`, `PRIVILEGED_PERMISSIONS`, `trust.rs`) | The Services app (`services.manage`) |
| Agent actions with person approval | CAL-AGENT-1 (`actions` in `app.json`, `os_action_requests` / `os_action_answer`, `infantry_app_action`) | `services_*` tools (section 8.2) |
| "The page never holds a remote token" | FS-REMOTE-PLAN 2.2; `roots.rs` reads `tokenFile` under the BattalionOS folder, never in an answer | Service discovery through the OS proxy (section 8.3) |
| The droplet SSH cert route and host-key pin | WebServices `/ssh/certificate` (1 h, principal `server-<id>`), host-key report (DEPLOY-FACTS 1.8, 3) | Droplet tunnels (W7) |

**Not found, so built new:**

- an encrypted keystore. BattalionOS keeps `keys/local-repo.key` unencrypted. FS-REMOTE-PLAN once planned Windows Credential
  Manager, and that is now ruled out by your rule;
- an SSH client;
- a Docker client;
- a cosign verifier;
- a headless BattalionOS binary.
