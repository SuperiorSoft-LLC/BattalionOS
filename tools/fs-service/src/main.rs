// SPDX-License-Identifier: MPL-2.0
//! FS-REMOTE-1: `bos-fs-service`, one folder served over HTTP. Configuration and the API are in the library (`lib.rs`).

fn die(msg: &str) -> ! {
    eprintln!("fs-service: {msg}");
    std::process::exit(2)
}

fn main() {
    let cfg = bos_fs_service::Config::from_env().unwrap_or_else(|e| die(&e));
    let (_addr, _server) = bos_fs_service::start(&cfg).unwrap_or_else(|e| die(&e));
    loop {
        std::thread::park();
    }
}
