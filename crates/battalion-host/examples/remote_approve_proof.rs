// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPROVE-1 proof helper: a sandboxed PC. The REAL Armory and share server (`armory::pcrepo`) over a temp home, so an
//! emulator can pair with it, get an install request as a notice, and approve it; this PC then installs the personal app
//! exactly as its own Install does (and it shows in the phone's Your PC tab). Loopback only (the emulator reaches it with
//! `adb reverse tcp:<port> tcp:<port>`); a throwaway device key in the temp home, never the owner's OS.
//!
//! ```text
//! cargo run -p battalion-host --example remote_approve_proof -- --port 18996 --root <dir>
//! ```
//! Prints the pairing payload. Every second it acts on the phones' verified answers (and prints them), then runs the lines
//! of `<root>/cmd` (and deletes it): `allow` (the switch on for every paired phone), `ask <id> <version> [perm..]` (an
//! agent asks for a personal app: the PC prompt, offered to the phones), `status`, `audit`, `pair`.

use battalion_host::armory::pcrepo::{PcRepo, Settings};
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::Armory;
use battalion_host::supervisor::Supervisor;
use battalion_host::Paths;

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A built page app, as an agent's build writes it.
fn built(root: &std::path::Path, id: &str, version: &str, perms: &[&str]) -> std::path::PathBuf {
    let dir = root.join("agent-work").join(format!("{id}-{version}"));
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), format!("<!doctype html><h1>{id} {version}</h1><p>Approved from the phone.</p>")).unwrap();
    let m = serde_json::json!({"manifest":1,"id":id,"name":format!("Tool {id}"),"version":version,"contract":{"min":1,"max":1},
        "ui":{"entry":"ui/index.html"},"state":{"schema":1},"permissions":perms,"summary":"made by an agent for the REMOTE-APPROVE-1 proof"});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = arg(&args, "--port").and_then(|p| p.parse().ok()).unwrap_or(18996);
    let root = arg(&args, "--root").map(std::path::PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("bos-rapprove-proof-{}", std::process::id())));
    let home = root.join("pc");
    let paths = Paths::new(&home);
    paths.ensure().unwrap();
    let armory = Armory::new(paths.clone(), Supervisor::new(paths.clone()), env!("CARGO_PKG_VERSION"));
    let repo = PcRepo::with_settings(paths.clone(), Settings { port, notice_scan_ms: 5_000, ..Settings::default() });
    let st = repo.set_sharing(true, false).expect("sharing on");
    assert!(st.error.is_none(), "{:?}", st.error);
    println!("root {}", root.display());
    println!("listening {:?}", repo.listening());
    println!("payload {}", repo.pair().expect("pair").payload);
    let cmd = root.join("cmd");
    let mut n = 0u32;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        for (a, r) in repo.apply_remote_answers(&armory) {
            println!("answer from {} ({}) on {}: approve={} -> {:?}", a.device_name, a.device_id, a.rid, a.approve, r.map(|x| (x.state, x.version, x.message)));
            println!("installed: {:?}", armory.installed().map(|l| l.into_iter().map(|x| format!("{} {}", x.id, x.version)).collect::<Vec<_>>()));
        }
        let Ok(text) = std::fs::read_to_string(&cmd) else { continue };
        let _ = std::fs::remove_file(&cmd);
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (op, rest) = line.split_once(' ').unwrap_or((line, ""));
            let out = match op {
                "allow" => format!("{:?}", repo.devices().iter().map(|d| (d.name.clone(), repo.set_device_approve(&d.id, true).map_err(|e| e.to_string()))).collect::<Vec<_>>()),
                "ask" => {
                    let p: Vec<&str> = rest.split_whitespace().collect();
                    if p.len() < 2 {
                        "ask <id> <version> [perm..]".into()
                    } else {
                        n += 1;
                        let rid = format!("proof-{}-{n}", now() % 100_000);
                        let inbox = battalion_host::armory::personal::inbox_dir(&paths);
                        std::fs::create_dir_all(&inbox).unwrap();
                        let folder = built(&root, p[0], p[1], &p[2..]);
                        std::fs::write(inbox.join(format!("{rid}.json")), serde_json::json!({"schema":1,"op":"personal","folder":folder.display().to_string(),"agent":"fullstack agent"}).to_string()).unwrap();
                        let mut said = String::new();
                        for ev in armory.process_inbox() {
                            match ev {
                                InboxEvent::Offer(o) => said = format!("PC prompt {} {} {} ({}); offered to {:?} phone(s)", o.rid, o.id, o.version, o.kind, repo.offer_approval(o.approval_request(now())).map_err(|e| e.to_string())),
                                other => said = format!("{other:?}"),
                            }
                        }
                        said
                    }
                }
                "pair" => format!("{:?}", repo.pair().map(|o| o.payload).map_err(|e| e.to_string())),
                "audit" => repo.approvals_audit(20).iter().map(|e| format!("{} {} {} {} {}", e.by, e.device_name, e.app_id, e.version, e.outcome)).collect::<Vec<_>>().join(" | "),
                _ => {
                    let s = repo.status();
                    format!("devices {:?} queued {} pending {}", repo.devices().iter().map(|d| (d.name.clone(), d.approve_installs, d.has_key)).collect::<Vec<_>>(), s.queued_notices, repo.pending_approvals().len())
                }
            };
            println!("{line} -> {out}");
        }
    }
}
