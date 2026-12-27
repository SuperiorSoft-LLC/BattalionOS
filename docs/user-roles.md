# USER-ROLES-0: OS user roles (design)

Status: design only, 2026-12-11, base dev8 `0b9aab5` (the OS-MODULES series merged). No code changed. The code wins where this
page and the code disagree.

Owner's goal: every user, the owner included, has their own directory for their OS data, settings and desktop apps. Login is
OFF by default. The model must also serve the browser version, where authenticated users each get their own workspace. Long
term BattalionOS is a dashboard to manage users and hosting.

## 0. NO-REDO check

Searched dev history (`git log --all --grep` for user roles, multi-user, per-user, DETACH), `docs/`, done and archived
tickets. Nothing in BattalionOS models users. Related work that this design builds on but does not redo:

- `crates/battalion-desktop/src/access.rs`: window-label identity (`main`, `login`, `app-<id>`, `win-*`, `term-*`).
- `caps::authenticate` / `granted_permissions` / `Caller`: per-app token and manifest permissions.
- MOD-HOSTCALL-1 (`hostcall.rs`): module grants in `<home>/state/module-grants.json`, caller `module:<id>`.
- `session_lock.rs` + `keyvault.rs` (`keystore.lockOnOsLock`): the OS session lock.
- `crates/battalion-desktop/ui/login.html`: a placeholder page ("Sign-in placeholder."); `os_open_login` / `os_login_done` exist.
- DETACH-1 (4b0e880a, backlog): the transport-neutral bus + headless core. The browser part of this design rides on it.
- WS-CORE-1 (60e40286, done, private `webservices` repo): server-side SuperiorSoft account auth and roles. A candidate auth
  provider for the browser version (section 5), not part of the OS.

## 1. Inventory: today's layout and every single-user assumption

`Paths` (`crates/battalion-host/src/paths.rs`) has ONE root: `BATTALION_HOME`, else `%LOCALAPPDATA%\SuperiorSoft\BattalionOS`
(Android: `app_data_dir/os`). Everything below is under that root. Many paths are built ad hoc with `paths.root().join(..)`
instead of a `Paths` method; they are listed so that none is missed.

