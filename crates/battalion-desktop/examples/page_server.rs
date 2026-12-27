// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1: the desktop's page server of one app with no window, for scripts/remote-apps/run.mjs (an app "on its own computer").
//! `page_server <app folder> <entry, such as ui/index.html> <port> <the app's program's url>`: prints the page's address and serves until
//! it is stopped.

use std::path::{Path, PathBuf};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [root, entry, port, url] = a.as_slice() else { panic!("page_server <app folder> <entry> <port> <url>") };
    let (dir, url) = (Path::new(entry).parent().map(PathBuf::from), url.clone());
    let m: serde_json::Value = serde_json::from_slice(&std::fs::read(Path::new(root).join("app.json")).expect("app.json")).expect("app.json is JSON");
    let connect = m["ui"]["connect"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    let srv = battalion_desktop::serve::AppServer::start_on(PathBuf::from(root), dir, connect, port.parse().expect("a port"), Some(std::sync::Arc::new(move || Some(url.clone())))).expect("the page server starts");
    println!("{}/{entry}", srv.origin());
    loop {
        std::thread::park();
    }
}
