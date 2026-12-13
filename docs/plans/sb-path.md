# SB-PATH: the shortest route to managing superiorsoftllc.tech from BattalionOS

Ticket SB-PATH-0 (Infantry ticket b1b47999), 2026-12-13. Read-only audit, no code changed. The code wins where this page and
the code disagree.

## 1. The goal and the site as it is

Owner order: "the main goal right now is getting it to a place where I can start managing my existing site with BOS ...
efficiency always comes first."

The site: one DigitalOcean droplet (Docker) running `caddy-demo` (edge, TLS), `superiorsoft-site-static` (file server on
127.0.0.1:8791), the Rust API (127.0.0.1:8793) and Postgres. The Kotlin API container is stopped and stays stopped. Deploys
are manual today (build `dist`, back up `site` to `site.bak-*`, tar over ssh). Nightly DB dumps go to
`/var/backups/superiorsoft`. The pains: manual deploys, no log view, no CI, git on one PC only.

"Managing" here means: see container status, read logs, restart behind a confirm, deploy the static site (backup + tar),
see the DB backups, open the site and the API. Every write stays behind the owner's gates (no restarts, deploys or Caddyfile
edits without the owner's go).

## 2. What exists today (evidence)

| Piece | Where | What it does today | Fit for this site |
|---|---|---|---|
| `battalion-ssh` | BattalionOS `crates/battalion-ssh` (also vendored in the Services repo) | In-process SSH client: key / certificate / one-time password login, TOFU `known_hosts`, `exec`, `exec_with_stdin`, `exec_streamed`, `direct-tcpip`, HTTP over a channel. No `ssh.exe`, no `~/.ssh`. | The transport. Works. |
| `ssh.*` OS capability | `crates/battalion-desktop/src/ssh_caps.rs` (SVC-APP-2, OS-CAPS-2, bos.ssh 1.1) | Any app with permission `ssh`: `ssh.key`, `ssh.exec`, `ssh.upload`, `ssh.download` (streamed, atomic rename), `ssh.tunnel_open`. Keys live in the OS keystore. | Enough to read status/logs and to move a tarball, with nothing installed on the droplet. |
| Services: Add server | `battalionos-services` `crates/battalion-services-remote/src/add.rs`, `apps/services/src/ui/AddServer.tsx` | 4 steps: probe (host key) -> trust (pin key, log in with the vault's device key, checks: OS, arch, memory, disk, `docker version`, Docker access, forwarding) -> **install the manager** (`docker run -d --name battalion-cloud-manager --restart unless-stopped --network host -v /var/run/docker.sock:...`) -> pair. The target is saved in `targets.json` only after install or pair. | Steps 1-2 work as is. Step 3 puts a root-equivalent container on the production droplet (owner gate). |
| Services: Logs, Backups, Overview panels | `apps/services/src/ui/panels/*.tsx`, engine `remote.rs` `logs`/`list` | Logs, status and backups of services the manager installed itself. | Not for containers Services did not install. |
| Adopt existing containers | `crates/battalion-services/src/adopt.rs` (B5); `apps/services/src/ui/Adopt.tsx` | Library: list unmanaged containers, adopt in `watch` or `manage` mode, then `status`, `logs`, `act` (start/stop/restart) by recorded id only; "a container that is not adopted is never touched". It takes any `&dyn ContainerRuntime`. UI exists and already passes a `target`. | **Not wired**: on This PC the engine only lists adoptable containers read-only (`services-engine/src/local.rs:470` "adopting them is a later slice"); on a server `adopt` answers `not_available` (`services-engine/src/remote.rs` `wire_args`) and the manager answers `UnknownOp` (`bos-cloud-manager/src/manager.rs:422`). |
| Services on Linux | `apps/services/app.json` `process`, `scripts/package.mjs` | The engine ships for `windows-x86_64` only (page for Android). | No Services on a Linux BOS server yet (matters for B). |
| `bos-server` | BattalionOS `crates/battalion-server` (WEB-0..WEB-10, SRV-WORKER-1) | The browser version of the OS, runs app process parts on Linux. WEB-11 (648a8f7d, deploy to the droplet) is **backlog, parked** on the owner's host/key/DNS. | Exists; never deployed to the droplet. |
| Pairing a headless OS | PAIR-0 design `docs/pairing.md` on branch `ticket/b0949977-...` (per the ticket brief; that branch is not in the local BattalionOS clone) | Design only, not built. | Needed by B. |
| Infantry `Infantry_Sites` | agenthq-standalone `plugins/official/Infantry_Sites` | Infantry AI (not BOS): lists Infantry AI Hosting customer servers from the account API; agent tools `infantry_sites_ssh_exec/upload` with short-lived certificates. | Not this droplet (it is not a hosting-plan server) and not BOS. No reuse. |
| StarBaseCMS | `superiorsoft-webservices` `docker/starbase/manifest.json` | A separate Services service. | Not what runs this site. |

Static-site deploy, a server folder view (the DB dumps), and site/API links: **nothing exists** in BOS or Services.

## 3. The options

### (A) The desktop BOS manages the droplet remotely, as it is

| Need | Works today | Small fix | Missing |
|---|---|---|---|
| Reach the droplet over SSH, pinned host key | `battalion-ssh`, Services probe + trust | Save the target after trust without a manager ("SSH only") | |
| Login key on the droplet | Services shows its device public key line at probe | | The owner appends that line to `authorized_keys` once (no key leaves the PC) |
| Container status | | | A `ContainerRuntime` over SSH (docker CLI argv: `docker ps -a --format json`, `docker inspect`) |
| Logs (the "no log view" pain) | Logs panel UI | Route it to the SSH runtime | `docker logs --tail N --timestamps <id>` over exec |
| Restart behind a confirm | `adopt.rs` `act`, PlanSheet confirm UI | Wire adopt (`watch`) for an SSH-only target | |
| Deploy the static site (backup + tar) | `exec_with_stdin` / `exec_streamed`, `ssh.upload` | | A generic "folder deploy" on a target: local folder -> staging dir -> `cp -a` backup -> swap; paths are data |
| DB backup view | `exec`, `ssh.download` | | A read-only "server folders" view (name, size, time; download) |
| Open site / API | | Links on the target record (data) | |
| Install on the droplet | **nothing** | | |

Cost: about 3 S/M tickets in the Services repo, all on seams that exist (`ContainerRuntime`, adopt, panels, targets).

### (B) Install BOS natively on the droplet and pair it

| Need | Works today | Small fix | Missing |
|---|---|---|---|
| OS on Linux | `bos-server` runs on Linux (WEB series) | | WEB-11 deploy to the droplet (parked); a native install path (not the test container) |
| Desktop <-> server link | | | PAIR-0 (design only) |
| Container status / logs / restart | | | Services' engine built for Linux, **and** adopt wired (the same gap as A) |
| Deploy, backups view, links | | | The same gaps as A |
| Droplet resources | | | The OS process beside Postgres (`max_connections 15`) on a small droplet: telemetry first |

B carries every gap of A plus WEB-11, PAIR-0 and a Linux Services build, and adds a new long-running process on the
production box. It is the direction for servers in general, not the shortest route for this site.

### Trade-off recorded

- A puts nothing on the droplet and changes nothing there; each action is one SSH command the person confirms. Its limit:
  the desktop must be on to manage, and there is no agent on the box to watch it while the PC is off.
- A with the Services manager (step 3 as built) would give the full Cloud Manager, but installs a root-equivalent container
  (`docker.sock`, host network, `restart unless-stopped`) on production, and still cannot adopt the existing containers.
- B gives a server that manages itself and fits "each OS keeps its own apps", at the price of three unbuilt pieces.

## 4. Recommendation

**A, as an "SSH-only server" in Services.** Services stays the OS's container engine; the new piece is one generic seam,
a `ContainerRuntime` that speaks the docker CLI over `battalion-ssh`, so the existing adopt library, Logs panel and
PlanSheet confirm work on a server with no manager. Nothing in it names this site: the host, deploy folders, watched paths
and links are data on the target record. B stays the later path (WEB-11 + PAIR-0) and reuses all of it.

Expensive to reverse (say so before doing them):
- Putting a BOS key in the droplet's `authorized_keys` as root: it is root on production. Removing it is easy; what it did is not.
- Installing the Services manager on the droplet (not recommended now): a root-equivalent container that restarts itself.
- A deploy that swaps the live `site` folder: reversible only through the backup it makes, so the deploy must make one first,
  every time, and refuse to swap if the backup failed.

## 5. The shortest ordered ticket list

All in `battalionos-services` (repo `SuperiorSoft-LLC/battalionos-services`) unless named. Every write is behind a confirm;
the droplet is touched only in SB-PATH-5, on the owner's go.

| # | Ticket | Goal | Size | Files |
|---|---|---|---|---|
| 1 | SB-PATH-1 SSH-only server + SSH runtime | Add server can finish after Trust with "Manage over SSH, install nothing": save `SavedTarget` with no manager. A `SshDockerRuntime` implements `ContainerRuntime` (list, inspect, logs, start, stop) with fixed docker argv over `battalion-ssh` exec (output bounded by settings). Overview lists the containers read-only; the Logs panel shows `docker logs --tail`. Tests against the existing sshd test container (`crates/battalion-ssh/tests/sshd_container.rs`, `scripts/test-server/`). | M | `crates/battalion-services-remote/src/{add.rs,targets.rs,lib.rs}`, new `crates/battalion-services-remote/src/ssh_runtime.rs`, `crates/services-engine/src/remote.rs`, `apps/services/src/ui/{AddServer.tsx,Lists.tsx,panels/Logs.tsx}` |
| 2 | SB-PATH-2 Adopt on an SSH-only server | Wire `adopt.rs` (`adoptable_list`, `apply_adopt` watch, `status`, `logs`, `act`) through `SshDockerRuntime` for that target; adoption records kept in the PC's engine state. Restart/stop/start go through the existing PlanSheet confirm. `manage` stays refused (watch only). | S | `crates/services-engine/src/remote.rs` (`wire_args`), `crates/battalion-services/src/adopt.rs` (no behaviour change), `apps/services/src/ui/Adopt.tsx` |
| 3 | SB-PATH-3 Folder deploy with backup | A target's `deploys` (data: name, local folder, remote folder, `keepBackups`): plan shows file count and size; apply streams a tar to `<remote>.bos-new`, copies the live folder to `<remote>.bak-<ts>`, swaps, keeps N backups; "Roll back" swaps a backup in. Refuses to swap if the backup step failed. | M | new `crates/battalion-services-remote/src/deploy.rs`, `crates/services-engine/src/remote.rs`, new `apps/services/src/ui/panels/Deploys.tsx` |
| 4 | SB-PATH-4 Server folders and links | A target's `watchPaths` (data, e.g. the DB dump folder): read-only list (name, size, time) and download; a target's `links` (site, API health) open in the browser. | S | `crates/battalion-services-remote/src/{targets.rs,lib.rs}`, new `apps/services/src/ui/panels/ServerFiles.tsx` |
| 5 | SB-PATH-5 Live check on the droplet (OWNER GATE) | Owner appends the Services key line; add the droplet SSH-only; check status, logs, backups view, links, read-only. First deploy and any restart only on the owner's go. | S | none (QA) |

1-2 give status, logs and a guarded restart (the "no log view" pain gone); 3 replaces the manual deploy; 4 the backups view.
Not on this list (other owners or gates): the `/account/servers/<id>` 404 (site repo / Caddyfile, owner gate), CI and a git
remote for the site repo, anything in the Rust API (WebServices PM 2f9c7e87).

## 6. Owner questions (each with the default taken if no answer)

1. **Which login on the droplet?** Default: root, key only, with the Services device key line appended to
   `/root/.ssh/authorized_keys` by the owner. (Alternative: a `bos` user in the `docker` group; it is root-equivalent anyway
   through Docker, and the deploy folder is root-owned today.)
2. **Install the Services manager container on the droplet?** Default: no. SSH-only until B.
3. **Where does the deploy live?** Default: a Services panel on the target (`deploys` data). (Alternative: a separate small
   app on the `ssh.*` capability.)
4. **Restarts from BOS at all?** Default: offered, behind the confirm, and only on containers the owner adopted in `watch`
   mode; the Rust API container is not adopted until the WebServices PM agrees.
5. **Which build of the site gets deployed?** Default: the folder the owner picks (`dist` of the local site repo); BOS does
   not build the site.
