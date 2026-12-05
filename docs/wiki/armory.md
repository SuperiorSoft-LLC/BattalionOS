# The Armory

The **Armory** is how you add, update and remove apps. It has two halves:

- **The engine** is part of the OS (`crates/battalion-host/src/armory/`): catalogs, package checks, install, update,
  rollback, remove, the OS's own update, local repos and personal-app approvals.
- **The Armory app** is the screen you use. It is an app like any other, bundled with every OS, and reaches the engine
  through the privileged permission `armory.manage`. Only an app signed with the OS publisher key may hold it.

## Where apps come from

| Source | What it is | Added by |
|---|---|---|
| **Remote catalog** | A `catalog.json` on GitHub or any `https:` host. The public one is [battalionOS-apps](https://github.com/SuperiorSoft-LLC/battalionOS-apps). | os.json `armory.sources` |
| **Local repo** | A folder on this machine with the same catalog and feed files | Armory > Local repos |
| **Linked folder** | A local repo that points at a folder elsewhere (for example a git checkout shaped like battalionOS-apps) | Armory > Local repos > Add folder… |
| **Your PC** (phone) | A paired PC sharing its **My apps** repo | Pairing ([phone](phone.md)) |
| **A folder or package file** | One app you built, installed directly | Armory > Installed > Install from folder… |

When two sources list the same app id, the first remote source wins, and a remote entry beats a local one. A source that
cannot be read is served from its last good copy, and the list says so.

The OS notices source changes by itself: no restart, no reopening the Armory ([Concepts: sources, live](concepts.md#sources-live)).

## Local repos and linked folders

A local repo is `<home>/local-repos/<name>/` with a `repo.json`, a `catalog.json`, feeds and packages
(`crates/battalion-host/src/armory/localrepo.rs`).

- **My apps** is the default local repo. Personal apps an agent builds for you land here after you approve them.
- **A linked folder** keeps only a `repo.json` with a `path` under `<home>/local-repos/`. Removing the repo removes the
  link, never your folder.
- Channel and package urls may be paths relative to the catalog or feed file, so the whole repo lives in one folder.
- Nothing is fetched from the network: every url must be a file inside the repo, else the entry is rejected.
- os.json `armory.localRepos` (`[{"name","path"}]`) may add folders kept elsewhere.

**No channels for local repos.** The channel picker (stable, prerelease, nightly) is offered only for apps listed by a
remote catalog. An app from a local repo follows what its repo offers; to change what it gets, republish the repo.

## Trust and signing

Every package is signed with **minisign** by its author, and the OS checks it before anything is installed:

1. The feed lists this platform; the app's contract range includes the OS's.
2. Download with a size cap; the size and **sha256** must match the feed.
3. The **signature** must verify with the pinned key (the catalog's key on first install).
4. Unzip with limits on entries, file size and total size; no path may leave the folder.
5. `app.json` must be valid, its id and version must match the catalog and feed, and `minOs` must not be newer than the OS.
6. On a phone: no native code and no install program.

**The key is pinned.** The first install stores the catalog's key with the app. Every later update is checked against
that key, never against a newer key in the catalog, so a changed catalog cannot hand an installed app to someone else.

Trust per source:

| Source | Whose key |
|---|---|
| Remote catalog | Each entry's `publicKey` |
| Local repo (My apps) | This device's own local key, made by the OS on first use; it never leaves the OS |
| Linked folder | Each entry's own `publicKey`, pinned at install like a remote catalog |
| Folder or package file | The `.minisig` beside it; a key the OS does not already trust asks first: **Unsigned local app: install it only if you built it.** |

An app from a local source is marked **Local**. A local build never silently replaces an app installed from a catalog:
the Armory asks first.

## Install, update, roll back, remove

- **Install** is all or nothing: download, verify, unpack, place, run `init` if any, then pin. A crash mid-install is
  finished or undone by a journal at the next start.
- **Update** downloads and checks the new version while the old one runs. An app that would lose work can ask to get
  ready first; the Armory then shows the app's own words ("… will update when its agents finish their current step").
  You can choose **Update now** or **Later**. The app's view reopens on the new version by itself.
- **Rollback** is automatic when a new version never gets ready (same data schema). If the update raised the data schema
  and failed, the old version is not started on top of changed data; the app is left for you to decide.
- **Roll back** by hand goes to the previous version. Two versions are kept by default (`armory.keepVersions`).
- **Remove** stops the app and deletes its versions. Its data folder stays, so a later install finds its state again.

One Armory action runs per app at a time.

## Personal apps

An agent can build an app for you and hand it to your BattalionOS. The OS shows a prompt with the app, the agent that
made it, and **every permission it asks for**. Nothing installs until you click **Install**; then the OS signs it with
this device's key, publishes it to **My apps** and installs it like a catalog app. With a paired phone you may approve
from the phone too. Details: [docs/apps/personal-apps.md](../apps/personal-apps.md).

## Updates

The OS reads remote catalogs and installed apps' feeds every `armory.sourcesPollMs` (20 minutes by default) with
conditional requests, and marks apps with a newer version. BattalionOS itself updates from its own feed, shown as one
row in **Installed**.

More detail: [docs/apps/armory.md](../apps/armory.md), [docs/sources.md](../sources.md).
