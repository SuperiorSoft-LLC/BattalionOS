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
    paths: Paths,
}

impl World {
    fn new(name: &str) -> World {
        let root = std::env::temp_dir().join(format!("bos-osbin-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::new(root.join("home"));
        paths.ensure().unwrap();
        World { root, paths }
    }
    fn armory(&self) -> Armory {
        let sup = common::sup(self.paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
        let st = Settings { init_timeout_ms: 30_000, ..Settings::default() };
        Armory::with_parts(self.paths.clone(), sup, "1.0.0", st, Arc::new(battalion_host::armory::DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false }))
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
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
    let (file, body) = script("run", &format!("call {cmd} > \"%BATTALION_STATE_DIR%\\ran.txt\""), &format!("{cmd} > \"$BATTALION_STATE_DIR/ran.txt\""));
    write_exec(&dir.join("bin").join(&file), &body);
    let m = json!({"manifest":1,"id":id,"name":"Runner","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},"state":{"schema":1},
        "init":{"exec": format!("bin/{file}")}});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

fn tool_text(w: &World, cmd: &str) -> String {
    let t = tools::find(&w.paths, cmd).unwrap_or_else(|| panic!("{cmd} is on the BattalionOS Path"));
    std::fs::read_to_string(&t.path).unwrap()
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

    // the capability (bos.tools): any app, no permission, from a process part or a page
    let d = Dispatch::new(vec![Arc::new(ToolsCap::new(w.paths.clone()))], Events::new(8));
    let caller = Caller { id: "any-app".into(), permissions: vec![] };
    let found = d.call(&caller, "tools.find", &json!({"name": "hello-tool"})).unwrap();
    assert_eq!(found["app"], "tool-maker");
    assert_eq!(d.page_call(&caller, "tools.find", &json!({"name": "nope"})).unwrap_err().code, "not_found");
    let listed = d.call(&caller, "tools.list", &json!({})).unwrap();
    assert_eq!(listed["path"][0], w.paths.bin().display().to_string());
    assert!(listed["tools"].as_array().unwrap().iter().any(|t| t["name"] == "hello-tool"));

    // a process the OS starts (another app's init) runs it by its bare name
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
    // no restart: the next process the OS starts gets it
    w.armory().install_from_path(&runner_app(&w, "runner", "mine"), &yes()).unwrap();
    let ran = std::fs::read_to_string(w.paths.data_dir("runner").unwrap().join("ran.txt")).unwrap();
    assert!(ran.contains("mine"), "{ran:?}");
    assert_eq!(tools::view(&w.paths).folders.len(), 2);
}