| Path under `<home>` | Owner in code | What it is | Scope it should have |
|---|---|---|---|
| `os.json` | `battalion_app_api::settings::section` (sections armory, caps, fs, keystore, launch, logs, modules, net, pcRepo, schedule, ssh, store, supervisor, sync, windows) | all OS settings in one file | split: system + user overlay (3.3) |
| `installed.json`, `apps/<id>/<ver>/`, `apps/<id>/current.json`, `app.lock` | armory install engine | installed packages (immutable, signed) | system (packages); per-user selection (2.2) |
| `lib/`, `bin/`, `etc/`, `share/` | OS-BIN-1, `tools.rs`, `userpath.rs` | tool files, OS config, shared data | system |
| `data/<id>/`, `data/_tools/<tool>` | `Paths::data_dir`, `appenv::tool_data_dir` | app state | **user** |
| `webview/<id>/`, `webview-os/` | desktop `commands.rs`, `os_window.rs` | web view profiles (cookies, storage) | **user** |
| `ui-ports/<id>` | `uiport.rs` | an app page's fixed loopback port | user (origin = storage partition) |
| `run/<id>/token`, `run/<id>/dev-lib` | `caps::authenticate`, `dev.rs`, supervisor | per-start app token | **user** (an app process belongs to a user) |
| `state/windows/<app>.json` | desktop window files | window places | **user** |
| `state/module-grants.json` | `hostcall.rs` | module grants | system |
| `module-state/<id>/state.bin` | OS-MODULES-3 | module state | per module (section 6) |
| `modules/`, `modules-staging/` | `modhost.rs` | signed module versions | system |
| `vault/` | `keyvault.rs` | the keystore (the person's keys and secrets) | **user** |
| `keys/local-repo.*`, `keys/pc-sources/*.secret` | `devicekey.rs`, `pcsource.rs` | this machine's device key, PC source secrets | system (machine trust) |
| `armory-trust.json`, `ed-pins.json`, `pq-pins.json`, `os-key.json` | `origin.rs`, `sig.rs`, `osupdate.rs` | trust store, signer pins | system (machine trust) |
| `os-channel.json`, `os-update-*.json`, `auto-update.json`, `boot.json`, `first-run*.json` | updater, `boot.rs`, `firstrun.rs` | update + safe start | system |
| `pc-repo/` (`devices.json`, `tls-*.der`, `notices.json`, `approvals*.json`) | `armory/pcrepo/*` | pairing, PC link, mesh | system (devices pair with the machine) |
| `local-repos/` | `localrepo.rs` | linked developer repos | system |
| `sync/` (`client.json`, `collections/`, `consent.json`, `watch-marks.json`, `sync.log`, migrations) | `collsync/*`, `pcsync.rs` | collection sync | **user** |
| `ssh/<app>/` known hosts | desktop `ssh_caps.rs` | SSH host keys per app | **user** |
| `inbox/` | `personal.rs` | agent-built personal apps waiting | **user** |
| `logs/`, `journal.jsonl`, `os.lock`, `catalog/`, `staging/` | `oslog.rs`, `journal.rs`, `lock.rs`, armory | logs, install journal, single instance, feeds | system |
| Files root `~/BattalionOS Files` (`fs.root`, BOS-FSROOT-1) | `battalion-fs` | the person's documents (one root) | **user** |

Code that assumes one user (each needs a change in the tickets of section 7):

1. `Paths` has one root and `ensure()` creates one tree; ~40 `root().join(..)` call sites bypass `Paths`.
2. `access::Caller` is `Main | Login | App(id)`: the `main` window is all-powerful (`authorize_shell`), with no person behind it.
3. `caps::Caller { id, permissions }` names an app only; `authenticate` reads `run/<id>/token`, one process per app id.
4. The supervisor runs one process per app id; `ui-ports`/`webview` give one origin and one profile per app id.
5. `os.json` is one file; every section is global, including person-level ones (`windows`, `fs.root`, `keystore`, `sync`).
6. The keystore is one vault; `lockOnOsLock` ties it to the Windows session, not to a BattalionOS user.
7. `module-state/<id>` is one blob per module; `syncfs` roots are fixed (`Collections/` of the one Files root, `<home>/sync`).
8. `instance.rs` / `home_guard.rs`: one OS per home (correct, and stays: users live inside one home).
9. The login window is a placeholder with no session behind it.

## 2. Per-user layout

### 2.1 The tree

```text
<home>/                                  SYSTEM (machine): unchanged paths
  os.json                                system settings (+ the default for every user key)
  etc/users.json                         the user registry + login settings (2.3)
  etc/roles.json                         role -> rights (defaults shipped, editable by the owner) (3.1)
  apps/ lib/ bin/ share/ modules/ catalog/ staging/ logs/ journal.jsonl os.lock
  keys/ armory-trust.json *-pins.json os-key.json pc-repo/ local-repos/ state/module-grants.json
  module-state/<id>/state.bin            system-scoped modules only (6)
  users/<uid>/                           USER: everything one person owns
    user.json                            the person's settings overlay (3.3)
    apps.json                            which installed apps are on this person's desktop (2.2)
    data/<app>/  data/_tools/<tool>/     app state
    webview/<app>/  webview-os/          web view profiles
    run/<app>/token                      per-start token of this person's app process
    ui-ports/<app>                       page port of this person's app
    state/windows/<app>.json             window places
    module-state/<id>/state.bin          user-scoped modules (6)
    vault/                               the person's keystore
    sync/                                the person's collection sync
    ssh/<app>/                           known hosts
    inbox/                               personal apps waiting
    Files/                               default Files root for users created after the migration (the owner keeps theirs, 2.4)
```

Why packages stay system-wide: they are immutable and signed, the install engine is journaled per home, and one copy serves
every person. What makes an app "theirs" is the selection (`apps.json`) and the data (`data/`, `webview/`, `run/`). A private
install by one person (agent-built personal apps, a dev folder) is a package like any other with an owner field in
`current.json` (`"owner": "<uid>"`, absent = everyone); only that user sees and runs it.

### 2.2 The contract: `SystemPaths` and `UserPaths`

`Paths` splits into two types (`battalion-host/src/paths.rs`), so a call site cannot pick the wrong scope by accident:

- `SystemPaths` = today's `Paths` minus the user rows; `users_dir()`, `users_json()`, `roles_json()`.
- `UserPaths { system: SystemPaths, uid: UserId }` with `data_dir`, `webview_dir`, `run_dir`, `ui_port_file`, `windows_file`,
  `module_state`, `vault`, `sync`, `ssh`, `inbox`, `user_json`, `apps_json`. Every `root().join(..)` site of the table moves onto
  one of the two types (a guard test then refuses `root().join` outside `paths.rs`).
- `UserId`: a stable slug (`valid_id` rules, never the display name, never reused). The first user is `owner`. Renaming a person
  changes `users.json`, not a folder.

### 2.3 `etc/users.json`

```json
{
  "version": 1,
  "login": { "enabled": false, "defaultUser": "owner", "lockOnOsLock": true },
  "users": [
    { "id": "owner", "name": "Owner", "role": "owner", "created": 1797000000000, "auth": [] }
  ]
}
```

`auth` lists the methods a person can sign in with (`{"provider": "password", "ref": "<vault key>"}`); secrets are never in
this file (section 4). Written atomically (`store::write_atomic`), changed only through the `users.*` host calls (3.2).

### 2.4 Migration of the owner's data (zero loss, reversible, backup first)

Runs once at the first start of the version that ships UR-2, before any app starts, under `os.lock` and the install journal.

1. **Check.** `etc/users.json` exists: skip (done). Free space on the home's volume < size of the moving rows x 1.2: refuse to
   migrate, start in legacy mode (reads stay at the old paths), raise a notice. Never pick another drive.
2. **Backup.** Copy every moving row (table 1, scope "user") to `<home>/backup/user-migration-<ts>/` with a `manifest.json`
   (each path, size, SHA-256). Verify the copy against the manifest. A failed backup stops the migration (legacy mode).
3. **Move.** Same-volume renames into `users/owner/` (atomic per entry), each one journaled (`journal.jsonl`, kind
   `user-migrate`) before it runs. A crash mid-way resumes from the journal at the next start.
4. **Settings.** Copy the user sections of `os.json` (`windows`, `fs`, `keystore` user keys, `sync`, `schedule`) to
   `users/owner/user.json`; leave `os.json` intact (it stays the system default, so a revert loses nothing).
5. **Files root.** The owner's `fs.root` (or the default `~/BattalionOS Files`) is NOT moved: it is the person's folder, outside
   the home. `users/owner/user.json` records it as the owner's root.
6. **Registry.** Write `etc/users.json` last (the commit point). Verify each moved file against the manifest hashes.
7. **Revert.** `bos-app users migrate --revert` (and an Armory row for the owner) reads the manifest and renames back, then
   removes `etc/users.json`. The backup stays until the owner deletes it from Settings (the OS never deletes it by itself).

UR-2 as built (`battalion-host/src/usermigrate.rs`): the moving rows are `paths::USER_ROWS` (module state waits for UR-6);
`SystemPaths::user_root()` is `users/owner` once `etc/users.json` exists, so every process on the home agrees. The backup is
`backup/user-migration-<ts>/{files/, manifest.json}`. `etc/users-migration.json` records `migrated` / `reverted` and the
backup; after a revert the start stays in legacy mode until `bos-app users migrate` is run again. `user.json` is
`{"version":1,"filesRoot":..,"sections":{<user sections of os.json>}}` (UR-3: `settings::section_for(os_json, Some(user_json), key)` layers it over `os.json`; user sections are `USER_SECTIONS`, `os.json` `"locks":["sec","sec.key"]` pins a value). The running OS holds `os.lock`, so
the CLI refuses (exit 2, `busy`) while it runs. An error after the backup rolls the rows back; a crash resumes at the next start.

Android: same steps under `app_data_dir/os`; one user, login off, no UI change.

## 3. Roles and permissions

### 3.1 Roles and rights (data, not code)

The code knows **rights** (mechanism); `etc/roles.json` maps roles to rights (the owner's preference, editable, with shipped
defaults). The code knows exactly one role by name: `owner` (always holds every right, cannot be removed or demoted, exactly
one; this is the lock-out guard).

| Right | owner | admin | user | guest |
|---|---|---|---|---|
| `os.users.manage` (add, remove, set role, reset a sign-in; never the owner) | yes | yes | - | - |
| `os.apps.install` (system-wide install, remove, update, switch source) | yes | yes | - | - |
| `os.apps.install.self` (private install from a trusted source; personal apps) | yes | yes | yes | - |
| `os.apps.use` (put an installed app on own desktop, run it) | yes | yes | yes | yes |
| `os.modules` (swap, roll back, grant modules) | yes | yes | - | - |
| `os.settings` (system sections of `os.json`) | yes | yes | - | - |
| `os.update` (OS update channel, check, install) | yes | yes | - | - |
| `os.keys.manage` (signing keys, allowing a signature; on the computer itself only) | yes | yes | - | - |
| `os.trust` (trust store, signer pins, pairing devices, PC link, local repos) | yes | - | - | - |
| `os.login` (turn login on/off, default user) | yes | - | - | - |
| own settings, own Files, own keystore | yes | yes | yes | guest: session only |

Guest: a temporary user (`users/guest-<n>/`), no keystore, data wiped at sign-out; off unless the owner enables it.

### 3.2 Where it plugs in

One new value, the **session principal**: `Principal { uid, role, rights }`, held by the host for the signed-in user (desktop:
one at a time; headless: one per connection).

- **Shell commands (`access.rs`).** `Caller::Main` becomes `Caller::Main(Principal)`. `authorize_shell(label, cmd)` keeps its
  label check and adds a right: `authorize_os(label, principal, right, cmd)`. Each `os_*` shell command names its right in one
  table (`access::RIGHTS: &[(&str, Right)]`, with a guard test that every `authorize_shell` command is in it; commands not
  listed need only a signed-in user). Label identity is unchanged: an app still cannot claim to be the shell.
- **App calls (`caps::Dispatch`).** `caps::Caller { id, permissions }` gains `user: UserId`. `authenticate` reads the token at
  `users/<uid>/run/<app>/token`; the header names the app, the user comes from where the token was found (never from a header
  the app sets). Manifest permissions are unchanged and per app; a capability that touches user data (`keystore.`, `fs`,
  `schedule.`, `net.` grants, `store.`) resolves its folder through `UserPaths` of `caller.user`. An app can never name
  another user.
- **Modules (MOD-HOSTCALL-1).** Grants stay system-wide (`state/module-grants.json`, managed by `os.modules`). A host call made
  while serving a user's request carries that user (`Caller { id: "module:<id>", user }`), so `syncfs` resolves the two roots of
  that user (`<user Files>/Collections`, `users/<uid>/sync`). A system-scoped module (no user) gets `syncfs`/user-data calls
  refused with `permission` ("no user context").
- **Rights do not replace permissions.** A right says what a person may do in the OS; a permission says what an app may do.
  Both are checked: a user without `os.apps.install` running the Armory app cannot install system-wide, even though the Armory
  holds `armory.manage`. As built (BUG-HUNT-2): each `os_armory_*` call takes the right of the shell command of the same job
  (`armory_calls::twin`); a person without it still manages an app they installed for themselves alone.

UR-4 as built: `battalion-host/src/principal.rs` holds `Principal { uid, role, rights, method }`, `sign_in_auto(paths,
Transport)` (refused on `Transport::Remote` and when `login.enabled`) and the desktop `Session` (current principal + background
users; `switch` honours `login.stopAppsOnSwitch`, default off). `SystemPaths::as_user(uid)` scopes the user rows (`USER_ROWS`)
to `users/<uid>/`; the owner's scope is the unscoped home, so a login-off start resolves every path as before. The supervisor is
keyed `(user, app)` through `supervisor::Supervisors` (one `Supervisor` per user; another user's run state is
`users/<uid>/run/<app>/state.json`, the owner's stays in `current.json`). `caps::Caller` carries `user`, set by `authenticate`
from the registered user whose run folder holds the token; `keystore.`, `ssh.`, `net.` files, `terminal.` data folders and
`syncfs` resolve through `Caller::paths`. `KeyVault::for_user` opens `users/<uid>/vault`. `fs::open_for` gives a non-owner
`users/<uid>/Files`. `uiport` never picks a port another user keeps. The desktop `Host` holds `session` and `sups`; with login on
(no login page before UR-7) the start signs the owner in and logs it.

## 4. Login off by default

- **Off (default).** At start the host reads `login.defaultUser` and signs that user in with method `auto`. No window, no
  prompt: the OS looks and behaves exactly as today. With one user this is the owner, so nothing changes for the owner.
- **Turning it on** (`os.login`, Settings > Users): refused until the owner has at least one sign-in method set (no lock-out).
  Then each start shows the `login` window (the existing label and `os_open_login` / `os_login_done`, with a real page).
  Rights of the `login` label stay as today (none), plus `login.*` frame calls to list users and submit a credential.
- **Auth providers (pluggable).** `trait AuthProvider { id(); verify(uid, credential) -> Result<(), AuthError>; enroll(..) }`
  in battalion-host. Shipped: `auto` (login off only, local transport only), `password` (argon2id hash kept in the machine
  vault area `keys/auth/<uid>`, never in `users.json`). Later: `pin`, `windows-hello`, `passkey`, `superiorsoft` (OIDC/JWT from
  WS-CORE-1). A provider is a module candidate later; the check stays in the host (row 10 of the module plan).
- **Session lock.** Today a Windows lock (`session_lock.rs`) tells apps and locks the keystore when `keystore.lockOnOsLock`.
  With login off: unchanged. With login on and `login.lockOnOsLock`: the OS lock also locks the BattalionOS session; unlock
  needs the user's credential (the `login` window); apps keep running, their windows are hidden (FAR-LOCK-1, docs/pairing.md section 16). An idle lock
  (`login.lockAfterMs`, default off) reuses the same path.
- **Another person signs in** (LOCK-PERSON-1): the table below, after this list.
- **Switch user** (desktop, login on): the next user signs in; the previous user's app processes keep running in the
  background unless `login.stopAppsOnSwitch` (default off: cheapest that loses no work is to keep them; the owner may flip it).
- **Recovery.** Forgotten owner password: `bos-app users reset-login owner`, run by the same Windows account that owns the home
  (the OS account is the trust root on a desktop). It turns login off; it never shows or recovers a secret.

**As built (UR-7).** `battalion-host/src/auth.rs`: `trait AuthProvider { id, is_method, enrolled, verify, enroll, unenroll }`,
`Providers::shipped()` = `auto` + `password`, `Providers::with` adds a later one by id (a SuperiorSoft provider is another
`AuthProvider` and another `Credential` kind). `password` keeps an argon2id PHC string (argon2 0.5, default parameters, random salt)
in `keys/auth/<uid>/password`; `users.json` holds only `{provider: "password", ref: "keys/auth/<uid>/password"}`. A method counts
only when it is in the person's `auth` list AND set up. `set_login(true)` is refused without an owner method, and on a home never
migrated (writing `etc/users.json` there would move the data root, UR-2). `login.minPasswordChars` (default 8) is the shortest
password. `SessionLock`: login on starts locked; `lock` is refused with login off; `unlock` is a sign-in (the locked person, or
another one switching in). Desktop: the shell's commands are refused (`[locked]`) while locked, every window but the `login` one is
hidden (FAR-LOCK-1) and that one cannot be closed until a sign-in (without one in view for 1 s it is brought up again; the tray icon and a
second start bring it too; after the sign-in the desktop is in view; a lock that cannot show it is taken back only when the session was not locked before); `os_lock`, `os_login_status`, `os_login_set` (`os.login`), `os_login_password_set`
(main), `os_login_users`, `os_login_submit` (login window). The OS lock locks the session with login on and `login.lockOnOsLock`;
the OS unlocking does not unlock it. `bos-app users reset-login <uid>`: login off, `defaultUser` = `<uid>`, no secret read or
changed. UR-8A (`usermgmt.rs`): `os_users_list`, `os_users_add`, `os_users_remove` (`wipe?`), `os_users_set_role`, `os_guest_set`, all main and
`os.users.manage`; the owner is never removed or re-roled, the last holder of `os.users.manage` stays, and a guest's `users/<id>/` is wiped when
another person signs in over them. UR-8B: `os_users_backups_list` and `os_users_backup_delete` (only `backup/user-migration-<ts>`), `os_login_status` carries `guestEnabled`. UR-FIX-1: `os_users_password_set` (admin sets another person's password; only the owner sets the owner's), `os_login_guest` (passwordless guest sign-in, local transport only and only with `login.guestEnabled`), `users.json` `created` is milliseconds everywhere (seconds read on load are scaled). Not built: the idle lock (`login.lockAfterMs`), the Settings card (UR-8).

### Another person signs in (LOCK-PERSON-1)

The rule: the new person (B) never sees or reaches anything of the one before (A). A's work goes on out of view and is there when A signs
in again. It holds where a call is answered, not only by hiding a window: a window's label carries its person (`access::person_label`),
and `ShellApi::authorize_present`, the window desks, `Terminals::of` and the tables below each ask whose it is.

"Sign-out" on a desktop is Lock followed by somebody else's sign-in: there is no other one. In a browser it is Sign out.

| What | Whose | Lock | The same person unlocks | Another person signs in | Signs out in a browser |
|---|---|---|---|---|---|
| The desktop window, with the apps open in it | the person's own window | hidden; its calls answer `locked` | back as it was | stays hidden, not closed, so unsaved text in it is kept; its calls answer `locked`. B gets a desktop window of their own | the page ends |
| Popped-out apps, an app's own window, an app's sign-in window | the person's | hidden | back | stay hidden. They go on with A's files and rights. What would show on the screen is refused `locked` (a file dialog, a link in the browser) or waits for A (a new window, a window brought forward). B's copy of the same app is another window | a browser has none |
| Terminals | the person's | hidden; takes no keys | back | stay hidden, the program runs on; no keys, no closing, no reading by B or B's apps. Ends with A's window or A's app, as ever | no terminals there |
| File dialogs, message boxes, windows a page opened | the person's | hidden | back | stay hidden until A is back (before: closed). A page of A cannot open a new one meanwhile | the browser's own |
| Programs of apps | the person's (one process per person) | run | run | run on, unless `login.stopAppsOnSwitch` | run on |
| App sessions: page address, stored page data, store, files, keystore | the person's | keystore locks with `keystore.lockOnOsLock` | | A's keystore locks (A unlocks it again); the rest is A's own | the page's session ends |
| Notices, badges | the person's | shown to nobody | there | A's go to A's hidden desktop and are in its list when A is back; B hears none | gone with the page |
| What an app asks the person (connect to a server, open the keystore) | the person's | waits | there | asked in A's own desktop only, never over B's; it may time out. B cannot answer it | refused when it times out |
| Files opened with an app, file watches, copies between computers | the person's | go on | go on | go on; B's copy of the app sees none and ends none | watches end with the page |
| Schedules, ssh tunnels of apps | the person's (schedules set before this stay the owner's) | go on | go on | go on; B's copy of the app sees none and ends none | go on |
| Desktops of paired computers | the person's | held | go on | end here and there (docs/pairing.md section 16) | end |
| Clipboard | Windows' own, one for the Windows account | not touched | | **not cleared**: what A copied can be pasted by B, also from Windows' clipboard history (Win+V). BattalionOS keeps no history of its own | the browser's computer's own |

**Closed for good.** A guest who signs out, and a person who is removed: their programs stop, their windows and terminals close, their
table rows go. The desktop window made at a locked start for someone who did not sign in closes too; nobody used it.

**On a server**, two people are there at once, each in their browser, and the same tables keep them apart. When B signs in in a browser
that still has A's session, that session ends with its open tabs (A's other browsers go on); text A had not saved in such a tab is lost,
as with any closed tab.

