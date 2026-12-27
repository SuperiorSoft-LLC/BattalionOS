// SPDX-License-Identifier: MPL-2.0
//! RUNNING-TRUTH-1, with the REAL bos-server program killed and started again on one home (what a
//! crash, `docker restart` and a container that was stopped all are to it): an app that ran is running again with a process
//! behind it, or is said to be stopped and opens; never "running" with nothing there.

#[path = "../../battalion-host/src/test_home.rs"]
mod test_home;

use battalion_host::supervisor::platform_key;
use battalion_host::Paths;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A running bos-server on a home with login off; killed when dropped.
struct Server {
    child: Child,
    addr: String,
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Server {
    fn start(d: &Path) -> Server {
        let user_home = d.join("user-home");
        std::fs::create_dir_all(&user_home).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_bos-server"))
            .arg("--home")
            .arg(d.join("os"))
            .args(["--listen", "127.0.0.1:0"])
            .env_remove("BATTALION_HOME")
            .envs(test_home::HOME_VARS.map(|v| (v, &user_home)))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let addr = lines.by_ref().map_while(Result::ok).find_map(|l| l.strip_prefix("bos-server: serving http://").map(str::to_string)).expect("the server's address");
        std::thread::spawn(move || lines.for_each(drop)); // keep its stderr flowing
        Server { child, addr }
    }

    fn call(&self, cmd: &str, args: Value) -> Value {
        let body = json!({"cmd": cmd, "args": args}).to_string();
        let mut s = TcpStream::connect(&self.addr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        write!(s, "POST /v1/call HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", self.addr, body.len()).unwrap();
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        let v: Value = out.split_once("\r\n\r\n").and_then(|(_, b)| serde_json::from_str(b).ok()).unwrap_or(Value::Null);
        assert_eq!(v["ok"], true, "{cmd}: {out}");
        v["value"].clone()
    }

    /// What the list and the status say of `demo`: (listed state, state, has a process).
    fn says(&self) -> (String, String, bool) {
        let l = self.call("os_list_apps", json!({}));
        let listed = l.as_array().unwrap().iter().find(|a| a["id"] == "demo").unwrap()["state"].as_str().unwrap().to_string();
        let s = self.call("os_app_status", json!({"id": "demo"}));
        (listed, s["state"].as_str().unwrap().to_string(), s["pid"].is_u64())
    }
}

/// A home with app `demo` (the demo library and a page), never started; `os` = its os.json besides the Files folder.
fn home(d: &Path, os: Value) -> Paths {
    let lib = if cfg!(windows) { "demo_app.dll" } else if cfg!(target_os = "macos") { "libdemo_app.dylib" } else { "libdemo_app.so" };
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(Command::new("cargo").args(["build", "-p", "demo-app"]).current_dir(ws).status().unwrap().success(), "could not build the demo app");
    let built = std::env::current_exe().unwrap().ancestors().skip(1).take(6).map(|p| p.join(lib)).find(|p| p.is_file()).expect("the demo library near the test binary");
    let paths = Paths::new(d.join("os"));
    paths.ensure().unwrap();
    std::fs::write(paths.os_json(), os.to_string()).unwrap();
    test_home::pin_files_root(&paths.os_json(), &d.join("owner-files"));
    let v = paths.content_dir("demo", "1.0.0").unwrap();
    for sub in ["ui", "lib"] {
        std::fs::create_dir_all(v.join(sub)).unwrap();
    }
    std::fs::copy(built, v.join("lib").join(lib)).unwrap();
    let m = json!({
        "manifest": 1, "id": "demo", "name": "Demo", "version": "1.0.0", "contract": {"min": 1, "max": 1},
        "process": { platform_key(): { "library": format!("lib/{lib}"), "args": [], "readyTimeoutMs": 20000, "stopTimeoutMs": 3000 } },
        "ui": {"entry": "ui/index.html"}
    });
    std::fs::write(v.join("app.json"), m.to_string()).unwrap();
    std::fs::write(v.join("ui/index.html"), "<!doctype html><title>demo</title>").unwrap();
    let cur = battalion_host::Current { version: "1.0.0".into(), previous: None, state: battalion_host::AppState::Stopped, public_key: String::new(), owner: None };
    std::fs::write(paths.current_json("demo").unwrap(), serde_json::to_vec(&cur).unwrap()).unwrap();
    paths
}

fn up() -> (String, String, bool) {
    ("running".into(), "running".into(), true)
}

#[test]
fn an_app_that_ran_when_the_server_was_killed_runs_again_after_its_restart() {
    let d = tempfile::tempdir().unwrap();
    home(d.path(), json!({"armory": {"sources": []}}));
    let s = Server::start(d.path());
    s.call("os_start_app", json!({"id": "demo"}));
    assert_eq!(s.says(), up());
    drop(s);
    let s = Server::start(d.path());
    let end = Instant::now() + Duration::from_secs(40);
    loop {
        let now = s.says();
        if now == up() {
            break;
        }
        // On its way up it may read stopped or starting; running, only with a process.
        assert_ne!((now.1.as_str(), now.2), ("running", false));
        assert!(Instant::now() < end, "the app did not come back: {now:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    // Stopped by the person: it stays off after the next restart.
    s.call("os_stop_app", json!({"id": "demo"}));
    drop(s);
    let s = Server::start(d.path());
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(s.says(), ("stopped".into(), "stopped".into(), false));
}

/// With the come-back turned off the page starts the app when it is opened, which takes a true "stopped".
#[test]
fn an_app_that_does_not_come_back_reads_stopped_and_opens() {
    let d = tempfile::tempdir().unwrap();
    home(d.path(), json!({"armory": {"sources": []}, "launch": {"resumeAfterKill": false}}));
    let s = Server::start(d.path());
    s.call("os_start_app", json!({"id": "demo"}));
    drop(s);
    let s = Server::start(d.path());
    assert_eq!(s.says(), ("stopped".into(), "stopped".into(), false));
    s.call("os_start_app", json!({"id": "demo"}));
    assert_eq!(s.says(), up());
    s.call("os_stop_app", json!({"id": "demo"}));
}
