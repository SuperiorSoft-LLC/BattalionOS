# The BattalionOS Path (OS-BIN-1)

BattalionOS has its own search path for command-line tools, kept by the OS and the same for every app. Our own CLIs and MCP
servers ship on it. The OS core names no tool: an app ships its tools in its package, and the Armory puts them in place.

**Linux first.** The design is a Unix one: an FHS-style tree under the OS home, symbolic links, executable files, shebang
scripts, `:`-separated PATH values, `profile.d` snippets. Windows and macOS are mappings of it (noted where they differ).

## Layout

Everything is relative to the OS home `<home>` (`~/.local/share/BattalionOS` on Linux, `~/Library/Application Support/BattalionOS` on macOS, `%LOCALAPPDATA%\SuperiorSoft\BattalionOS`
on Windows, or `BATTALION_HOME`), so it moves with it. Names are lower case, without spaces.

```text
<home>/bin/<name>          the OS tools folder, first on the BattalionOS Path: a relative symbolic link ../lib/<app>/<file>
                           (Windows: see "On Windows" below)
<home>/lib/<app>/<file>    each package's real tool files, copied from the package as laid out there, mode 755
<home>/etc/tools.json      the OS's own record of who placed each tool: {name: {app, version, file, target}}
<home>/share/              data the OS shares between apps
```

```text
BOS_PATH = <home>/bin : your folders (Settings > Path, os.json path.folders, in order)      (';' on Windows)
```

## On Windows

Windows is a full platform, mapped onto the same tree. A tool is a file Windows can start: `.exe`, `.com`, `.cmd`, `.bat` or
`.ps1`, given in `files.windows` (or `files.windows-x86_64`), or as `exec` when that already is one. A tool whose only file is an
ELF binary or a shebang script is left out on Windows (the app still installs).