**What this does not do.** Everyone at a desktop shares one Windows account. A program or a terminal B starts can read A's files on the
disk, and B can end A's programs in Task Manager or with Exit. For people who must not be able to, use separate Windows accounts, or a server.
Apps, trust, allowed connections and the prompts to install or update are the computer's, the same for everyone with the right.

## 5. Browser-ready (not built; nothing here may block it)

The headless core (DETACH-1) serves many people at once over WebSocket. The same model applies, with these rules:

1. **One principal per connection.** The WebSocket adapter authenticates first (an `AuthProvider`), then every call on that
   connection carries the `Principal`. The Tauri adapter uses the desktop session. The bus and the checks in 3.2 do not know
   which transport they serve.
2. **`auto` is refused on any non-local transport** (decision expensive to reverse, see 8). A headless home with login off
   accepts loopback connections only; to serve the network, login must be on.
3. **Per-user workspace** = `users/<uid>/` (the same tree). The Files root of a remote user is `users/<uid>/Files` (no
   host-folder roots for remote users unless an admin assigns one).
4. **Isolation.** Per-user app processes (`users/<uid>/run/`), per-user tokens, per-user data. In Docker, the option to run
   each user's app processes under their own Unix uid (the supervisor already spawns per app; it gains a user). Web origins:
   desktop isolates by a loopback port per app; the browser cannot, so the headless page server partitions by path or
   subdomain per `(user, app)` (DETACH-1 decides; this design requires only that storage never be shared between users).
