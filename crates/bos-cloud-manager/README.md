# bos-cloud-manager

The headless Cloud Manager (design `docs/plans/CLOUD-MANAGER.md`, sections 1.1, 3.2, 5 and slice B2). It runs as the
container `battalion-cloud-manager` on a server: the only holder of the host's Docker socket, with all its state in the
volume `battalion-manager-state` at `/state`.

## Commands

| Command | What it does |
|---|---|
| `serve [--state DIR] [--config FILE] [--admin-key LINE] [--admin-name NAME] [--new-pair-code] [--listen IP:PORT] [--docker PATH \| --no-docker] [--takeover]` | Opens `/state` (makes `manager.json` and its `instanceId` once), takes `/state/serve.lock` (a second manager on the same volume exits 3), pins the admin from `--admin-key` or prints a one-time pairing code (design 4.2), and serves the API on `127.0.0.1:18995` (see "Where it listens"). |
| `serve ... [--name CONTAINER] [--takeover-tx TX]` | `--name`: the manager's own container (default `battalion-cloud-manager`). `--takeover-tx`: set only by the self-update on the new container (see "Self-update"). |
| `watchdog --tx TX [--state DIR] [--name CONTAINER]` | Started by the old manager from its own image during a self-update; rolls back if the new manager does not commit in time. |
| `check-state [--state DIR]` | Read only: instanceId, sha256 of `devices.json`, the audit chain check, the takeover record. Exit 1 if the chain is broken. |
| `recover --new-pair-code [--state DIR]` | Host shell only: clears the device set and prints a fresh pairing code. Restart the manager afterwards. |
| `hello [--addr IP:PORT] [--timeout-ms N]` | `GET /v1/hello`; prints the answer, exit 0 on 200. The image's health check. |
| `helper snapshot --out DIR --volume NAME=DIR... [--meta JSON] [--level N]` | One `NAME.tar.zst` per volume and a `manifest.json` (`--meta` plus each file's sha256 and size). |
| `helper restore --from DIR --volume NAME=DIR...` | Checks every archive against `manifest.json` first, then replaces each volume's contents. Keeps ownership and modes. |
| `helper write-secret --dir DIR --name NAME [--max-secret-bytes N]` | Stdin to `DIR/NAME`, mode 0400, atomically. |

## API

- `GET /v1/hello`: version, `instanceId`, pairing state, device-set version. No proof needed. Nothing secret.
- `POST /v1/cmd`: a `CommandRequest` (`battalion-services-api`), answered with a `CommandResult` and the refusal's own
  HTTP status.

`pair` and `session` go to `DeviceSigned` (CM-B3, `battalion-services-auth`), which also authorizes every other op.
After authorization `status` answers runtime info and this manager's containers. The engine ops arrive with the engine
crate (CM-A2 and on); until then an authorized engine op answers `unknown-op`.

## `--config FILE` (contract with WebServices)

JSON, mode 0600 (a file readable by group or others is refused), camelCase, unknown keys ignored:
`{schema: 1, adminKey, adminName, apiUrl, serverId, bootstrapToken, controlPublicKey}`.

- `--admin-key` / `--admin-name` override the file.
- `bootstrapToken` comes only from the file, never a flag (`/proc/<pid>/cmdline` is readable). It is held in memory
  only, never logged or written, and wiped when dropped.
- `apiUrl` and `serverId` are kept in `manager.json` `settings.dialHome`. Phase B only parses and keeps them; the
  dial-home that spends the token is phase D.
- `controlPublicKey` (optional in phase B): the WebServices control key, a minisign public line (a malformed one
  refuses the config). Pinned in `manager.json` `settings.controlPublicKey` at first start; a later config with another
  key is refused (logged, the pinned key kept) unless the host shell restarts with `serve --new-control-key`.

## Where it listens

Loopback only: `--listen` defaults to `127.0.0.1:<port setting>` (18995) and any non-loopback address is refused before a
socket opens. The container runs with `--network host`, so its loopback is the server's; no port is published, and no
container on any Docker network can reach the API. The only way in is the SSH tunnel's `direct-tcpip` channel.

## Self-update (`manager.update`, slice C5, design section 7.6)

`manager.update` is signed by a device; its args are `{manifest, minisig}`: a `service.json` with
`id: battalion-cloud-manager` and a digest-pinned image, minisign-signed by the key in `settings.managerReleaseKey`.
The device signs `planSha256 = sha256(manifest text)`. No release key pinned: every update is refused.

With `--network host` there is no published port to move: the port moves with `/state/serve.lock`, and only its
holder binds `127.0.0.1:18995`. The handover is a state machine in `/state/takeover.json`, each transition taken under
`/state/takeover.lock` and journaled in `/state/takeover.jsonl` (`src/takeover.rs` has the diagram):

1. old (serving): `prepared`; starts `<name>-watchdog` from its own image, then `<name>-next` (a clone of its own
   container: same mounts, network, labels and user env; new image; `serve ... --takeover-tx TX`; restart `no`).
2. old answers the request, leaves its accept loop: `releasing` (its restart policy off, renamed `<name>-prev`),
   `released`, closes the listener, drops the lock, exits 0.
3. next waits for `released`, takes the lock and the port, checks the state and the runtime, renames itself `<name>`,
   takes the old restart policy, `committed`, removes the watchdog and `-prev`, audits `done`.
4. watchdog: past `limits.takeoverWindowMs`, or old died while releasing, or next died before committing:
   `rolling-back`, removes next, gives `-prev` its name and restart policy back and starts it, `rolled-back`. The old
   manager audits `manager-rolled-back`. An old manager that restarts before releasing settles the record itself
   (`aborted`).

The Docker calls go through `src/selfdocker.rs`, which touches only the four names `<name>`, `-next`, `-prev`,
`-watchdog`. `scripts/cloud-manager-takeover-crash-test.sh` kills each side at each step on Docker Desktop
(`bos-test-c5-*` objects, crash-points build) and checks that exactly one healthy manager is left with `/state` intact.

## Settings (`/state/manager.json` `settings`)

| Key | Default | |
|---|---|---|
| `port` | 18995 | `--listen` wins |
| `limits.maxBodyBytes` | 1048576 | largest `POST /v1/cmd` body |
| `limits.takeoverWaitMs` | 60000 | how long `serve --takeover` waits for the serving lock |
| `limits.pollMs` | 250 | how often the accept loop checks for SIGTERM; the takeover's poll |
| `limits.takeoverWindowMs` | 60000 | how long a new manager has to commit before the watchdog rolls back |
| `limits.takeoverLockMs` | 30000 | how long a takeover transition waits for `takeover.lock` |
| `managerReleaseKey` | none | minisign public key of manager releases; none: `manager.update` is refused |

## Image

```sh
docker build -f crates/bos-cloud-manager/Dockerfile -t <tag> .     # from the repository root
```

A static musl binary (built on Alpine) in `gcr.io/distroless/static-debian12`. Local only: nothing pushes it (the image
pipeline is phase C). In production the container runs with `--network host`, so its loopback is the host's and the
only way in is the SSH tunnel's `direct-tcpip` channel; no port is published:

```sh
docker run -d --name battalion-cloud-manager --network host --restart unless-stopped \
  -v battalion-manager-state:/state \
  -v /var/run/docker.sock:/var/run/docker.sock \
  -v /etc/battalion/manager.json:/config/manager.json:ro \
  <tag> serve --config /config/manager.json
```

`--config` is optional (a manual install runs plain `serve`, which logs a pairing code).

`scripts/cloud-manager-image-proof.sh` builds the image and checks it on Docker's Linux engine with `bos-test-b2-*`
objects only, then removes them.