| Tool file | Entry in `<home>\bin` | Runs from |
|---|---|---|
| `.exe`, `.com` | `<name>.exe`, a hard link to the real file in `lib\<app>\` | cmd, PowerShell, and any program that starts a bare name through `CreateProcess` (Rust's `Command`, .NET, Node) |
| `.cmd`, `.bat` | `<name>.cmd`, a shim that `call`s the real file | cmd and PowerShell (by `PATHEXT`); a batch file uses `call <name>`, as for any `.cmd` |
| `.ps1` | `<name>.cmd`, a shim that runs it with Windows PowerShell (no profile, its execution policy bypassed) | cmd and PowerShell |

Shims quote the real file's path, so a home with spaces works (`...\BattalionOS Files\...`). They pass every argument as typed
(`%*`) and hand back the tool's exit code (`%errorlevel%`, `$LASTEXITCODE`). A program that starts a script tool itself through
`CreateProcess` (which looks for `.exe` only) should start `cmd /c <name>`, or `tools.find`'s `target`.

## Where it applies

- **Every process the OS starts** gets `BOS_PATH`, and has it in front of its `PATH`: an app's process part (its worker), an
  install's `init`, and whatever they start in turn. A tool on the Path runs by its bare name (`starbase status`), with no setup.
- **A change in Settings applies to the next process the OS starts**, with no restart. A process already running keeps the
  environment it started with.
- **Terminals the OS did not open** see nothing of it, unless the person turns on "Also make these available in outside
  terminals" (below).

## Ship a tool in your app

Add a `cli` list to `app.json` ([create.md](create.md)). The Linux file is the primary one; the others are optional overrides:

```json
{
  "cli": [
    { "name": "starbase", "exec": "bin/starbase", "files": { "windows": "bin/starbase.exe", "macos-aarch64": "bin/starbase-macos" } },
    { "name": "starbase-mcp", "exec": "bin/starbase-mcp.sh" }
  ]
}
```

| Field | Required | Meaning |
|---|---|---|
| `name` | yes | The command people type. Follows the app `id` rule (lower case, digits, `-`), once per manifest. |
| `exec` | one of `exec`, `files` | The primary file, the Linux one: an ELF binary or a shebang script (`#!/bin/sh`). Used on every platform without an override (macOS runs a shebang script as is). |
| `files` | one of `exec`, `files` | Overrides: a platform key (`windows-x86_64`, `macos-aarch64`) or an OS alone (`windows`, `macos`) to a file in the package. The platform key wins over the OS. |
| `kind` | no | `cli` (the default): a command people and programs run. `mcp`: an MCP server that hosts and agents start (see [MCP servers](#mcp-servers)). |
| `transport` | no, `mcp` only | How a host talks to the server. `stdio` (the default and the only one today): the host starts the program and speaks MCP over its stdin and stdout. |
| `args` | no, `mcp` only | The arguments the server is started with. A `cli` entry with `transport` or `args` is refused. |

A platform with no file has no such tool (the app still installs). Paths are relative to the package root, with no `..`. The OS
makes the copied file executable, so a package need not keep the mode bits. A tool is one file: one that needs files beside it
should find them itself (a script naming its app's folder, say).

## Tool-only packages

A package may hold tools and nothing else: no `ui`, no `process`. A stand-alone CLI or an MCP server is shipped this way.

```json
{ "manifest": 1, "id": "starbase-cli", "name": "Starbase CLI", "version": "1.0.0", "contract": { "min": 1, "max": 1 },
  "cli": [ { "name": "starbase", "exec": "bin/starbase", "files": { "windows": "bin/starbase.exe" } } ] }
```

- It installs, updates, rolls back and is removed like any app, and is listed in the Armory and in Settings > Path.
- It has no window and no process: no desktop icon and no Start entry (`toolOnly` in `os_list_apps`).
- It needs a file for the platform it is installed on (`exec`, or a matching `files` entry). With none, and no `ui` or
  `process`, there is nothing to run and the manifest is refused. A package with none of the three is refused everywhere.
- `bos-pack` packs for Windows and Android by default. A package with Windows files only (no `exec`) is packed with
  `--platforms windows-x86_64`.

**What the Armory does**

| Armory action | `lib/<app>/` and `bin/` |
|---|---|
| Install | each tool's file copied to `lib/<app>/<file>`, then `bin/<name>` linked to it (`bin/<name>.cmd` on Windows) |
| Update | the old version's files and entries out, the new version's in (also when an update rolls itself back) |
| Rollback | the previous version's tools back |
| Remove | the app's entries and `lib/<app>/` taken out |

- **A name clash is refused.** When another installed app already ships a tool of that name, the install (or update) stops
  before anything is placed: "the command 'starbase' is already provided by app 'x'; remove that app first, or ask the app's
  maker to rename its command".
- A tool file the manifest names but the package lacks refuses the install the same way.
- At start, and after the Armory recovers an interrupted action, `lib/` and `bin/` are brought back in line with every app's
  current version.
- A tool that is running while it is replaced (Windows keeps a running program's file) is renamed aside and deleted later.

## MCP servers

Our own MCP servers ship the same way as our CLIs: a `cli` entry with `"kind": "mcp"`. The Armory places it like any tool (in
`lib/<app>/`, linked from `bin/`), so it also runs by its bare name, and the OS records its kind, transport and args.

```json
{ "cli": [ { "name": "example-mcp", "kind": "mcp", "transport": "stdio", "args": ["--stdio"],
             "exec": "bin/example-mcp", "files": { "windows": "bin/example-mcp.exe" } } ] }
```

A host or an agent asks `tools.list {kind: "mcp"}` and gets, for each server, everything it needs to start it:

```json
{ "name": "example-mcp", "kind": "mcp", "transport": "stdio", "app": "example",
  "command": "<home>/lib/example/bin/example-mcp", "args": ["--stdio"],
  "env": { "BOS_PATH": "<home>/bin:...", "PATH": "<home>/bin:...:<the PATH it would have had>" },
  "path": "<home>/bin/example-mcp", "target": "<home>/lib/example/bin/example-mcp", "dir": "<home>/bin", "shadowed": false }
```

- `command` is the resolved program: the real file under `lib/<app>/`. On Windows an `.exe` or a `.cmd`/`.bat` is started itself
  (as Rust's `Command` and cross-spawn do), and a `.ps1` through Windows PowerShell (`powershell.exe ... -File <file>`, its args
  after it).
- `args` are the manifest's (after the PowerShell ones for a `.ps1`).
- `env` is set on top of the host's own environment: `BOS_PATH`, and the BattalionOS Path in front of `PATH` (named `Path` on
  Windows), so the server finds our other tools by name.

Start `command` with `args` and `env`, and speak MCP over its stdin and stdout.

## Find a tool from an app (`bos.tools` 1.0.0)

No permission is needed. From the process part (the capability server, [app-abi.md](../app-abi.md)) or the page:

| Call | Answer |
|---|---|
| `tools.find {name}` | `{name, path, dir, app?, target?, shadowed, kind}` (and, for an MCP server, `transport`, `command`, `args`, `env`): the tool a process the OS starts runs for that bare name (the first match on the Path); `target` is the real file under `lib/<app>/`; `not_found` when there is none |
| `tools.list {kind?}` | `{path: [folder...], tools: [...]}`: every tool, folder by folder (`kind`: only `cli` or only `mcp`); `shadowed` = an earlier folder has the same name. A tool in one of your own folders is `cli`. |

In `@battalionos/app-api`: `await bos.tools.find("starbase")` (a `Tool` or `null`), `await bos.tools.list()` and
`await bos.tools.list({ kind: "mcp" })`. Declare it like
any API: `"requires": [{"api": "bos.tools", "version": "1.0.0"}]`.

A bare name matches a file with an execute bit (Unix), or a name plus an extension in `PATHEXT` (Windows: the `.exe` links and
the `.cmd` shims).

## Settings > Path

- Each folder of the Path in order, with its tools and the app that placed each. The OS tools folder is always first.
- Add, remove and move your own folders. A folder must be a full path that exists on this device. Changes apply at once.
- **Also make these available in outside terminals** (off by default). On: the OS adds ONE entry, the OS tools folder, for
  terminals you open yourself. Off: it is taken out. Nothing else of yours is changed. Uninstalling BattalionOS takes it out
  (the installer runs `BattalionOS --remove-user-path`).
  - Linux: one snippet, `battalionos-path.sh`, that puts `BOS_PATH` in front of `PATH` once. A system install (running as root)
    writes it to `/etc/profile.d`; a user install to `~/.profile.d`, and when `~/.profile` does not source that folder yet, adds a
    marked block that does (taken out again with the snippet when nothing else is in the folder).
  - macOS: the same as a user install on Linux, with `~/.zprofile` (zsh) as the profile.
  - Windows: the user PATH, `HKCU\Environment\Path`, then the `WM_SETTINGCHANGE` broadcast so new terminals see it.
  - Android: none; apps reach tools through `bos.tools` only.

The settings are os.json `path` (the OS settings file):

```json
{ "path": { "folders": ["/srv/tools"], "outsideTerminals": false } }
```
