# bos-cloud-manager

The headless Cloud Manager (design `docs/plans/CLOUD-MANAGER.md`, sections 1.1, 3.2, 5 and slice B2). It runs as the
container `battalion-cloud-manager` on a server: the only holder of the host's Docker socket, with all its state in the
volume `battalion-manager-state` at `/state`.

## Commands

| Command | What it does |
|---|---|
| `serve [--state DIR] [--config FILE] [--admin-key LINE] [--admin-name NAME] [--new-pair-code] [--listen IP:PORT] [--docker PATH \| --no-docker] [--takeover]` | Opens `/state` (makes `manager.json` and its `instanceId` once), takes `/state/serve.lock` (a second manager on the same volume exits 3), pins the admin from `--admin-key` or prints a one-time pairing code (design 4.2), and serves the API on `127.0.0.1:18995` (see "Where it listens"). |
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

## Settings (`/state/manager.json` `settings`)

| Key | Default | |
|---|---|---|
| `port` | 18995 | `--listen` wins |
| `limits.maxBodyBytes` | 1048576 | largest `POST /v1/cmd` body |
| `limits.takeoverWaitMs` | 60000 | how long `serve --takeover` waits for the serving lock |
| `limits.pollMs` | 250 | how often the accept loop checks for SIGTERM |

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
