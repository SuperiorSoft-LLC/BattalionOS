# The BattalionOS Path (OS-BIN-1)

BattalionOS has its own search path for command-line tools, kept by the OS and the same for every app. Our own CLIs and MCP
servers ship on it. The OS core names no tool: an app ships its tools in its package, and the Armory puts them in place.

```text
BattalionOS Path = [ <home>/bin   (the OS tools folder: always first, never removed)
                   , your folders (Settings > Path, os.json path.folders, in order) ]
```

`<home>` is the BattalionOS data folder (`%LOCALAPPDATA%\SuperiorSoft\BattalionOS` on Windows, `~/.local/share/BattalionOS`
elsewhere, or `BATTALION_HOME`), so the OS tools folder moves with it.

## Where it applies

- **Every process the OS starts** gets the Path in front of its `PATH`: an app's process part (its worker), an install's
  `init`, and whatever they start in turn. A tool on the Path runs by its bare name (`starbase status`), with no setup.
- **A change in Settings applies to the next process the OS starts**, with no restart. A process already running keeps the
  `PATH` it started with.
- **Terminals the OS did not open** see nothing of it, unless the person turns on "Also make these available in outside
  terminals" (below).

## Ship a tool in your app

Add a `cli` list to `app.json` ([create.md](create.md)):

```json
{
  "cli": [
    { "name": "starbase", "files": { "windows-x86_64": "bin/starbase.exe", "linux-x86_64": "bin/starbase", "macos-aarch64": "bin/starbase" } },
    { "name": "starbase-mcp", "exec": "bin/starbase-mcp.cmd" }
  ]
}
```

| Field | Required | Meaning |
|---|---|---|
| `name` | yes | The command people type. Follows the app `id` rule (lower case, digits, `-`), once per manifest. |
| `files` | one of `files`, `exec` | Per platform key (`windows-x86_64`, `linux-x86_64`, `macos-aarch64`, ...): the tool's file in the package. |
| `exec` | one of `files`, `exec` | One file for every platform (a script, say). `files` wins for a platform it names. |

A platform with neither has no such tool (the app still installs). Paths are relative to the package root, with no `..`.

**What the Armory does**

| Armory action | The OS tools folder |
|---|---|
| Install | each tool copied to `<home>/bin/<name><ext>` (the extension of the package file: `.exe`, `.cmd`; none for a file without one), marked executable on Unix |
| Update | the old version's tools out, the new version's in (also when an update rolls itself back) |
| Rollback | the previous version's tools back |
| Remove | the app's tools taken out |

- **A name clash is refused.** When another installed app already ships a tool of that name, the install (or update) stops
  before anything is placed: "the command 'starbase' is already provided by app 'x'; remove that app first, or ask the app's
  maker to rename its command".
- A tool file the manifest names but the package lacks refuses the install the same way.
- Who placed each tool is kept in `<home>/tools.json` (`{name: {app, version, file}}`). At start, and after the Armory recovers
  an interrupted action, the folder is brought back in line with every app's current version.
- A tool that is running while it is replaced (Windows keeps a running program's file) is renamed aside and deleted later.

## Find a tool from an app (`bos.tools` 1.0.0)

No permission is needed. From the process part (the capability server, [app-abi.md](../app-abi.md)) or the page:

| Call | Answer |
|---|---|
| `tools.find {name}` | `{name, path, dir, app?, shadowed}`: the tool a process the OS starts runs for that bare name (the first match on the Path); `not_found` when there is none |
| `tools.list` | `{path: [folder...], tools: [{name, path, dir, app?, shadowed}]}`: every tool, folder by folder; `shadowed` = an earlier folder has the same name |

In `@battalionos/app-api`: `await bos.tools.find("starbase")` (a `Tool` or `null`) and `await bos.tools.list()`. Declare it like
any API: `"requires": [{"api": "bos.tools", "version": "1.0.0"}]`.

On Windows a bare name matches the extensions in `PATHEXT` (`.com`, `.exe`, `.bat`, `.cmd` by default); elsewhere a file with an
execute bit.

## Settings > Path

- Each folder of the Path in order, with its tools and the app that placed each. The OS tools folder is always first.
- Add, remove and move your own folders. A folder must be a full path that exists on this device. Changes apply at once.
- **Also make these available in outside terminals** (off by default). On: the OS adds ONE entry, the OS tools folder, to
  your user PATH, so a terminal you open yourself finds the tools too. Off: that entry is taken out. Nothing else of your PATH is
  ever changed. Uninstalling BattalionOS takes the entry out (the installer runs `BattalionOS --remove-user-path`).
  - Windows: `HKCU\Environment\Path`, then the `WM_SETTINGCHANGE` broadcast so new terminals see it.
  - Linux and macOS: a marked block in `~/.profile` (`# >>> BattalionOS Path >>>` ... `# <<< BattalionOS Path <<<`).
  - Android: no user PATH; apps reach tools through `bos.tools` only.

The settings are os.json `path`:

```json
{ "path": { "folders": ["D:\\tools"], "outsideTerminals": false } }
```
