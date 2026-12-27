# Your own server for two sites: the checklist

One page, from an empty rented server to your site on the internet. Your computer sets the server up. Details:
[server-install.md](server-install.md).

> **What works today.** Your computer sets up the server with the *server kit*, a file of about 25 MB that comes with a BattalionOS update and is
> downloaded the first time you need it. "Add a server" shows its version; if there is none yet, it says so and "Next" stays off. The sites on
> the server also need a catalog and its images, which are not published yet: [server-install.md, "Before this works with the real sources"](server-install.md#before-this-works-with-the-real-sources).

## 1. Have ready

- [ ] **A rented server**, used for nothing else: **Debian 12** or **Ubuntu 24.04**, 64-bit Intel/AMD (x86_64, not ARM), with a public IPv4 address.
      **2 GB of memory** for two sites (1 GB is enough for one small site), **20 GB of disk**.
- [ ] **Its firewall** (on the page of the company you rent from): ports **22**, **80** and **443** open for everyone. Nothing else.
- [ ] **DNS**, at the company you bought the domains from: an **A record with the server's IPv4 address** for each name below. Delete AAAA
      records of these names. With Cloudflare: "DNS only", not proxied.
  - [ ] `os.<your domain>`: the server's own address, for you
  - [ ] the name of site 1 (and its `www`, if you want both)
  - [ ] the name of site 2 (and its `www`)
- [ ] **BattalionOS on your computer**, with a keystore: Settings > Keystore > Create passphrase.

## 2. On your computer: add the server

- [ ] Settings > Paired computers > **Add a server**. Give the server's address, the user (`root`), its name `os.<your domain>`, and how to sign
      in: the password your provider gave you (used once, not kept), or this computer's key (the sheet shows the line that allows it).
- [ ] **Next**. Compare the identity it shows with the one in your provider's console. The same? **It is the same: set it up**.

It takes a few minutes: your computer sends the kit, the server installs it, and the two are paired. You may close the window meanwhile. The server
looks first: if something is not ready (DNS, a port, the disk) it says what to do and has changed nothing. Fix that and add the server again; it
goes on from where it was.

**No "Add a server", or no kit?** Install the newest BattalionOS on your computer first. The other way, one line pasted on the server, is in
[server-install.md](server-install.md#install).

## 3. Click

- [ ] **On the server's desktop**: open `https://os.<your domain>` in a browser and sign in (Person: `owner`; the password is in the
      file `/etc/bos/owner-password` on the server, read it in the provider's console). Settings > Keystore > **Create
      passphrase**. Keep it safe: nobody can recover it.
- [ ] **On your computer**, Settings > Paired computers, on the server's row: **Set up for sites** > **Set up** > **Allow**. Every line of the list should have a tick.
- [ ] Open **Services**, pick the server, **New site**: name, domain, **Review plan**, **Allow and set up the site**. If it asks you to check the
      signer first, compare the fingerprint it shows with the published one.
- [ ] Open `https://<your site>`. The certificate takes up to a few minutes. Do the same for site 2.

## 4. Afterwards

- **The server's keystore locks itself** after a restart or update, and when it is not used for a while, after a day at the latest. Your sites and
  their backups go on. To edit a site, add one or restore a backup, unlock it (Start > Computers > the server, then the lock at the bottom
  right). Your computer shows a notice. A server from before this version of Services needs that once after the update; until then it makes no backups while locked.
- **Turn on Copies** (Services > the site > Backups): the server's backups open only with its own keystore, the copies on your computer without it.
- **Updates**: Settings > Paired computers > the server > **Update**. The sites stay up.
- **Adding the same server again is safe**, also with an older kit: it never replaces a newer BattalionOS.

## What it costs on the server

| | Disk |
|---|---|
| BattalionOS and Docker | about 300 MB |
| The first site, with its own content editor, database and web server | about 700 MB |
| Each further site | its own content; the programs are shared |
| Backups and older versions | grows: 3 daily backups per site, 22 MB per BattalionOS version |

**Memory**: about 190 MB for BattalionOS, Docker and one site together, when nobody visits. Each site has its own content editor and database; the
plan shows what it may take (368 MB for a basic site) before you allow it.

Measured on a throwaway server with 1 GB of memory and one nearly empty site. Two sites were not measured; 2 GB leaves room for both.
