# Personal apps

A person asks an agent "make me an app that does X". The agent builds it (from `templates/page-app`,
[make-your-own-app.md](make-your-own-app.md)) and hands it to the person's BattalionOS. The OS asks the person; after
**Install** the app is on their desktop, private to this device. It is never published. Sharing it in the Armory catalog
is a separate step the person may choose later.

There are two ways an agent puts an app into an OS:

| | For | Asks the person? | Runs in |
|---|---|---|---|
| **Personal app** (`bos-app personal`, `infantry_app_install_personal`) | the person's own, real BattalionOS | yes, always: Install / Decline | every build |
| **Dev install** (`bos-app install`, `scripts/bos-dev.ps1 -Install`) | an agent's own dev copy, for testing | no | developer builds only (`dev` feature) |

## The flow

1. The agent builds the app: `pnpm build` (`dist-app/`), or `pnpm package` (`out/`).
2. The agent asks: `bos-app personal <app folder> --agent "<its name>"` (or the Infantry MCP tool
   `infantry_app_install_personal {folder}`). This only writes a request into the OS's inbox; the answer is
   `{"state":"waiting","message":"waiting for the user's approval ..."}`.
3. The OS reads the request, takes a **snapshot** of the folder (the same package, manifest and pages-only checks as any
   install) and stamps a version above what it already has of that app. Its window comes forward with the prompt:
   - the app's name, id, version and icon;
   - the agent that made it;
   - **every permission its `app.json` asks for**, as written, with what each lets the app do;
   - new or update (and the version it replaces; a note when another agent made the installed one);
   - **Install** (or **Update**) and **Decline**. Closing the prompt is not an answer: the request keeps waiting.
4. **Decline**: nothing is installed or published; the snapshot is deleted; the agent reads `declined`.
5. **Install**: the OS signs the snapshot with **this device's key** (made by the OS on first use; it never leaves the
   OS), publishes it into the local repo **My apps** (`<home>/local-repos/my-apps/`) and installs it from there like any
   catalog app: the key is pinned, and the permissions are enforced exactly as for an app from the catalog. The agent
   reads `approved`.
6. **Later versions**: the agent sends the next build the same way. The prompt says **Update** (version 1.0.1 replaces
   1.0.0); one click updates it through the Armory's update switch, and **Roll back** in the Armory goes back.

The Armory's **My apps** tab lists the personal apps with who made them, **Open**, **Details** (update, roll back,
remove) and **Share to Armory…**. Sharing is not built in yet: it points to `CONTRIBUTING.md` of the apps catalog
(`SuperiorSoft-LLC/battalionOS-apps`) and publishes nothing.

## Safety

- **No request installs.** A request is a file; nothing in it is read as an answer. Only the person's click in the OS
  window (`os_personal_answer`, a shell-only command) installs, and the snapshot it installs is the one the prompt showed
  (its sha256 is checked; a folder the agent changes after the prompt does not change what installs).
- **The device key stays in the OS.** The agent never signs and never needs the key; no command, event or answer carries
  it (`<home>/keys/local-repo.key`, the format [LOCAL-REPO-1](armory.md) uses).
- **Permissions as for catalog apps.** A manifest permission this OS does not know is refused, as at any install. The app
  gets what the prompt listed, and nothing else.
- **Never replaces a catalog app.** An app id that is installed and is not a personal app, or that a remote catalog lists,
  is refused at once (no prompt): give the app another id.
- **Dev ops are refused** by a build without the `dev` feature: on a person's OS, `bos-app install` answers `refused`.
- A program running as the same Windows user can still write any of that user's files; the guarantee is that the OS
  itself installs an agent's app only on the person's click.

## Approve from your phone (REMOTE-APPROVE-1)

In **Settings > Your phone**, each paired phone has **Approve installs from this phone** (off by default). With it on, the
same prompt also goes to that phone: a notice (*Approve install: <app>*) opens a sheet with the app, the agent that made
it, the version, and the permissions (every permission for a new app, only the change for an update), plus **Approve** /
**Decline**.