5. **Hosting dashboard.** `users.*` host calls (list, add, set role, suspend, quota later) are the API the future dashboard
   uses; owner and admin rights already cover it. WS-CORE-1's account and roles can map onto OS users (account id ->
   `UserId`, plan -> role) through the `superiorsoft` provider, kept closed-source in the service, not in the OS.

## 6. Modules and users

Module code, versions, grants and the bad-version list are system-wide: the owner (or an admin) swaps a module for everyone.
Module state is classified by a new `module.json` field `stateScope: "system" | "user"` (default `system`, so existing modules
behave as now):

| Module | Scope | Why |
|---|---|---|
| notices | user | a person's notice list |
| pcqueue | system | per paired device, the machine's link |
| openwith | user | per-person default apps per extension |
| schedule | user | wakes registered by a person's app processes (in memory) |
| pcnotices | system | fetched from a PC by the machine; delivered to the users who can see them |
| sync | user | collections are the person's data; the link state is theirs |
| catalog | system | the feed cache; per-user "seen" marks go in the user overlay later |

A user-scoped module runs **one instance per signed-in user** (desktop: one; headless: one per active user, started on first
call, stopped after `modules.userIdleMs`), with state at `users/<uid>/module-state/<id>/`. Trade-off recorded: one shared
instance with user-keyed state would use less memory, but every module would have to partition its own state correctly and a
bug leaks one user's data to another; per-user instances make isolation the host's job. The swap protocol swaps every instance
of the module (each hands over its own state).

