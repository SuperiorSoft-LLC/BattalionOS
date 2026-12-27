// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1: one run of "Add a server" against the throwaway server of `packaging/server/kit-proof.sh`, from this computer.
//!
//! `cargo run -p battalion-server-setup --example kit-proof -- <user> [changed|unsigned|wrong-name]`
//! QA: the folder of kit-proof.sh. The pairing link is not printed, only that there is one.

use battalion_server_setup::{host_key, run, Job, Kit, Limits, Step, Watch};
use battalion_ssh::{SshAuth, SshPassword, SshTarget};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

struct Say(Instant);
impl Watch for Say {
    fn step(&self, s: Step) {
        println!("[{:>4}s] {s:?}", self.0.elapsed().as_secs());
    }
    fn sent(&self, n: u64, total: u64) {
        if n == total {
            println!("[{:>4}s] sent {total} bytes", self.0.elapsed().as_secs());
        }
    }
    fn line(&self, l: &str) {
        println!("[{:>4}s]   {}", self.0.elapsed().as_secs(), l.chars().take(230).collect::<String>());
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let how = args.get(1).map_or("", String::as_str);
    let qa = PathBuf::from(std::env::var("QA").expect("QA"));
    let text = |f: &str| std::fs::read_to_string(qa.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"));
    let file = std::fs::read_dir(qa.join("kit")).unwrap().flatten().map(|e| e.path()).find(|p| p.to_string_lossy().ends_with("-linux-x86_64.tar.gz")).expect("the kit");
    let mut sha256 = text(&format!("kit/{}.sha256", file.file_name().unwrap().to_string_lossy())).split_whitespace().next().unwrap().to_string();
    let mut about = text("kit/kit.json");
    match how {
        // The server must see that it is not what this computer checked.
        "changed" => sha256 = "ab".repeat(32),
        // The right bytes under a signature of other bytes (kit-proof.sh kit writes it beside the kit).
        "unsigned" => about = text("kit/other.json"),
        _ => {}
    }
    let target = SshTarget { host: "127.0.0.1".into(), port: std::env::var("KIT_SSH_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(18922), user: args.first().cloned().unwrap_or("root".into()) };
    let limits = Limits::default();
    let key = host_key(&target, &qa.join("no-hosts"), &limits).await.expect("the host key");
    println!("host key {} {}", key.algorithm, key.fingerprint);
    let job = Job {
        target,
        auth: SshAuth::Password(SshPassword::new(text("pw").trim().into())),
        fingerprint: key.fingerprint,
        kit: Kit { size: std::fs::metadata(&file).unwrap().len(), file, about, sha256 },
        domain: if how == "wrong-name" { "nowhere.example.invalid" } else { "os.test" }.into(),
        acme: Some(("https://172.31.252.20:14000/dir".into(), Some(text("ca/ca.pem")))),
    };
    match run(&job, &qa.join("ssh"), &limits, Arc::new(Say(Instant::now()))).await {
        Ok(link) => println!("DONE: a pairing link of {} characters for {}", link.len(), if link.contains("os.test") { "os.test" } else { "?" }),
        Err(e) => println!("STOPPED ({}): {}", e.code, e.text),
    }
}
