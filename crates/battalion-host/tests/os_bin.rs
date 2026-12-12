// SPDX-License-Identifier: MPL-2.0
//! OS-BIN-1 sandboxed-HOME proof: a package with a `cli` entry installs into the OS tools folder; `tools.find` resolves it; a
//! process the OS starts (another app's `init`) runs it by its bare name; update and rollback swap it; a second app shipping
//! the same command is refused; remove takes it out; the Settings view shows it with its app. Temp homes only: nothing here
//! reads or writes the person's PATH or registry.

use battalion_host::armory::remove::RemoveOptions;
use battalion_host::armory::{Armory, ArmoryError, FolderOptions, Settings};
use battalion_host::caps::{Caller, Dispatch, Events};
use battalion_host::supervisor::{platform_key, Settings as SupSettings};
use battalion_host::tools::{self, ToolsCap};
use battalion_host::Paths;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

struct World {
    root: PathBuf,
    /// Removes the whole scratch folder (root sits inside it) when the world is dropped.
    _dir: common::TestDir,
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        // A space in the OS home, as in the owner's own ("BattalionOS Files"): every launcher must cope with it.
        let dir = common::TestDir::new(&format!("bos-osbin-{name}"));
        let root = dir.join("BattalionOS Files").join("os");
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { root, paths, _dir: dir }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        let st = Settings { init_timeout_ms: 30_000, ..Settings::default() };
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", st, Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
}

fn yes() -> FolderOptions {
    FolderOptions { allow_unsigned: true, replace_catalog: true }
}

/// The script file name and body of a tool that prints `text` (a `.cmd` on Windows, a shell script elsewhere).
fn script(name: &str, body_win: &str, body_unix: &str) -> (String, String) {
    if cfg!(windows) {
        (format!("{name}.cmd"), format!("@echo off\r\n{body_win}\r\n"))
    } else {
        (name.to_string(), format!("#!/bin/sh\n{body_unix}\n"))
    }
}