**As built (UR-6).** The owner's instance is the slot itself and keeps its state at `module-state/<id>/state.bin` (nothing moves);
another person's instance has state at `users/<uid>/module-state/<id>/state.bin`. `Slot::per_user` makes a slot per person;
`Slot::swap_with` builds every instance's module first and switches all or none; an instance idle for `modules.userIdleMs`
(default 600000, 0 = never) is stopped after its state is written. `HostAccess.user` puts the person on every host call, so
`syncfs` resolves that person's folders. Per person today: notices, openwith, sync. `schedule` stays system until its timer
walks the users (it fires as the owner only), `pcqueue`, `pcnotices`, `catalog` are system as the table says.

**Sync for the signed-in user (UR-FIX-3).** The desktop shell's Settings > Sync calls (`os_sync_*`) and the Files bus's
`sync.local_change` go through `Host::sync_bus`, which calls as `os_caller_for(<signed-in uid>)` (read at each call, so a
sign-in switch switches the instance); what the shell reads beside the bus (sync settings, `sync.log`, migrations, field labels)
comes from `Host::user_paths`. Login off it is the owner's slot and `<home>/sync`, unchanged. The pairings stay machine-wide
(decision 4): a non-owner's rounds reach the PCs the owner paired (`armory.pcSources` in the system `os.json`, the pinned TLS and
secret), with that person's own links, consent, heads and conflicts under `users/<uid>/sync` and their own Files
`Collections`. The PC side (`/v1/collections`, `sync.serve.*`) and the PC's share switch and per-device consents stay the
owner's: a paired phone syncs with the owner's collections on this PC.

