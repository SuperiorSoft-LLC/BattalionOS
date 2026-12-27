# BattalionOS on a fresh Linux server (SERVER-SETUP-1)

One command puts BattalionOS on a fresh Debian 12+ or Ubuntu 24.04+ x86_64 server with systemd. The script is
`packaging/server/install.sh`; this page is the same steps in words, how to undo them, and what is still a gap. For the person who does it
once, without the reasons: [server-checklist.md](server-checklist.md).

## What you need

- A server used for this alone: Debian 12+ or Ubuntu 24.04+, x86_64, systemd, a public IPv4 address. 2 GB of memory for two sites (1 GB runs one
  small site), 20 GB of disk. The installer refuses under 3 GB free (300 MB with `--no-docker`) and says so when memory is tight.
- You, signed in as `root` (SSH or the provider's console). As another user, put `sudo` before `sh`.
- Ports 80 and 443 open in the provider's firewall.
- For the server's own https address: a name such as `os.example.com` whose A record already points at the server.
- The OS bundle `bos-server-<version>-linux-x86_64.tar.gz` at an `https://` address, and its SHA-256 (`packaging/server/make-bundle.sh` makes
  both). A file copied to the server works too.
- `curl` on the server. Cloud images have it; a bare Debian may not: `apt-get install -y curl` first.

## Install

```sh
curl -fsSL <address of install.sh> | sh -s -- --bundle https://<where>/bos-server-<version>-linux-x86_64.tar.gz --sha256 <hex> --domain os.example.com
```

**It looks before it changes anything** (SERVER-READY-1): the system, root, free disk, memory, who holds ports 80 and 443, and where the domain
points. What is not ready is said in one sentence with what to do, and nothing has been changed. Paste the same line again at any time: it goes
on from where it was, and an **older** bundle never replaces a newer BattalionOS (the installed one is kept, because older programs refuse newer
data).

Then, each step skipped when already done:

1. **Docker Engine** from Docker's own apt repository (`download.docker.com`, its signing key in `/etc/apt/keyrings/docker.asc`), when `docker` is
   missing. A new server that is still installing its own updates is waited for.
2. **The `bos` system user** (no login shell, home `/var/lib/bos`), in the `docker` group: the Services app runs sites as it.
3. **The OS** under `/opt/bos/<version>` (`bin/bos-server`, `ui/`, `bundled/`), `/opt/bos/current` pointing at it. A bundle whose SHA-256 differs
   from `--sha256` is refused, and so is one whose `bos-server` does not run on this system.
4. **The owner's account.** A random password is made on the server, kept in `/etc/bos/owner-password` (owner `bos`, mode 0600), never printed and
   never sent anywhere. The sign-in name is `--owner` (default `owner`), in `/etc/bos/bos.env`. So the server never shows a "create your account"
   page that a stranger could reach first.
5. **The service** `bos-server` (systemd, `Restart=on-failure`, `NoNewPrivileges`, `ProtectSystem=full`, `ProtectHome`, its home the only writable
   place). It never listens on the network itself.
6. **The https address** (`--domain`, below). "Installed" means `https://os.example.com` answers: no certificate within 90 seconds is said with
   the certificate authority's own reason, most often a closed port 80 or 443.
7. **What next**: the address, where the password is, and a **pairing link** (valid 10 minutes, once; the same line again makes a new one).

Without `--domain` the server answers only itself, on `127.0.0.1:8080`. You then sign in and pair through an SSH tunnel
(`ssh -L 8080:127.0.0.1:8080 root@<server>`, in a window that stays open). **The pairing works only while that window is open**, so this is for
trying it out; add `--domain` later with the same line.

Options: `--owner <name>`, `--email <address>` (for the certificate authority), `--no-dns-check` (a name that points here in a way the server
cannot see), `--listen <addr:port>` (other than loopback is plain http on the network: put HTTPS in front first), `--public-url https://...`
(when HTTPS is already in front, instead of `--domain`), `--no-docker` / `--docker`, `--no-pair`, `--help`. No secret is in the script or on its
command line.

## From your desktop (SERVER-KIT-1)

Settings > Paired computers > **Add a server**, at the desktop itself. Nothing is typed on the server and nothing of BattalionOS has to be
published. You need a new server as above, its address, and a name that already points to it.

1. Give the address, the user (root, or one that may use `sudo` without a password) and the name. Choose how to sign in: this computer's own key
   (kept in your keystore; the sheet shows the line that allows it on the server), your SSH agent, or a password, used once and not kept. Your
   SSH key files are never read.
2. Compare the server's identity with the one your provider's console shows, and confirm it. Nothing is sent before that.
3. The desktop gets the server kit, checks its signature, sends it, has it checked again on the server, and runs `install.sh` there. Then it pairs.
   Then use "Set up for sites" on the server's row.

Closing Settings does not stop it. A lost connection during the installation is picked up again (`serverSetup.reconnectMs`, 5 minutes); the
installer works on without it. If something stops, the sheet says what and what to do; starting again goes on from where it was. Until the
installer runs, Cancel leaves nothing on the server. If only the pairing failed, "Pair again" tries it alone.

The server itself still needs the internet for Docker, the image `caddy:2-alpine` and the certificate. A server without a name (an IP address
only) is not set up this way yet.

**By hand**: "Save the kit as a file…" writes the kit and shows one line for the server. The line checks the SHA-256 before anything is unpacked,
and prints a pairing link at the end for "Add a computer".

Settings (`os.json` `serverSetup`): `connectMs`, `commandMs`, `sendMs`, `installMs`, `reconnectMs`, `pollMs`, `maxLines`, `kitDir` (a folder with a
kit and its `kit.json`; default `server-kit` beside the program), `acmeDirectory` and `acmeRoot` (another certificate authority).

## Then

1. **The server's keystore.** Open `https://os.example.com`, sign in (**Person**: `owner`), **Settings > Keystore > Create passphrase**. Services
   keeps each site's keys there.
2. **Pair.** On your desktop: **Settings > Paired computers > Add a computer**, paste the link, **Next**, **Pair**. Your desktop needs a keystore
   of its own first (Settings > Keystore); it says so when there is none.
3. **Set up for sites** on the server's row: **Set up** sends Services from your desktop's catalogs (the server's own are the fallback), then
   **Allow** lets this desktop manage the server's sites and serve them to the internet. The list shows Services, sites allowed, Docker, ports
   80/443, the keystore, and the public address your domains must point at (SERVER-READY-1: the server says it itself, also when it was paired by
   name).
4. **Services** on your desktop, pick the server, **New site** with your domain. Once its DNS points at the server, the certificate is made and
   the site is live at `https://<your domain>`. The first time, a catalog signed by a key you have not trusted asks you to check the signer.

## A server runs alone: what a locked keystore stops

The keystore is locked after every restart and update, and locks itself when not used (30 minutes, at most a day: Settings > Keystore > Lock
after). Only a person with the passphrase opens it, on the server's desktop.

| | While locked |
|---|---|
| Sites, their databases and web server, also after a reboot | go on |
| The https address, certificates | go on (Caddy renews them from its own volume, without the keystore) |
| Pairing, restarting a site by hand | work |
| Scheduled backups, copies of them on your computer | go on |
| Renewing a site's CMS key (made for 90 days) | goes on |
| **Editing a site's content, adding a site, restoring a backup** | **refused** until unlocked |

Backups and key renewals go on since SERVER-UNATTENDED-1 (Services), **once the keystore was unlocked with that version**: after the first
update to it, unlock the server once. Until then they stop while it is locked, as before.

Backups are encrypted for the server's keystore. **If its passphrase is lost, the server's own backups are lost with it**: keep the passphrase safe and
keep copies on your computer (Services > the site > Backups > Copies), which open without the server. Somebody with root on the server reads the
running sites' data and the passwords in their containers' settings, as before; what this adds is in Services' `docs/engine-api.md`,
"A computer nobody opens".

Your desktop says when a server's keystore is locked: a notice, and a line on the server's row in Settings > Paired computers. So does the
server's own desktop.

## The `bos` user and Docker: root in practice

By default the installer puts the server's user, `bos`, in the `docker` group, because Services starts the sites' containers as that
user. **Whoever can talk to Docker can become root on the machine** (a container may mount the whole disk). So treat `bos` as root: a
break-in to BattalionOS, or to an app running in it, is a break-in to the whole server. The systemd limits on the service do not change
that. Use a server for this alone, with nothing on it that must stay safe from BattalionOS.

With `--no-docker` the installer does not install Docker **and keeps `bos` out of the `docker` group**, also on a server that already has Docker
(ticket aac5fac0; a `bos` that was in it is taken out). `bos` is then an ordinary user without a way to root from this setup, and the care the
root-run update step takes (it checks and copies what `bos` hands it) is a real border. The price: Services cannot run sites on this server, and
`--domain` is refused. The choice is kept (`BOS_NO_DOCKER=1` in `/etc/bos/bos.env`), so a later line without the flag changes nothing;
`--docker` undoes it.

## The ACME directory (test CA, staging)

The edge gets its certificates from Let's Encrypt unless the server's Services is told otherwise (its `os.json` `services`, or
`os_services_settings_set` from the paired desktop): `edgeAcmeCa` = `letsencrypt-staging` (Let's Encrypt's staging, certificates no
browser trusts: a dry run) or an `https://` ACME directory (a test CA such as Pebble), and `edgeAcmeCaRoot` = the PEM root that
directory's own HTTPS is signed with. Services' docs/engine-api.md ("SERVER-SETUP-1").

## Updates from your desktop

Once paired, your desktop offers newer BattalionOS versions under Settings > Paired computers (docs/pairing.md section 14). The server
checks the signature itself, backs up its data, restarts, and goes back by itself when the new version does not work. Log:
`journalctl -u bos-update`. Turn it off on the server's desktop: Settings > Paired computers > Can update this computer. The
other way round nothing is on: the server cannot open, set up or update your desktop unless you turn that on there. A server
installed before this needs the installer run once more with the new bundle.

## Uninstall

The install line with other options:

```sh
curl -fsSL <address of install.sh> | sh -s -- --uninstall           # stops and removes the service and /opt/bos; keeps /var/lib/bos (your data) and /etc/bos
curl -fsSL <address of install.sh> | sh -s -- --uninstall --purge   # also deletes /var/lib/bos, /etc/bos, the bos user and the https address's certificates
```

**Your sites are not removed and keep running**: remove them in Services first if you do not want them. Afterwards the installer names their
containers: `docker rm -f <name>`, and `docker volume ls` for their data. Docker stays; to remove it:
`apt-get purge docker-ce docker-ce-cli containerd.io` and `rm /etc/apt/sources.list.d/docker.list /etc/apt/keyrings/docker.asc`.

## HTTPS for the OS itself (`--domain`, SERVER-SETUP-2)

Pairing needs the server at `https://` (or `http://` on loopback), and `bos-server` speaks plain http. A public certificate needs ports
80 and 443, which the sites' edge (Services' Caddy) owns once sites exist, and pairing must work **before** Services is installed
(Set up runs over the link). So the installer makes the address first and Services takes it over:

1. `sudo sh install.sh --bundle ... --domain os.example.com [--email you@example.com]` (the domain must already point at the server).
   The OS listens on Docker's bridge address (`172.17.0.1:8080`: this host and its containers, never the network), and a small Caddy
   container, `bos-front` (image `caddy:2-alpine`, not in Services' namespace; config `/etc/bos/front/Caddyfile`), holds 80/443 for
   `os.example.com -> the OS` with an automatic public certificate. `BOS_PUBLIC_URL` is `https://os.example.com`, so the pairing link
   works at once. The choice is recorded in `/etc/bos/bos.env` (a later run without `--domain` keeps it) and in `/var/lib/bos/front.json`.
   `--acme-ca <url>` and `--acme-ca-root <pem>` point the front at a test CA (Pebble) instead of Let's Encrypt.
2. **Set up for sites** installs Services with its edge. Services reads `front.json` once and sets `osRoute` (`{domain, upstream}`) and
   `osFront` (`bos-front`). The edge's Caddyfile always holds the `osRoute` (`apply_routes`), whatever the sites are. Right before the
   edge binds 80/443 Services stops `bos-front`; if the edge does not come up, or does not load the OS route, the edge is stopped and
   `bos-front` is started again; once the edge serves the OS route `bos-front` is removed. The edge issues its own certificate for the
   address (the front's certificate volume is not handed over; the edge asks the CA again).
3. Run the installer again at any time: it leaves 80/443 alone while another container (the edge) publishes them.

**Stopping or removing the sites' web server (Caddy) takes this address offline too** (NEXT-BASE-1, Services 0.5.4). Services does it only on the
server's own page, after a warning you confirm; from a paired computer it is refused, because it would cut the line it came in on. To get back in,
sign in to the server itself (SSH, or your provider's console) as root:

- after a **stop**: `docker start <container>`, with the name the warning shows (`docker ps -a` lists it: `bos-<8 characters>-caddy`);
- after a **remove**: run the installer again with the line you installed with. It starts `bos-front`, and the address answers again. Then install
  Caddy again in Services, or make a site: it takes the ports over as the first time.

Running the installer works after a stop too, but `bos-front` then holds the ports, and the stopped Caddy cannot start: remove it in Services
and install it again. An SSH tunnel to the OS's port is no way in: with `--domain` it takes sign-ins only at its own address.

**Who a visitor is (SEC-FRONT-ADDRESS).** Every visitor reaches the OS through `bos-front` or the edge, so the OS must know that container's
address to tell them apart; else a stranger's failed sign-ins with your user name lock you out too. Docker gives the container another
address when it is started again, and the edge takes over while the OS runs, so `bos-front-address.service` follows Docker's events and
keeps the exact address in `/run/bos-front/address` (root's; `BOS_TRUSTED_PROXIES_FILE` names it to the OS). While it is unknown nobody's
`X-Forwarded-For` is believed. Log: `journalctl -u bos-front-address`. A server installed before this needs the installer run once more with the
new bundle. With a proxy of your own (`--public-url`), put its exact address in os.json `web.trustedProxies` yourself, then restart
bos-server.
Not covered: IPv6. Docker relays an IPv6 visitor to an IPv4 container itself, so all of them arrive as Docker's gateway and share one
address. Leave out the AAAA record and no visitor comes that way.

Proven on an empty Debian 12 with systemd and two visitors at addresses of their own: the fault with the installer before this; with this
one, the front, another container taking over 443 while the OS runs (a stand-in for the edge, with its name and networks), forged headers,
a restart of Docker and of the server, uninstall.

The checklist's ports line reads "hold the OS's own https address" while the front holds them. A host firewall must let containers reach
the bridge address on the OS port (Docker's default does). Giving another `--domain` later, before there are sites,
moves the server to the new name: the old one stops answering, so pair again with the new link. Once the sites' edge holds the ports it keeps the
first address (Services reads `front.json` once; from the code, not tried).

## The server kit: one signed file (SERVER-KIT-1, SERVER-KIT-2)

A kit is the server package that also holds `install.sh` and the Linux packages of the apps in `packaging/server/kit-apps.json` (Armory, Files,
Services). It sets up a new server with nothing published: no address for the installer, no catalog for the apps. It is the same file, under the
same signature, as the one a paired server is updated with.

**For you** it is part of a BattalionOS update. It lies beside the update in the source your computer already reads, and is downloaded only when
you use "Add a server" (or save the kit, or update a paired server). The sheet shows its version and size first. Your computer checks its
signature and the SHA-256 the source names, and keeps one kit, the newest it used. If the source has no kit for its newest BattalionOS, the
sheet says so and "Next" stays off. A kit older than your computer's BattalionOS works and is said.

### Making one (once per version, after the OS release is built)

```sh
# 1. The apps' Linux packages in a new folder, with a list of their hashes. Armory and Files are pages only, the same on every platform: give
#    the windows-x86_64 packages the OS carries. Services has an engine: give its own linux-x86_64 package (battalionos-services).
node packaging/server/gather-kit-apps.mjs <apps> <armory .bosapp> <files .bosapp> <services linux .bosapp>
# 2. Everything else, from one pinned commit. Docker must run. The key's password is in BATTALION_UPDATER_KEY_PASSWORD, as for the OS release.
pwsh packaging/server/release-kit.ps1 -Version <v> -Commit <sha> -Apps <apps> -AppsSha256 <of apps.json> -OutDir <new folder> -KeyFile <OS key file>
# 3. Into a local source, after the OS of the same version is there.
node packaging/server/publish-kit.mjs <that folder> <local repo>
```

Step 2 refuses another commit, uncommitted changes, a package that is not the pinned one, a key this BattalionOS does not trust, and too little
memory or disk, all before the build. It builds the server program, signs the apps and the kit on this computer (no container sees the key or its
password), writes the feed entry with the SHA-256 and size, checks every signature again, and lets the new server program judge the kit
(`bos-server kit-check`). It publishes nothing. Step 3 checks the kit once more, adds its entry to the feed and removes the kits of older versions.
A published release takes the same entry from the folder's `latest.json`, with an `https://` url (`feed-entry.mjs ... --url`).

The server program carries the version of the release (`BOS_VERSION`), so a server made from a `-dev.N` kit takes the next `-dev` update.

The desktop checks the signature before it sends anything. On the server the SHA-256 that came over the checked SSH connection is compared, then
the kit's own `bos-server kit-check <kit> <kit.json>` checks the signature without rights, and only then does anything run as root. A new server
has nothing of ours that could check a signature, so the SHA-256 is what protects there.

### The apps on Linux

| App | Its Linux package | What differs on a server |
|---|---|---|
| Armory, Files | the desktop's own package, byte for byte | nothing in the app. What it can do is what `bos-server` offers a page: docs/web-version.md |
| Services | its own, with `libservices_engine.so` and the `bos-services` command | it needs Docker on the server, which the installer sets up (not with `--no-docker`) |

## Before this works with the real sources

Seen on 2026-12-15, read only; nothing was published. This is about **published** sources. With a local source on your own computer, "Add a
server" needs none of the first five rows: the kit holds all of it. Sites still need a catalog and its images (the last rows).

| Missing | Where it would go | Which key |
|---|---|---|
| `install.sh` at a fixed address | the public BattalionOS repository or a release asset | none; it should come with the install line and its SHA-256 |
| The server package `bos-server-<v>-linux-x86_64.tar.gz`. No workflow builds it: `os-server-image.yml` makes the container image only, which adds no feed key | a BattalionOS release, its SHA-256 in the install line | the OS key `6F8ADF0B3874237E` (CI secret `BOS_UPDATER_PRIVATE_KEY`): a server takes an update only from the key built into it |
| `linux-x86_64-server` in the OS feed. The feed has 0.2.21, Windows only | `latest.json` of the release, with `feed-entry.mjs ... --url` | the same |
| Services in the app catalog, and a Linux package of it. `battalionOS-apps/catalog.json` has no `services`, its release workflow packs `windows-x86_64` only, and its repository is private | `battalionOS-apps` and a release anyone can download | the OS publisher key, as the workflow has it |
| Armory and Files for `linux-x86_64`, to bundle | `packaging/server/bundled/` before `make-bundle.sh` | the OS key |
| The site catalog (StarbaseCMS, PostgreSQL, Caddy, Hosting, the backup helper) | an https address, built into Services as `BOS_SERVICES_DEFAULT_CATALOGS` | a catalog key of the owner. Services ships a **placeholder** for it, so until then every server asks to check the signer |
| The images that catalog names. `ghcr.io/superiorsoft-llc/...` answers 403 to an anonymous pull | ghcr.io, public (or sent from the desktop: ticket cf1b167e) | the owner's cosign key (`image-publish.sh --target ghcr --owner-key`) |
| Services reads an https catalog's manifests. It does not yet: "The manifests of a hosted catalog are read in a later version" | battalionos-services, ticket cf1b167e | - |

The owner decides: the catalog key and the cosign key, and where the catalog and the images live.

## Proven

SERVER-KIT-2 (Infantry ticket df741ec5), with a throwaway key that has a password and a scratch copy of a local source:

- `release-kit.ps1` from a pinned commit to a signed kit (25 MB): four signatures verified, `bos-server kit-check` passes, the password in no log.
- The kit's server program starts on `debian:bookworm-slim` and installs Armory 1.4.0-dev.1, Files 0.2.2 and Services 0.5.2 from the kit.
- `publish-kit.mjs` refused the kit while the source offered another version, and with another key; then published it and removed an older kit.
- "Add a server" (its own command, in a test on Windows) found it in the linked source with its size, downloaded nothing before it was used, and
  took it with signature and SHA-256 checked.

**Not proven** there: the OS key itself, setting up a server with this very kit (SERVER-KIT-1 proved that way with another), the desktop window,
and what each app does on a server beyond being installed.

SERVER-READY-1 (Infantry ticket 28f0567c), on empty `debian:12` and `ubuntu:24.04` with systemd, curl and an SSH server only, each with its own
Docker from the installer, on a network with a throwaway certificate authority (Pebble), feed, registry and keys; the desktop was a second
BattalionOS used through its real pages:

- Ubuntu, 1 GB of memory, `--domain`: install, sign-in, keystores, pairing, Set up for sites, New site, the site at its own name with an issued
  certificate, the OS's address handed from the front to the sites' edge, reboot, update from the desktop, the first line pasted again, uninstall,
  an older and a newer package on the kept data, purge.
- Debian, no domain: install twice, pairing and Set up through a real SSH tunnel.
- Refusals: not root, unknown option, name without DNS, name pointing elsewhere, port 80 taken, low disk, wrong checksum, missing package,
  download cut off, apt busy, no certificate.

Two things were not as on a real server: the site catalog was a folder on the server added on its own Services page (ticket cf1b167e), and the
desktop's program was built to trust the throwaway authority. **Not proven**: a real server, real DNS, Let's Encrypt, a Windows desktop as the
paired computer, two sites at once, a certificate renewal, a provider that maps the public address onto a private one.

SERVER-KIT-1 (Infantry ticket 5c67ff68), with `packaging/server/kit-proof.sh` on an empty `debian:12` (systemd, sshd, curl) with nothing of ours
reachable from it, a throwaway signing key and certificate authority; "the desktop" was its own command, `os_server_setup`, in a test on Linux:

- From an empty server to paired and online, signed in as a user with `sudo` by password: 82 seconds. Services, Files and Armory are there, the
  certificate is issued, and no transfer folder is left.
- All SSH sessions ended twice during the installation, the second time with no SSH for 20 seconds: the installer ran on, every line came once.
- The same kit on the restarted server that has it: paired again, same password and certificate.
- Refused with nothing installed: a signature over other bytes, a kit that is not the one the desktop checked, a user without passwordless
  `sudo`, a name without DNS.

- From there to a site (`packaging/server/kit-site-proof.sh`, Services from battalionos-services c7d052b): a BattalionOS went on with the pairing,
  "Set up for sites" ran with the sheet's own code, and New site sent 170 MB over the link in under 3 minutes. The server could reach the registry by no
  name and no address. A visitor got the site and its content at its own https name with a checked certificate, and the server's own address
  answered again after the hand-over of ports 80 and 443.

**Not proven**: the same by clicking in the Windows desktop window, and the sign-in with this computer's key or an SSH agent on a real server.

If "Set up for sites" breaks off (SETUP-GAP-1), the server's row on the desktop says so and its button reads **Finish setup**: it goes on from
wherever it stopped. Until then Services (0.5.4 and later) refuses the first site on that server, also from the server's own desktop, and
changes nothing: it would take ports 80 and 443 for the server itself only, and the server's own https address would go offline.
If that address stops answering after a change of the web server all the same, Services undoes the change. With an older Services neither
holds: press **Set up for sites** again before making a site.

Proven on an empty Debian 12 (`kit-site-proof.sh desk` with `HALF=1`, then `gap`, `finish`, `offline`, `site`; Services 1c646b7): broken off after the
permission, a site was refused and the server's address kept answering; the setup went on from there; with a certificate authority that did not
answer, the first site was undone after its wait and the server's address answered again with a checked certificate; then the same site was made.
During such an undo the address is down for the wait (2 minutes).

Older proof of the single steps: battalionos-services `scripts/setup1-proof.sh`.