- The phone signs its decision with **its own** OS device key, which never leaves the phone. It registers the public half
  with the PC once, at pairing (or on its first look at the PC's requests). The phone never gets a key of the PC's.
- The signature covers the request id, the app id, the version, the package sha256, the decision, the time and a nonce.
  The PC acts only when the phone is paired with its switch on, the signature matches the registered key, the request is
  still waiting, the app, version and hash match, the time is within `pcRepo.approvalWindowMs` (1 hour) and the nonce is
  new.
- The PC then installs exactly as its own Install does: it signs with its own key and publishes into My apps, so the app
  shows in the phone's **Your PC** tab. The PC's prompt closes with *Approved from <phone>*.
- The first answer wins, from the PC or any phone. The other prompts close, and a phone's shown notice is dismissed.
- Turning the switch off, or revoking the phone, rejects any of its answers not yet acted on.
- Each offer, answer, refusal and install goes into `<home>/pc-repo/approvals-audit.jsonl`. Settings shows the newest
  lines under **Install approvals**.
- There is no auto-approve. Every new app and every update needs a tap.

## For agents: the commands

`bos-app` is built from `crates/battalion-host` (`cargo build -p battalion-host --bin bos-app`). It prints one JSON line;
exit 0 = approved / done, 2 = still waiting, 1 = declined, refused or failed, 64 = bad use.

```
bos-app [--home <os data folder>] personal <folder> --agent <name> [--wait <s>]
bos-app [--home <dir>] status <rid> [--wait <s>]
bos-app [--home <dir>] install|update <folder|.bosapp> [--wait <s>]      dev builds only
bos-app [--home <dir>] rollback|uninstall|open <id> [--wait <s>]         dev builds only
```

`--home` defaults to `BATTALION_HOME`, else the installed OS's data folder. `personal` without `--wait` returns as soon
as the prompt is shown (`waiting`, with its `rid`); ask again with `bos-app status <rid> --wait 300`.

## The inbox format

| File | Written by | Holds |
|---|---|---|
| `<home>/inbox/<rid>.json` | the agent | `{"schema":1,"op":"personal","folder":"<abs path>","agent":"<name>"}`; dev: `{"op":"install"\|"update","folder"}`, `{"op":"rollback"\|"uninstall"\|"open","id"}` |
| `<home>/inbox/<rid>.result.json` | the OS | `{"schema":1,"rid","state","id"?,"version"?,"from"?,"message"}`; `state` is `waiting`, `approved`, `declined`, `refused`, `failed` or `done` (a dev op) |
| `<home>/inbox/staged/<rid>/` | the OS | the snapshot: `app/`, `package.bosapp`, `offer.json` (what the prompt shows) |
| `<home>/apps/<id>/personal.json` | the OS | `{"agent","repo","requestId"}`: the app is a personal app |

`rid`: lowercase letters, digits and `-`, up to 64. A request over `armory.maxRequestBytes` (64 KiB) is refused unread.
The OS reads the inbox every `armory.inboxPollMs` (1000 ms) in `os.json`.

## What is checked here

- `crates/battalion-host/tests/personal_apps.rs`: a request waits; Decline leaves nothing installed or published; Approve
  signs with the device key, publishes to My apps and installs (key pinned); a later request is an update offer with a
  stamped version, rollback works; the prompt lists the manifest permissions; a request alone (an `approved` field, a
  result the agent writes itself, a dev op on a release build) never installs; an app that is not personal is never
  replaced; the snapshot, not the changed folder, is what installs. With `--features dev`: install, update, rollback,
  open and uninstall headless.
- `crates/battalion-host/src/armory/devicekey.rs`: the key is made once, reloads the same, and its signatures verify.
- `crates/battalion-desktop/ui/test/personal.test.ts`: the prompt's words, the permission lines, My apps.