## 7. Ticket breakdown

Tests in every ticket: only the new tests and the existing tests of the touched area, plus `cargo test -p <crate> --lib` of the
crate changed. Full suites run at staging. No ticket touches the owner's live home; tests use `BATTALION_HOME` temp dirs.

| # | Ticket | Goal | Steps | Done when | Scoped tests |
|---|---|---|---|---|---|
| 1 | UR-1 paths + registry | `SystemPaths`/`UserPaths`, `UserId`, `etc/users.json` + `etc/roles.json` read/write, rights table | split `paths.rs`; move every `root().join` site onto a method (no path changes yet: `UserPaths` of `owner` resolves to the legacy paths until UR-2); registry module with atomic writes | same paths as today for every site; guard refuses new `root().join` | paths tests; new registry + guard tests |
| 2 | UR-2 migration | owner's data under `users/owner/`, backup first, reversible | 2.4 steps 1-7; legacy mode on refusal; `bos-app users migrate --revert` | migrate + revert round-trip leaves byte-identical trees (hash manifest); crash at each step resumes | new migration tests (temp homes, injected crash points) |
| 3 | UR-3 settings layering | `os.json` system + `user.json` overlay | classify each section key system/user; layered `settings::section_for(user)`; system may lock a key | each section reads the same values as before for the owner | battalion-app-api settings tests; new layering tests |
| 4 | UR-4 host user context | session principal, auto sign-in, per-user processes, tokens, data, webview, windows, vault, sync, Files root | `Principal` in host state; supervisor keyed `(user, app)`; `authenticate` per user; capabilities resolve `UserPaths` | login-off start identical to today; two test users never see each other's data, tokens or ports | caps, supervisor, keyvault, fs tests; new two-user isolation test |
| 5 | UR-5 rights checks | shell commands gated by rights | `Caller::Main(Principal)`, `authorize_os`, `access::RIGHTS` table + guard; Armory install scopes (system vs self, `current.json` owner) | each right refuses a role without it; owner holds all | access tests; armory install tests |
| 6 | UR-6 modules per user | `stateScope`, per-user instances, user on host calls | manifest field; ModuleHost instance map; `syncfs` per user; swap all instances | notices/sync state per user; system modules unchanged | modules, modhost, hostcall tests |
| 7 | UR-7 login + lock | login on/off, providers `auto` + `password`, real login page, lock, recovery | `AuthProvider`; `login.html`; lock path; `bos-app users reset-login` | enabling refused without a method; lock needs the password; reset turns login off | new auth tests; session_lock tests |
| 8 | UR-8 Users settings UI | owner/admin manage users and roles; guest | Settings > Users card (reuse existing cards and dialogs) | add/remove/role change in the app; guest wiped at sign-out | shell UI tests of the card |
| 9 | UR-QA E2E | the whole series in a real window on a sandbox home | migrate a copy of a populated home, revert, re-migrate; two users; login on/off; lock; module swap with two users | every check PASS, recorded | the E2E run (only QA ticket) |
| 10 | UR-PUBLISH | one publish of the series | local build, owner tests, then publish per the release rules | owner OK + published | none new |

