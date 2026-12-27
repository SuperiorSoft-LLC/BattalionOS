# Native processes: environment, OS capabilities, the terminal (BOS-TERM-2)

What a native program that BattalionOS starts (an app's process part, a tool, a program in a BattalionOS terminal window) gets
in its environment, how it reaches OS capabilities and the keystore, and how to run the terminal end to end in a sandbox.
Facts come from the code named in each section; where this page and the code disagree, the code wins.

## 1. The environment, by kind of start

Every start removes the OS's own `BATTALION_*` variables first (`os_env_remove`, `crates/battalion-host/src/process.rs`), then
sets its own. Everything else the OS inherited (the person's PATH, `USERPROFILE`/`HOME`, `TEMP`, ...) passes through.
`BOS_PATH` is the BattalionOS Path (see [path.md](path.md)): `<home>/bin` then the person's own folders, PATH syntax (`;` on
Windows, `:` elsewhere); it is also put in front of `PATH` (under the name the OS uses, `Path` on Windows) by `apply_to_env`
(`crates/battalion-host/src/tools.rs`). Every start also gets the OS-ENV-1 variables below (`appenv::apply`,
`crates/battalion-host/src/appenv.rs`).

### Every start: a writable data folder and the apps' exports (OS-ENV-1, bos.terminal 1.1)

The process part, an install's `init` and every program in a BattalionOS terminal get, on top of the rest:

| Variable | Value |
|---|---|
| `BOS_APP_DATA` | the writable data folder of the app the process belongs to: that app's state folder (the same folder as its process part's `BATTALION_STATE_DIR`: the manifest's `state.dir.<os>`, else `<home>/data/<id>`). Created before the start. Always the OS's value: an app may not set it (`terminal.open {env}` refuses it). |
| `XDG_CONFIG_HOME`, `XDG_DATA_HOME` | `$BOS_APP_DATA/config` and `$BOS_APP_DATA/data`, both created, so standard config libraries find a writable folder. A value the start already has (the manifest's `process.<platform>.env`, `terminal.open {env}`) wins. On Windows `APPDATA` / `LOCALAPPDATA` are left alone. |
| each installed app's `exports.env` | `NAME` = that app's data folder joined with the value (below). A value the start already has wins (an app may still pass its own). |

Whose data folder a terminal program gets (`terminal::data_dir_for`): the app that placed the tool it runs (Settings > Path
passes the tool's name; an app's `terminal.open` with a tool's bare name as `command`), else the app that opened the terminal,
else (a command no app placed, opened by the OS) `<home>/data/_tools/<command>`. The folder is the app's own, shared by its
process part and its tools: a tool that keeps a draft or a config writes it under `$BOS_APP_DATA` (or `$XDG_CONFIG_HOME`).

**`exports.env` in `app.json`.** A package declares variables the OS gives every terminal session and every process it starts
while the package is installed:

```json
"exports": { "env": { "BOS_SERVICES_HOME": "." } }
```

- The value is a path inside the app's own data folder (`.` is the folder itself; a relative path with no `..`, no drive, no
  leading `/`). The OS sets the absolute path; it does not create it.
- The name is scoped to the app: `BOS_<ID>_<NAME>`, the id upper case with `-` as `_` (`my-app` exports `BOS_MY_APP_*`), upper
  case A-Z, 0-9 and `_`. A name the OS sets itself is refused at any id: `BATTALION_*`, `BOS_PATH`, `BOS_APP_*`, `BOS_OS_*`,
  `PATH`, `XDG_*` (`manifest::reserved_env`). The manifest check refuses the package (`exports.env: ...`).
- A name another installed app already exports (`my` may export `BOS_MY_APP_HOME`, and so may `my-app`) refuses the install,
  the update or the dev registration before anything is placed (`tools::check_clash`, like a tool name). Removing the other app
  frees the name.
- The person sees the exports with the permissions on the install prompt of a personal app (`PersonalOffer.envExports`), and
  `appenv::exports` lists them (by app). Read at each start: an install, update or removal applies to the next start, no restart.

### An app's process part (the worker)

Built in `crates/battalion-host/src/supervisor.rs` (names in `crates/battalion-app-api/src/runtime.rs`, `env`), in this order
(a later value wins):

1. Removed: `BATTALION_*` and every variable starting with one of the manifest's `envScrub` prefixes.
2. The manifest's `process.<platform>.env`; for a dev app, the env it was registered with.
3. Set:

| Variable | Value |
|---|---|
| `BATTALION_CONTRACT` | the contract version (1) |
| `BATTALION_APP_ID`, `BATTALION_APP_VERSION` | the app's id and the running version |
| `BATTALION_APP_DIR` | the installed version's package folder (read-only to the app) |
| `BATTALION_STATE_DIR` | the app's data folder: the manifest's `state.dir.<os>` when set, else `<home>/data/<id>` |
| `BATTALION_READY_FILE` | the file the process part writes when it is ready |
| `BATTALION_TOKEN_FILE` | `<home>/run/<id>/token`: the token for the capability server (section 2) |
| `BATTALION_UI_ORIGIN` | the page's origin (only when the manifest has a `ui`) |
| `BATTALION_OS_URL` | the capability server, `http://127.0.0.1:<port>` (when it runs) |
| `BOS_PATH`, `PATH` | the BattalionOS Path, and the Path in front of `PATH` |

The same values reach the library in the context JSON of `battalion_app_run` (`crates/battalion-app-api/src/abi.rs`). An install
`init` step gets `CONTRACT`, `APP_ID`, `APP_VERSION`, `APP_DIR`, `STATE_DIR`, `BOS_PATH`/`PATH` and the OS-ENV-1 variables only
(`crates/battalion-host/src/armory/install.rs`). The process part gets the OS-ENV-1 variables too (above). There is no `TERM` for a worker: it has no terminal.

### A tool found through `bos.tools`

`bos.tools` starts nothing: `tools.find` / `tools.list` answer where a tool is. For an `mcp` tool it also answers the `env` its
host must give the server, `launch_env`: `BOS_PATH` and the Path in front of `PATH`, nothing else. A program an app's process
part starts itself inherits the worker's environment (above, including `BATTALION_OS_URL` and `BATTALION_TOKEN_FILE`).

### A program in a BattalionOS terminal window

`Terminals::open` (`crates/battalion-host/src/terminal.rs`), for `terminal.open` (an app) and `os_terminal_open` (Settings > Path):

1. Removed: every `BATTALION_*` (so neither `BATTALION_HOME` nor the app's token reaches the program).
2. Set: `TERM=xterm-256color`, `COLORTERM=truecolor`.
3. The caller's `env` (an app's `terminal.open {env}`); refused with `bad-args`: any `BATTALION_*` name, `BOS_PATH`,
   `BOS_APP_DATA`, `PATH` in any case, a name that is not letters, digits and `_` (or starts with a digit), a value with NUL or
   over the size limit.
4. `BOS_PATH` and the Path in front of `PATH`.
5. OS-ENV-1: `BOS_APP_DATA`, `XDG_CONFIG_HOME` / `XDG_DATA_HOME` and the installed apps' `exports.env` (above).

It starts in `cwd`, default the person's home folder. Settings > Path passes no `env`: the tool runs from the person's command
shell (`%ComSpec% /d /k <tool>` on Windows; `sh`, then an interactive `$SHELL`, elsewhere), which stays open after it ends.

**`BOS_SERVICES_HOME`** is not an OS variable: the OS core names no app. The Services app declares it in its own manifest
(`"exports": {"env": {"BOS_SERVICES_HOME": "."}}`: its data folder, where its `client.json` is), so every terminal session and
every tool the OS starts gets it while Services is installed, including a Starbase CLI started from Settings > Path (in a sandbox
too: the value is the sandbox home's Services folder). Services also still passes it in `terminal.open {env}` when it opens the
Starbase CLI itself; that value wins. Without a Services that exports it (an older Services), a Starbase CLI from Settings >
Path gets no `BOS_SERVICES_HOME` and looks at `%LOCALAPPDATA%\SuperiorSoft\BattalionOS\data\services\client.json` (the default
home).

### Opening a Services instance in the Starbase CLI (BOS-TERM-3 contract)

Agreed between the Services app and WebServices' Starbase CLI. When Services opens the CLI for one instance ("Open in Starbase
CLI" on a StarbaseCMS service), the CLI opens straight into that instance's models. It never shows the "Where are your models"
picker (This folder / Add a server); the picker is only for a bare standalone `starbase tui`.

| What | Value | Who sets it, who reads it |
|---|---|---|
| argv (primary) | `starbase tui --target services:<target>/<service>`, e.g. `services:this-pc/starbase` | Services on every start route (`terminal.open`, and the console window of an OS without `bos.terminal`); the CLI reads it first |
| `BOS_SERVICES_TARGET` (fallback) | `<target>/<service>`; a leading `services:` is accepted | Services sets it on every route as well; the CLI uses it only when there is no `--target`. Argv wins. |
| `BOS_SERVICES_HOME` | the folder of Services' `client.json` | unchanged (above): how the CLI finds that Services |

If the CLI cannot connect to the named instance (Services not running, `client.json` missing or not owner-only, access refused,
the instance gone), it shows an error screen that names the target. It never falls back to the picker.

## 2. OS capabilities and the keystore from native code

**Who can call.** An app's process part, and its page. One loopback HTTP server per OS (`crates/battalion-host/src/caps.rs`):

- `POST <BATTALION_OS_URL>/v1/call` with `{cmd, args}` -> `{ok: true, value}` or `{ok: false, code, error}`;
- `GET <BATTALION_OS_URL>/v1/events?after=<seq>&waitMs=<ms>` -> `{seq, events: [{seq, kind, data}]}`;
- headers `X-Battalion-App: <id>` and `Authorization: Bearer <contents of BATTALION_TOKEN_FILE>`; a request with an `Origin`
  header, or a `Host` other than `127.0.0.1:<port>`, is refused;
- each call needs the manifest permission of its API (`session.state` needs none). The page reaches the same calls through
  `os_cap_call {cmd, args}` for the prefixes `keystore.`, `net.`, `schedule.`, `tools.`, `terminal.` (`@battalionos/app-api`:
  `bos.keystore`, `bos.net`, `bos.schedule`, ...).

There is no in-process function API: the library's ABI is `battalion_abi_version`, `battalion_app_run(context_json)` and
`battalion_app_stop`; the process part makes plain HTTP calls. The APIs (`crates/battalion-app-api/src/compat.rs`, declare them in
`requires`):

| API | Version | Permission | Calls |
|---|---|---|---|
| `bos.sidecar` | 1.0.0 | none | the process part, this server and its events |
| `bos.keystore` | 1.1.0 (1.0.0 still served) | `keystore` | `keystore.status`, `key {name, use: sign\|ssh}`, `public {name}`, `sign {name, data, comment}`, `ssh_sign {name, data}`, `value_put {name, value}`, `value_get {name}`, `remove {name}`, `list`, `unlock_prompt {reason?}` |
| `bos.ssh` | 1.1.0 | `ssh` | `ssh.key`, `ssh.exec`, `ssh.upload`, `ssh.download`, ... ([app-abi.md](../app-abi.md)) |
| `bos.net` | 1.2.0 | `network`, `login.window`, `net.user-origins` | `net.*` (1.2: `bodyFile`, `saveTo`) |
| `bos.schedule` | 1.0.0 | `schedule` | `schedule.*` |
| `bos.tools` | 1.0.0 | none | `tools.find {name}`, `tools.list` |
| `bos.terminal` | 1.1.0 (1.0.0 still served) | `terminal` | `terminal.open {command, args?, cwd?, title?, env?}` -> `{terminal, title}`, `terminal.close {terminal}`; 1.1 (OS-ENV-1): `BOS_APP_DATA`, `XDG_*` and the apps' `exports.env` in every session (section 1) |

Keystore names are scoped to the calling app; it never sees the passphrase or a private key. Details: [app-abi.md](../app-abi.md).

**A separate native program (a CLI in a terminal window, an MCP server through `bos.tools`): missing.** It has no identity and
no token of its own, and a terminal strips every `BATTALION_*`, so it cannot call the capability server or the keystore. What
exists instead: the app's process part (or page) makes the call on its behalf and hands the program what it needs through
`terminal.open {env, args}` or its own channel (the Services app does this: the Starbase CLI talks to Services' client channel
through `client.json`, and Services uses the keystore). Note: a child the process part starts itself inherits the worker's
`BATTALION_OS_URL` / `BATTALION_TOKEN_FILE` and so acts as the app; that is the app's choice, not a channel for other programs.

## 3. Run the terminal end to end in a sandbox

`scripts/bos-term-e2e.ps1` builds and starts a sandboxed dev BattalionOS (`scripts/bos-dev.ps1`: own identity, its own home,
HOME/USERPROFILE/APPDATA/LOCALAPPDATA in the sandbox, never the installed BattalionOS or ports 18990/18994), installs the
Starbase CLI, and drives the OS's own pages (WebView2 remote debugging on a port the browser picks, loopback only; no mouse or
keys to the desktop). With any starbase binary:

```
pwsh scripts/bos-term-e2e.ps1 -Starbase <path to starbase.exe>
```

A bare `.exe` goes into a folder the script adds to the sandbox's BattalionOS Path; a `starbase-cli-<v>-windows-x86_64.bosapp`
is installed as the tool app it is. Route (b), Settings > Path > "Open starbase in a terminal", always runs: the tool's usage
in a BattalionOS window, then `starbase tui` typed into the shell, the first screen, Down x2 moves the selection, a resize to
1300x820 redraws, `q` returns to the shell. Add route (a), Services > StarbaseCMS > "Open in Starbase CLI":

```
pwsh scripts/bos-term-e2e.ps1 -Starbase <starbase.exe | starbase-cli .bosapp> \
     -Services <services-<v>-windows-x86_64.bosapp> [-Catalog <services catalog.json>] [-OsTargetDir <cargo target>] [-Keep]
```

Services installs StarbaseCMS and PostgreSQL from `-Catalog` (default: the local repo's `test-catalog\local\catalog.json`, see the
Services repo's `docs/image-pipeline.md`) in the sandbox engine's own Docker namespace (`bos-<ns>-*`, never the names of
another engine); they are removed at the end unless `-Keep`. Results go to `<DevRoot>\results` (default
`%TEMP%\bos-term-e2e\results`): `results.json` (each check PASS/FAIL), screenshots of the OS's pages, each terminal's raw PTY
output (`*-pty.bin`, and `*-pty.txt` without escape codes) and the OS window list. `-DevRoot` must be on NTFS: the Starbase CLI
reads Services' `client.json` only when it is owner-only, which a FAT or exFAT drive cannot express. `-OsVersion` (default
0.2.18) is the version the dev OS reports, so a package with that `minOs` installs (`scripts/bos-dev.ps1 -OsVersion`).

**Known limits (BOS-TERM-2).** The dev OS's windows take the keyboard focus when they open: run it when nobody is typing at
the PC. The debugging port (BOS-TERM-3): a new sandbox on NTFS used to open none at all. The cause was
`--remote-debugging-port=0` (the browser picks): WebView2 had the flag on its browser command line but started no debugging
server (no listener, no `DevToolsActivePort`); the same sandbox with an explicit port listened at once. The drive was not the
cause. The script now picks a free loopback port itself. On a FAT or exFAT drive, client.json cannot be owner-only, so route
(a)'s check that the TUI reaches Services fails. On such a drive the script adds check (a2): the same client.json copied to an owner-only folder on NTFS, and
`starbase tui --target services:this-pc/starbase` with `BOS_SERVICES_HOME` set to it, in a terminal from Settings > Path.
Both "reaches" checks pass only when the TUI shows the instance's collections, not the picker. A package of another
version than the one installed is updated (Services) or removed and installed again (a tools-only app, which the OS
cannot update in place: its update tries to start the new version, "the app has no process part for this platform").

**An older OS (the console fallback).** `-BosDev <checkout>\scripts\bos-dev.ps1` runs another checkout's dev OS (a release tag
in its own worktree; give that checkout this bos-dev.ps1 when it needs `-OsVersion`), `-SkipPath` leaves out route (b) and
`-ConsoleFallback` checks route (a) on an OS without bos.terminal: Services starts `starbase tui --target ...` in a console
window of its own (a classic console or the PC's default terminal app; a screenshot of it is saved). The TUI then shows the
sandbox's own client.json path, which is how `BOS_SERVICES_HOME` is seen to arrive.

**What the TUI needs to open an instance through Services (BOS-TERM-2).** Each of these stopped it, in this order: the
Starbase CLI's access in Services (Services > Access; Services 0.4.6 turns it on from "Open in Starbase CLI"); the TUI
reading the process environment for Services (starbase-cli 0.1.1; before it, "no BattalionOS home is known"); the
service's manifest publishing its web port on loopback (the web `local` flag) and declaring `serviceTokens` and
`STARBASE_ADMIN_API=1`; and a StarbaseCMS image with the admin routes (WebServices rust-port e6be10f or later; an older
image answers `GET /api/v1/admin/collections` with 404).
