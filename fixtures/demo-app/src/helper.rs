// SPDX-License-Identifier: Apache-2.0
//! Helper program of the demo package. The app itself runs it; the OS never starts it.
//!   --init           creates `init.done` in the state dir (BATTALION_STATE_DIR) and exits 0
//!   --sleep <secs>   sleeps (a child of the app, to see that it ends with the app's group)
//!   --init-spawn-hang  (REF-PROC-0) starts `--sleep 120` as its own child, writes that pid to `grandchild.pid` in the
//!                      state dir, then hangs (an init that never ends and leaves a helper behind)
//!   --init-env         (REF-PROC-0) writes every BATTALION_* variable it sees to `init-env.txt` in the state dir

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.iter().any(|x| x == "--init") {
        let state = std::env::var("BATTALION_STATE_DIR").unwrap_or_else(|_| {
            eprintln!("demo-helper: BATTALION_STATE_DIR is not set");
            std::process::exit(2)
        });
        std::fs::create_dir_all(&state).expect("state dir");
        std::fs::write(std::path::Path::new(&state).join("init.done"), b"ok").expect("init file");
        return;
    }
    if a.iter().any(|x| x == "--init-spawn-hang" || x == "--init-env") {
        let state = std::path::PathBuf::from(std::env::var("BATTALION_STATE_DIR").expect("BATTALION_STATE_DIR"));
        std::fs::create_dir_all(&state).expect("state dir");
        if a.iter().any(|x| x == "--init-env") {
            let lines: Vec<String> = std::env::vars().filter(|(k, _)| k.starts_with("BATTALION_")).map(|(k, v)| format!("{k}={v}")).collect();
            std::fs::write(state.join("init-env.txt"), lines.join("
")).expect("env file");
            return;
        }
        let me = std::env::current_exe().expect("own path");
        let kid = std::process::Command::new(me).args(["--sleep", "120"]).spawn().expect("grandchild");
        std::fs::write(state.join("grandchild.pid"), kid.id().to_string()).expect("pid file");
        std::thread::sleep(std::time::Duration::from_secs(120));
        return;
    }
    if let Some(i) = a.iter().position(|x| x == "--sleep") {
        let secs: u64 = a.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(60);
        std::thread::sleep(std::time::Duration::from_secs(secs));
        return;
    }
    eprintln!("demo-helper: --init or --sleep <secs>");
    std::process::exit(2)
}