fn write_exec(p: &Path, body: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// An unpacked app folder `id`@`version` whose `cli` ships command `cmd` printing `says` (per-platform `files`).
fn tool_app(w: &World, folder: &str, id: &str, version: &str, cmd: &str, says: &str) -> PathBuf {
    let dir = w.root.join(folder);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>tools</h1>").unwrap();
    let (file, body) = script(cmd, &format!("echo {says}"), &format!("echo {says}"));
    write_exec(&dir.join("tools").join(&file), &body);
    let m = json!({"manifest":1,"id":id,"name":"Tool maker","version":version,"contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "cli":[{"name": cmd, "files": { platform_key(): format!("tools/{file}") }}]});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

/// An app whose `init` runs `cmd` by its bare name and writes what it printed into its state folder (`ran.txt`).
fn runner_app(w: &World, id: &str, cmd: &str) -> PathBuf {
    let dir = w.root.join(format!("runner-{id}"));
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>runner</h1>").unwrap();
    let (file, body) = script(
        "run",
        &format!("call {cmd} > \"%BATTALION_STATE_DIR%\\ran.txt\"\r\necho %BOS_PATH%> \"%BATTALION_STATE_DIR%\\bos-path.txt\""),
        &format!("{cmd} > \"$BATTALION_STATE_DIR/ran.txt\"\nprintf %s \"$BOS_PATH\" > \"$BATTALION_STATE_DIR/bos-path.txt\""),
    );
    write_exec(&dir.join("bin").join(&file), &body);
    let m = json!({"manifest":1,"id":id,"name":"Runner","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "init":{"exec": format!("bin/{file}")}});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

/// Start `line` in the system shell the way the OS starts every process: `process::spawn` with the environment the OS builds
/// (`tools::apply_to_env`: BOS_PATH, and the BattalionOS Path in front of PATH). Answers what it printed.
fn run_like_the_os(w: &World, line: &str) -> String {
    let mut env: Vec<(String, String)> = Vec::new();
    tools::apply_to_env(&w.paths, &mut env);
    let out = w.root.join("spawn-out.txt");
    let _ = std::fs::remove_file(&out);
    let (exe, args): (PathBuf, Vec<std::ffi::OsString>) = if cfg!(windows) {
        let bat = w.root.join("spawn-line.cmd");
        std::fs::write(&bat, format!("@{line} > \"{}\"\r\n", out.display())).unwrap();
        (bat, vec![])
    } else {
        (PathBuf::from("/bin/sh"), vec!["-c".into(), format!("{line} > '{}'", out.display()).into()])
    };
    let log = w.root.join("spawn.log");
    let mut sp = battalion_host::process::spawn(&battalion_host::process::Spec { exe: &exe, args, cwd: &w.root, env: &env, env_remove: &[], log: &log, rotate: None, stdin_piped: false }).unwrap();
    assert!(sp.child.wait().unwrap().success(), "{line}: {}", std::fs::read_to_string(&log).unwrap_or_default());
    std::fs::read_to_string(&out).unwrap_or_default()
}

/// The real file the tool runs (under lib/<app>/), read through `tools.find`'s `target`.
fn tool_text(w: &World, cmd: &str) -> String {
    let t = tools::find(&w.paths, cmd).unwrap_or_else(|| panic!("{cmd} is on the BattalionOS Path"));
    std::fs::read_to_string(t.target.expect("a tool of the OS tools folder names its real file")).unwrap()
}

#[test]
fn os_bin_1_a_cli_tool_installs_resolves_runs_by_bare_name_swaps_and_goes() {
    let w = World::new("e2e");
    let a = w.armory();

    // install: the tool lands in the OS tools folder, owned by its app
    a.install_from_path(&tool_app(&w, "maker", "tool-maker", "1.0.0", "hello-tool", "hello-v1"), &yes()).unwrap();
    let t = tools::find(&w.paths, "hello-tool").expect("installed tool is found");
    assert_eq!(PathBuf::from(&t.dir), w.paths.bin());
    assert_eq!(t.app.as_deref(), Some("tool-maker"));
    assert!(tool_text(&w, "hello-tool").contains("hello-v1"));
    // the layout: the real file under lib/<app>/ (as in the package), the bin entry a link (Unix) or a .cmd shim (Windows)
    let (file, _) = script("hello-tool", "", "");
    let real = w.paths.lib_dir("tool-maker").unwrap().join("tools").join(&file);
    assert!(real.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let link = w.paths.bin().join("hello-tool");
        assert_eq!(std::fs::read_link(&link).unwrap(), PathBuf::from("../lib/tool-maker/tools/hello-tool"));
        assert!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o111 != 0, "executable");
    }
    #[cfg(windows)]
    assert!(std::fs::read_to_string(w.paths.bin().join("hello-tool.cmd")).unwrap().contains(r"..\lib\tool-maker\tools\hello-tool.cmd"));

    // the capability (bos.tools): any app, no permission, from a process part or a page
    let d = Dispatch::new(vec![Arc::new(ToolsCap::new(w.paths.clone()))], Events::new(8));
    let caller = Caller { id: "any-app".into(), permissions: vec![], user: battalion_host::UserId::owner() };
    let found = d.call(&caller, "tools.find", &json!({"name": "hello-tool"})).unwrap();
    assert_eq!(found["app"], "tool-maker");
    assert_eq!(d.page_call(&caller, "tools.find", &json!({"name": "nope"})).unwrap_err().code, "not_found");
    let listed = d.call(&caller, "tools.list", &json!({})).unwrap();
    assert_eq!(listed["path"][0], w.paths.bin().display().to_string());
    assert!(listed["tools"].as_array().unwrap().iter().any(|t| t["name"] == "hello-tool"));

    // a process the OS starts runs it by its bare name: started the OS's own way (process::spawn + the OS environment), and as
    // another app's init (BOS-LINUX-EXEC-1: an unpacked package keeps its init runnable)
    assert!(run_like_the_os(&w, "hello-tool").contains("hello-v1"));
    a.install_from_path(&runner_app(&w, "runner", "hello-tool"), &yes()).unwrap();
    let ran = std::fs::read_to_string(w.paths.data_dir("runner").unwrap().join("ran.txt")).unwrap();
    assert!(ran.contains("hello-v1"), "the init ran the tool by bare name: {ran:?}");

    // update swaps it
    a.install_from_path(&tool_app(&w, "maker", "tool-maker", "1.1.0", "hello-tool", "hello-v2"), &yes()).unwrap();
    assert!(tool_text(&w, "hello-tool").contains("hello-v2"));
    assert_eq!(tools::records(&w.paths)["hello-tool"].version, "1.1.0");

    // rollback swaps it back
    a.rollback("tool-maker").unwrap();
    assert!(tool_text(&w, "hello-tool").contains("hello-v1"));
    assert_eq!(tools::records(&w.paths)["hello-tool"].version, "1.0.0");

    // another app shipping the same command is refused, with nothing installed
    let e = a.install_from_path(&tool_app(&w, "rival", "rival-app", "1.0.0", "hello-tool", "rival"), &yes()).unwrap_err();
    assert!(matches!(e, ArmoryError::Tools(ref m) if m.contains("hello-tool") && m.contains("tool-maker")), "{e}");
    assert!(battalion_host::state::Current::load(&w.paths.current_json("rival-app").unwrap()).unwrap().is_none());
    assert!(tool_text(&w, "hello-tool").contains("hello-v1"), "the owner's tool is untouched");

    // the Settings Path page shows the OS tools folder first, the tool and its app
    let v = tools::view(&w.paths);
    assert!(v.folders[0].os && !v.outside_terminals);
    assert!(v.folders[0].tools.iter().any(|t| t.name == "hello-tool" && t.app.as_deref() == Some("tool-maker")));

    // remove takes it out
    a.remove("tool-maker", &RemoveOptions::default()).unwrap();
    assert!(tools::find(&w.paths, "hello-tool").is_none());
    assert!(!tools::records(&w.paths).contains_key("hello-tool"));
    assert!(!w.paths.lib_dir("tool-maker").unwrap().exists(), "lib/<app> goes with its last tool");
    assert!(w.paths.etc().join("tools.json").is_file());
    // and the rival installs now that the name is free
    a.install_from_path(&tool_app(&w, "rival", "rival-app", "1.0.0", "hello-tool", "rival"), &yes()).unwrap();
    assert_eq!(tools::find(&w.paths, "hello-tool").unwrap().app.as_deref(), Some("rival-app"));
}

#[test]
fn os_bin_1_a_tool_file_missing_from_the_package_refuses_the_install() {
    let w = World::new("missing");
    let dir = tool_app(&w, "maker", "tool-maker", "1.0.0", "hello-tool", "x");
    std::fs::remove_dir_all(dir.join("tools")).unwrap();
    let e = w.armory().install_from_path(&dir, &yes()).unwrap_err();
    assert!(matches!(e, ArmoryError::Tools(_)), "{e}");
    assert!(tools::records(&w.paths).is_empty());
}

#[test]
fn os_bin_1_a_persons_folder_follows_the_os_tools_folder_and_applies_to_the_next_start() {
    let w = World::new("folders");
    let mine = w.root.join("my-tools");
    let (file, body) = script("mine", "echo mine", "echo mine");
    write_exec(&mine.join(&file), &body);
    tools::set_folders(&w.paths, &[mine.display().to_string()]).unwrap();
    // no restart: the next process the OS starts gets it, and BOS_PATH
    assert!(run_like_the_os(&w, "mine").contains("mine"));
    let bos = run_like_the_os(&w, if cfg!(windows) { "echo %BOS_PATH%" } else { "printf %s \"$BOS_PATH\"" });
    assert_eq!(std::env::split_paths(bos.trim()).collect::<Vec<_>>(), vec![w.paths.bin(), mine.clone()], "BOS_PATH reaches the process, in PATH syntax");
    if !cfg!(windows) {
        return;
    }
    w.armory().install_from_path(&runner_app(&w, "runner", "mine"), &yes()).unwrap();
    let ran = std::fs::read_to_string(w.paths.data_dir("runner").unwrap().join("ran.txt")).unwrap();
    assert!(ran.contains("mine"), "{ran:?}");
    let bos = std::fs::read_to_string(w.paths.data_dir("runner").unwrap().join("bos-path.txt")).unwrap();
    assert_eq!(std::env::split_paths(bos.trim()).collect::<Vec<_>>(), vec![w.paths.bin(), mine.clone()], "BOS_PATH reaches the process, in PATH syntax");
    assert_eq!(tools::view(&w.paths).folders.len(), 2);
}

/// Windows is a first-class platform: a `.cmd`, a `.ps1` and an `.exe` tool, installed under a home with a space in it, run by their
/// bare names from cmd (batch), from PowerShell (exit codes in `$LASTEXITCODE`), and from a program that starts a bare name through
/// `CreateProcess` (Rust's `Command`, as an app's process part would): that one finds `.exe` entries only, so a program gets a hard
/// link in bin/, not a shim. Arguments with spaces and exit codes pass through the shims.
#[cfg(windows)]
#[test]
fn os_bin_1_windows_launchers_work_in_cmd_powershell_and_os_processes() {
    let w = World::new("win");
    let dir = w.root.join("win-tools");
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::create_dir_all(dir.join("tools")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>win</h1>").unwrap();
    std::fs::write(dir.join("tools/greet.cmd"), "@echo off\r\necho greet [%~1]\r\nexit /b 7\r\n").unwrap();
    std::fs::write(dir.join("tools/psgreet.ps1"), "Write-Output \"ps [$($args[0])]\"\r\nexit 5\r\n").unwrap();
    let sys = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join("System32");
    std::fs::copy(sys.join("hostname.exe"), dir.join("tools/host-name.exe")).unwrap();
    let m = json!({"manifest":1,"id":"win-tools","name":"Win tools","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "cli":[
            {"name":"greet","exec":"tools/greet.sh","files":{"windows":"tools/greet.cmd"}},
            {"name":"psgreet","exec":"tools/psgreet.sh","files":{"windows":"tools/psgreet.ps1"}},
            {"name":"host-name","exec":"tools/host-name","files":{"windows":"tools/host-name.exe"}}]});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    w.armory().install_from_path(&dir, &yes()).unwrap();
    assert!(w.paths.root().display().to_string().contains("BattalionOS Files"));
    assert!(w.paths.bin().join("greet.cmd").is_file() && w.paths.bin().join("psgreet.cmd").is_file() && w.paths.bin().join("host-name.exe").is_file());
    let host = std::env::var("COMPUTERNAME").unwrap_or_default().to_ascii_lowercase();

    let mut env: Vec<(String, String)> = Vec::new();
    tools::apply_to_env(&w.paths, &mut env);
    let run = |exe: &Path, args: &[&str]| -> String {
        let log = w.root.join("launch.log");
        let _ = std::fs::remove_file(&log);
        let mut sp = battalion_host::process::spawn(&battalion_host::process::Spec { exe, args: args.iter().map(Into::into).collect(), cwd: &w.root, env: &env, env_remove: &[], log: &log, rotate: None, stdin_piped: false }).unwrap();
        sp.child.wait().unwrap();
        std::fs::read_to_string(&log).unwrap_or_default()
    };

    // cmd (a batch file the OS starts): `call` each shim, as batch files do
    let bat = w.root.join("from-cmd.cmd");
    std::fs::write(&bat, "@echo off\r\ncall greet \"a b\"\r\necho code=%errorlevel%\r\ncall psgreet \"c d\"\r\necho code=%errorlevel%\r\nhost-name\r\n").unwrap();
    let out = run(&bat, &[]);
    assert!(out.contains("greet [a b]") && out.contains("code=7"), "cmd, .cmd tool: {out}");
    assert!(out.contains("ps [c d]") && out.contains("code=5"), "cmd, .ps1 tool: {out}");
    assert!(out.to_ascii_lowercase().contains(&host), "cmd, .exe tool: {out}");

    // Windows PowerShell (and PowerShell 7 when it is installed)
    let script = "greet 'a b'; Write-Output ('code=' + $LASTEXITCODE); psgreet 'c d'; Write-Output ('code=' + $LASTEXITCODE); host-name";
    let mut shells = vec![sys.join(r"WindowsPowerShell\v1.0\powershell.exe")];
    if let Ok(o) = std::process::Command::new("where.exe").arg("pwsh").output() {
        if let Some(p) = String::from_utf8_lossy(&o.stdout).lines().next().filter(|l| !l.trim().is_empty()) {
            shells.push(PathBuf::from(p.trim()));
        }
    }
    for sh in &shells {
        let out = run(sh, &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", script]);
        assert!(out.contains("greet [a b]") && out.contains("code=7"), "{}, .cmd tool: {out}", sh.display());
        assert!(out.contains("ps [c d]") && out.contains("code=5"), "{}, .ps1 tool: {out}", sh.display());
        assert!(out.to_ascii_lowercase().contains(&host), "{}, .exe tool: {out}", sh.display());
    }

    // a program starting a bare name through CreateProcess (Rust's Command searches the PATH it is given, for `<name>.exe`)
    let mut c = std::process::Command::new("host-name");
    for (k, v) in &env {
        c.env(k, v);
    }
    let o = c.output().expect("host-name.exe is found by its bare name through the BattalionOS Path");
    assert!(String::from_utf8_lossy(&o.stdout).to_ascii_lowercase().contains(&host));
    // tools.find answers the entry and the real file for each
    for (name, entry) in [("greet", "greet.cmd"), ("psgreet", "psgreet.cmd"), ("host-name", "host-name.exe")] {
        let t = tools::find(&w.paths, name).unwrap();
        assert!(t.path.ends_with(entry), "{t:?}");
        assert!(t.target.as_deref().is_some_and(|p| Path::new(p).is_file()), "{t:?}");
    }

    // remove: the hard link and the shims go, and lib/<app> with them
    w.armory().remove("win-tools", &RemoveOptions::default()).unwrap();
    assert!(!w.paths.bin().join("host-name.exe").exists() && !w.paths.bin().join("greet.cmd").exists());
    assert!(!w.paths.lib_dir("win-tools").unwrap().exists());
}

/// OS-CLI-ONLY-1: a package with only `cli` entries (no `ui`, no `process`) installs, is listed as tool-only, resolves through
/// `tools.find` and Settings > Path, runs by its bare name, and uninstall removes it.
#[test]
fn os_cli_only_1_a_tool_only_package_installs_resolves_and_uninstalls() {
    let w = World::new("cli-only");
    let a = w.armory();
    let dir = w.root.join("only-tools");
    let (file, body) = script("lone-tool", "echo lone", "echo lone");
    write_exec(&dir.join("tools").join(&file), &body);
    let m = json!({"manifest":1,"id":"only-tools","name":"Only tools","version":"1.0.0","contract":{"min":1,"max":1},
        "cli":[{"name":"lone-tool","files":{ platform_key(): format!("tools/{file}") }}]});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    a.install_from_path(&dir, &yes()).unwrap();

    let listed = a.installed().unwrap();
    assert!(listed.len() == 1 && listed[0].id == "only-tools" && listed[0].tool_only, "{listed:?}");
    let d = Dispatch::new(vec![Arc::new(ToolsCap::new(w.paths.clone()))], Events::new(8));
    let caller = Caller { id: "any-app".into(), permissions: vec![], user: battalion_host::UserId::owner() };
    assert_eq!(d.call(&caller, "tools.find", &json!({"name": "lone-tool"})).unwrap()["app"], "only-tools");
    assert!(tools::view(&w.paths).folders[0].tools.iter().any(|t| t.name == "lone-tool" && t.app.as_deref() == Some("only-tools")));
    assert!(run_like_the_os(&w, "lone-tool").contains("lone"));

    a.remove("only-tools", &RemoveOptions::default()).unwrap();
    assert!(a.installed().unwrap().is_empty());
    assert!(tools::find(&w.paths, "lone-tool").is_none());
    assert!(!w.paths.lib_dir("only-tools").unwrap().exists());
}

/// FIX-TOOL-UPDATE-1: a tool-only package (no process part, no page) at `version` whose `cmd` prints `says`.
fn only_tools_app(w: &World, id: &str, version: &str, cmd: &str, says: &str) -> PathBuf {
    let dir = w.root.join(format!("only-{id}-{version}"));
    let _ = std::fs::remove_dir_all(&dir);
    let (file, body) = script(cmd, &format!("echo {says}"), &format!("echo {says}"));
    write_exec(&dir.join("tools").join(&file), &body);
    let m = json!({"manifest":1,"id":id,"name":"Only tools","version":version,"contract":{"min":1,"max":1},
        "cli":[{"name":cmd,"files":{ platform_key(): format!("tools/{file}") }}]});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

/// FIX-TOOL-UPDATE-1 (QA-E2E-1 item 2, starbase-cli 0.1.0 -> 0.1.1): updating a tool-only package switches the version and
/// points the OS tools folder at the new one; nothing is started (it has nothing to start), so no "no process part" failure.
#[test]
fn fix_tool_update_1_a_tool_only_package_updates_and_the_bin_path_follows() {
    let w = World::new("tool-update");
    let a = w.armory();
    a.install_from_path(&only_tools_app(&w, "only-tools", "1.0.0", "lone-tool", "lone-v1"), &yes()).unwrap();
    assert!(run_like_the_os(&w, "lone-tool").contains("lone-v1"));

    a.install_from_path(&only_tools_app(&w, "only-tools", "1.1.0", "lone-tool", "lone-v2"), &yes()).expect("a tool-only update succeeds");
    let cur = battalion_host::state::Current::load(&w.paths.current_json("only-tools").unwrap()).unwrap().unwrap();
    assert_eq!(cur.version, "1.1.0");
    assert_eq!(cur.previous.as_deref(), Some("1.0.0"));
    assert_eq!(cur.state.name(), "stopped", "nothing to run, nothing left running");
    assert_eq!(tools::records(&w.paths)["lone-tool"].version, "1.1.0");
    assert!(tool_text(&w, "lone-tool").contains("lone-v2"));
    assert!(run_like_the_os(&w, "lone-tool").contains("lone-v2"), "the bare name runs the new version");
    let listed = a.installed().unwrap();
    assert!(listed.len() == 1 && listed[0].version == "1.1.0" && listed[0].tool_only, "{listed:?}");

    // and back again by hand
    a.rollback("only-tools").unwrap();
    assert!(run_like_the_os(&w, "lone-tool").contains("lone-v1"));
}

/// The owner's MCP note: a `cli` entry of `kind: "mcp"` (transport stdio, its args) is placed like any tool; `tools.find` and
/// `tools.list` say its kind; `tools.list {kind: "mcp"}` answers `command`, `args` and `env`, and a host that starts exactly that
/// gets a working stdio server (it answers a JSON-RPC line on stdin), started with its args and the BattalionOS Path. On Windows a
/// `.ps1` and a `.cmd` server, under a home with a space in it.
#[test]
fn os_bin_1_an_mcp_entry_is_listed_with_what_starts_it_and_starts() {
    let w = World::new("mcp");
    let dir = w.root.join("mcp-app");
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::create_dir_all(dir.join("srv")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>mcp</h1>").unwrap();
    // A minimal stdio server: reads one request line, answers one JSON-RPC result naming its args and whether BOS_PATH is set.
    write_exec(&dir.join("srv/echo-mcp"), "#!/bin/sh\nread line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"args\":\"%s\",\"bos\":\"%s\"}}\n' \"$*\" \"${BOS_PATH:+set}\"\n");
    std::fs::write(dir.join("srv/echo-mcp.ps1"), "$null = [Console]::In.ReadLine()\r\n$b = if ($env:BOS_PATH) { 'set' } else { '' }\r\nWrite-Output ('{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"args\":\"' + ($args -join ' ') + '\",\"bos\":\"' + $b + '\"}}')\r\n").unwrap();
    std::fs::write(dir.join("srv/echo-cmd.cmd"), "@echo off\r\nset /p line=\r\nif defined BOS_PATH (set b=set) else (set b=)\r\necho {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"args\":\"%*\",\"bos\":\"%b%\"}}\r\n").unwrap();
    write_exec(&dir.join("srv/echo-cmd"), "#!/bin/sh\nread line\nprintf '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"args\":\"%s\",\"bos\":\"%s\"}}\n' \"$*\" \"${BOS_PATH:+set}\"\n");
    write_exec(&dir.join("srv/plain"), "#!/bin/sh\necho plain\n");
    std::fs::write(dir.join("srv/plain.cmd"), "@echo plain\r\n").unwrap();
    let m = json!({"manifest":1,"id":"mcp-app","name":"MCP app","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "cli":[
            {"name":"echo-mcp","kind":"mcp","transport":"stdio","args":["--mode","fast"],"exec":"srv/echo-mcp","files":{"windows":"srv/echo-mcp.ps1"}},
            {"name":"echo-cmd","kind":"mcp","args":["one"],"exec":"srv/echo-cmd","files":{"windows":"srv/echo-cmd.cmd"}},
            {"name":"plain","exec":"srv/plain","files":{"windows":"srv/plain.cmd"}}]});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    w.armory().install_from_path(&dir, &yes()).unwrap();

    // find and list say the kind
    let d = Dispatch::new(vec![Arc::new(ToolsCap::new(w.paths.clone()))], Events::new(8));
    let caller = Caller { id: "any-app".into(), permissions: vec![], user: battalion_host::UserId::owner() };
    let f = d.call(&caller, "tools.find", &json!({"name": "echo-mcp"})).unwrap();
    assert_eq!((f["kind"].as_str(), f["transport"].as_str()), (Some("mcp"), Some("stdio")));
    assert_eq!(d.call(&caller, "tools.find", &json!({"name": "plain"})).unwrap()["kind"], "cli");
    assert_eq!(d.call(&caller, "tools.list", &json!({"kind": "cli"})).unwrap()["tools"].as_array().unwrap().len(), 1);
    assert_eq!(d.call(&caller, "tools.list", &json!({"kind": "nope"})).unwrap_err().code, "bad-args");
    let servers = d.call(&caller, "tools.list", &json!({"kind": "mcp"})).unwrap()["tools"].as_array().unwrap().clone();
    assert_eq!(servers.len(), 2);

    // a host starts exactly what the list says
    for s in &servers {
        let name = s["name"].as_str().unwrap();
        let command = s["command"].as_str().unwrap();
        let args: Vec<String> = s["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect();
        let env = s["env"].as_object().unwrap();
        assert!(env.contains_key("BOS_PATH") && env.keys().any(|k| k.eq_ignore_ascii_case("PATH")), "{s}");
        let mut c = std::process::Command::new(command);
        c.args(&args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        for (k, v) in env {
            c.env(k, v.as_str().unwrap());
        }
        let mut child = c.spawn().unwrap_or_else(|e| panic!("{name}: {command} {args:?}: {e}"));
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            writeln!(stdin, "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{{}}}}").unwrap();
        }
        let out = child.wait_with_output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.trim_start().starts_with('{')).unwrap_or_else(|| panic!("{name} answered nothing: {text} / {}", String::from_utf8_lossy(&out.stderr)));
        let v: serde_json::Value = serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("{name}: {line}: {e}"));
        let want = if name == "echo-mcp" { "--mode fast" } else { "one" };
        assert_eq!(v["result"]["args"].as_str().map(str::trim), Some(want), "{name}: {line}");
        assert_eq!(v["result"]["bos"], "set", "{name}: BOS_PATH reaches the server");
    }
    assert!(w.paths.root().display().to_string().contains("BattalionOS Files"));
}

/// BOS-LINUX-EXEC-1: folder -> zip -> unpack keeps which files are programs, and nothing more of the mode (no setuid, no
/// group or world write).
#[cfg(unix)]
#[test]
fn bos_linux_exec_1_an_installed_package_keeps_its_execute_bits_only() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new("modes");
    let app = runner_app(&w, "modes", "true");
    std::fs::set_permissions(app.join("bin/run"), std::fs::Permissions::from_mode(0o4777)).unwrap();
    w.armory().install_from_path(&app, &yes()).unwrap();
    let dir = w.paths.app_dir("modes").unwrap().join("1.0.0");
    let mode = |rel: &str| std::fs::metadata(dir.join(rel)).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode("bin/run") & !0o755, 0, "{:o}", mode("bin/run"));
    assert_eq!(mode("bin/run") & 0o100, 0o100, "executable");
    assert_eq!(mode("ui/index.html") & 0o111, 0, "a page is not a program");
}

/// OS-ENV-1: a page-only app `id` that exports `env` (`exports.env`).
fn exporter_app(w: &World, id: &str, env: serde_json::Value) -> PathBuf {
    let dir = w.root.join(format!("exporter-{id}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>exporter</h1>").unwrap();
    let m = json!({"manifest":1,"id":id,"name":"Exporter","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"exports":{"env": env}});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

/// OS-ENV-1: a process the OS starts (an install's init) gets BOS_APP_DATA (its state folder), XDG_* under it and every installed
/// app's exports; a name another app exports refuses the install, and is free again once that app is removed.
#[test]
fn os_env_1_processes_get_app_data_xdg_and_exports_and_a_clash_is_refused() {
    let w = World::new("env");
    let a = w.armory();
    a.install_from_path(&exporter_app(&w, "svcx", json!({"BOS_SVCX_HOME": ".", "BOS_SVCX_CLIENT": "client.json"})), &yes()).unwrap();

    let dir = w.root.join("env-runner");
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), "<h1>runner</h1>").unwrap();
    let (file, body) = script(
        "run",
        "(echo D=%BOS_APP_DATA%& echo C=%XDG_CONFIG_HOME%& echo X=%XDG_DATA_HOME%& echo S=%BOS_SVCX_HOME%& echo J=%BOS_SVCX_CLIENT%) > \"%BATTALION_STATE_DIR%\\env.txt\"",
        "printf 'D=%s\nC=%s\nX=%s\nS=%s\nJ=%s\n' \"$BOS_APP_DATA\" \"$XDG_CONFIG_HOME\" \"$XDG_DATA_HOME\" \"$BOS_SVCX_HOME\" \"$BOS_SVCX_CLIENT\" > \"$BATTALION_STATE_DIR/env.txt\"",
    );
    write_exec(&dir.join("bin").join(&file), &body);
    let m = json!({"manifest":1,"id":"env-runner","name":"Runner","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "init":{"exec": format!("bin/{file}")}});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    a.install_from_path(&dir, &yes()).unwrap();

    let data = w.paths.data_dir("env-runner").unwrap();
    let svc = w.paths.data_dir("svcx").unwrap();
    let text = std::fs::read_to_string(data.join("env.txt")).unwrap();
    let line = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).map(|v| v.trim().to_string()).unwrap_or_default();
    assert_eq!(line("D"), data.display().to_string(), "{text}");
    assert_eq!(line("C"), data.join("config").display().to_string(), "{text}");
    assert_eq!(line("X"), data.join("data").display().to_string(), "{text}");
    assert_eq!(line("S"), svc.display().to_string(), "{text}");
    assert_eq!(line("J"), svc.join("client.json").display().to_string(), "{text}");
    assert!(data.join("config").is_dir() && data.join("data").is_dir());

    // `my` may export BOS_MY_APP_HOME (its prefix is BOS_MY_), and so may `my-app`: whoever comes second is refused.
    a.install_from_path(&exporter_app(&w, "my", json!({"BOS_MY_APP_HOME": "."})), &yes()).unwrap();
    let e = a.install_from_path(&exporter_app(&w, "my-app", json!({"BOS_MY_APP_HOME": "."})), &yes()).unwrap_err();
    assert!(matches!(&e, ArmoryError::Tools(t) if t.contains("BOS_MY_APP_HOME") && t.contains("'my'")), "{e}");
    assert!(a.installed().unwrap().iter().all(|i| i.id != "my-app"), "nothing placed");
    a.remove("my", &RemoveOptions::default()).unwrap();
    a.install_from_path(&exporter_app(&w, "my-app", json!({"BOS_MY_APP_HOME": "."})), &yes()).unwrap();
    let exported = battalion_host::appenv::exports(&w.paths);
    assert!(exported.iter().any(|x| x.name == "BOS_MY_APP_HOME" && x.app == "my-app"), "{exported:?}");

    // A reserved name never gets in: the manifest is refused.
    let e = a.install_from_path(&exporter_app(&w, "app", json!({"BOS_APP_DATA": "."})), &yes()).unwrap_err();
    assert!(e.to_string().contains("exports.env"), "{e}");
}