Order: 1 -> 2 -> 3 -> 4 -> (5, 6 in either order) -> 7 -> 8 -> 9 -> 10. 1-3 change no behaviour; 4 is the big one.

## 8. Decisions expensive to reverse

1. **The on-disk tree (`users/<uid>/`) and `UserId` as a stable slug.** Every path, backup and the migration depend on it; a
   later change is a second migration of every home.
2. **Packages system-wide, selection per user.** Switching to per-user package copies later means re-installing and re-signing
   per user.
3. **`auto` sign-in only on local transports.** Loosening it later would expose every home served headless; tightening it
   later breaks setups that relied on it. Decided strict now.
4. **Rights in code, roles in data, one built-in `owner`.** Adding a right later is cheap; turning roles into code or dropping
   the owner guard is not.
5. **Per-user module instances.** Module authors rely on "my state is one person's"; moving to shared instances later breaks
   that promise.

## 9. Owner questions (the default in brackets; work proceeds on it)

1. May a plain `user` install apps privately for themselves (trusted sources only)? [yes; system-wide installs need admin]
2. Ship the `guest` role? [yes, off until the owner turns it on]
3. New users' Files root: `users/<uid>/Files` inside the home, or a folder next to the owner's `BattalionOS Files`? [inside the home]
4. Paired devices, PC link and local repos: machine-wide, managed by the owner only? [yes]
5. Desktop user switch: keep the previous user's apps running? [yes, `login.stopAppsOnSwitch` off]
6. First sign-in methods: password now; which next, Windows Hello or the SuperiorSoft account? [password now, SuperiorSoft account next for the browser version]
7. Owner's vault moves into `users/owner/vault` (machine keys stay system)? [yes]
8. Keep the migration backup until the owner deletes it from Settings? [yes, never auto-deleted]
