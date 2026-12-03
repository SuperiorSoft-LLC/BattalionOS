# CLOUD-MANAGER A12: measuring the Small tier (1 GB)

Slice A12 of `CLOUD-MANAGER.md`. Date: 2026-12-02. Host: Docker Desktop (WSL2 VM, 16 GB, cgroup v2).

## What was run
Four containers on one network, each with a hard memory limit (`--memory` = `--memory-swap`, so no swap use inside the test):

| Container | Image | Limit |
|---|---|---|
| caddy | `caddy:2-alpine`, reverse proxy to starbase | 64 MB |
| postgres | `postgres:16-alpine`, `shared_buffers=64MB`, `max_connections=20`, `work_mem=2MB`, `maintenance_work_mem=32MB` | 256 MB |
| starbase (STAND-IN) | Node 22 slim, plain `http` + `pg` CRUD API (`scripts/a12/standin-server.js`) | 384 MB |
| manager (placeholder) | Node 22 slim holding a 40 MB buffer, touched every second | 96 MB |

**StarbaseCMS is a stand-in, not the real thing.** No StarbaseCMS repo or Dockerfile exists on this machine. The nearest local CMS
(`superior-cms`, Payload 3 on Next.js) uses MongoDB and has no standalone build, so it could not run against Postgres. The stand-in
is far lighter than a real CMS, so its number is a lower bound. **Re-measure with the real image once C-phase publishes it.**

Load: `scripts/a12/load.js`, 15 concurrent workers for 60 s through caddy. Each loop does create, list (50 rows), update and delete
with 2 KB bodies. Result: 27,048 requests, 0 errors, about 451 req/s. No container was OOM-killed (`memory.events oom_kill 0`).

## Numbers (peak memory)
Two readings: `docker stats` sampled every second (working set, page cache excluded) and the cgroup `memory.peak` (includes page cache).

| Container | Idle | Peak, docker stats | Peak, cgroup | Limit | Headroom vs cgroup peak |
|---|---|---|---|---|---|
| caddy | 11 MB | 21 MB | 24 MB | 64 MB | 2.7x |
| postgres | 48 MB | 62 MB | 117 MB | 256 MB | 2.2x |
| starbase (stand-in) | 10 MB | 18 MB | 20 MB | 384 MB | n/a (stand-in) |
| manager (placeholder) | 48 MB | 48 MB | 51 MB | 96 MB | 1.9x |
| **Sum** | 117 MB | 149 MB | 212 MB | 800 MB | |

Postgres cgroup peak is higher because it counts file cache from the data directory; the kernel reclaims that under pressure.

## Does 1 GB fit?
Yes, on paper. The limits add to 800 MB, leaving about 220 MB for the kernel, `dockerd`, `containerd`, sshd and cloud-init on a 1 GB
droplet. Those typically use 120 to 180 MB, so the margin is thin but positive. That figure was not measured here (Docker Desktop's
VM is not a droplet). The real risk is the real Starbase: a Next.js/Payload process commonly runs 250 to 400 MB under load, which
would use the whole 384 MB limit.

**Swap:** add a 1 GB swap file (`vm.swappiness=10`) as a safety net, not as working memory. Nothing in this test touched swap. Without
swap, one memory spike in starbase would take the droplet's OOM killer to a random process.

## Recommended limits (Small, 1 GB)
| Container | `memoryMb` (limit) | `memoryMinMb` (planner fit check) | Note |
|---|---|---|---|
| caddy | 64 | 32 | Peak 24 MB; 64 keeps 2.7x |
| postgres | 256 | 128 | As in the design; keep `shared_buffers=64MB`, `max_connections=20` |
| starbase | 384 | 192 | Design value; unproven, re-measure with the real image |
| manager | 96 | 48 | Placeholder peaks at 51 MB; the real manager must stay under about 80 MB |
| reserve for OS and Docker | about 220 | | Keep at least 200 MB free |

Set `--memory-swap` equal to `--memory` for each container, so only the host's swap file absorbs a spike, never one container.

## Not tested
Real StarbaseCMS; a real droplet (kernel, dockerd and OS overhead); the real manager; Postgres with a large dataset (the test
table stayed small); image pull and update spikes (the update strategy `recreate` briefly runs two starbase copies; plan for it).

## Cleanup
All `bos-test-a12-*` containers, the network and the two built images were removed. Volumes were not touched.

## Real Starbase (A12b, 2026-12-03)
Image `local-test/starbase:c6b` (sha256:d5fe0cf9..., amd64, 3.4 MB on disk; a static Rust binary, no shell). It is real: it started
against a throwaway postgres 16, `/healthz` returned `{"ok":true}` and `/readyz` returned `{"ready":true}`. The earlier 14.8 MB vs 3.6 MB
doubt is a size difference in how the two were counted, not a broken image.

**Load** (`scripts/a12b/`, run with `run.sh`): signup, then per loop create (POST), list (`?limit=50`), update (PATCH) and delete against
`/api/v1/c/posts` through caddy, 2 KB bodies. Config is `scripts/a12b/config` (a `posts` collection, a `members` auth collection with
signup, and `roles.json` giving role `user` the `posts.*` permissions). Creates and updates need an `Idempotency-Key` header. Same limits
as A12 for caddy 64, postgres 256 and manager 96 MB; `SUPERIORSOFT_DATABASE_POOL=5`.

| Run | Starbase limit | Load | Requests | Errors | Req/s |
|---|---|---|---|---|---|
| A | 384 MB | 15 workers, 60 s | 32,244 | 0 | 537 |
| B | 64 MB | 60 workers, 90 s | 35,520 | 0 | 395 |

Peak memory (cgroup `memory.peak` / docker stats working set, MB):

| Container | Idle | Run A cgroup | Run B cgroup | Run B stats | Limit |
|---|---|---|---|---|---|
| caddy | 11 | 23 | 30 | 29 | 64 |
| postgres | 30 | 108 | 113 | 47 | 256 |
| starbase (real) | 1.6 | 6 | 9 | 7.5 | 384 (run B: 64) |
| manager placeholder | 47 | 48 | 48 | 48 | 96 |

No container was OOM-killed or restarted in either run (`oom_kill 0`). Run B held 60 workers with Starbase capped at 64 MB, peak 9 MB.
The cgroup peaks for caddy and postgres include reclaimable page cache. The earlier stand-in peaked at 20 MB, so the real Starbase is
lighter than the stand-in.

**Not measured:** CPU (not sampled), a large dataset (the load deletes what it creates), collections with relations, hooks or uploads,
and Starbase on a real droplet.

### Recommended limits (Small, 1 GB)
| Container | `memoryMb` | `memoryMinMb` | Note |
|---|---|---|---|
| caddy | 64 | 32 | Holds: 30 MB peak, 2x headroom |
| postgres | 256 | 128 | Holds: 113 MB peak |
| starbase | **128** (was 384) | 48 | 9 MB peak at 60 workers; 128 keeps about 14x headroom for larger collections and uploads |
| manager | 96 | 48 | Holds (placeholder) |

Limits sum to 544 MB, leaving about 480 MB for the OS and Docker, so **1 GB fits comfortably**. The existing limits all hold; only
Starbase's can drop. Keep the 1 GB swap file as a safety net. Re-measure once a realistic dataset and uploads exist.
