// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1 (docs/remote-apps.md): the ordinary web app on its own computer: the desktop's page server and the app's program, at one
//! address. The same checks run at a server and through a paired computer's link in battalion-server tests/remote_apps.rs.

#[path = "../../battalion-server/tests/ordinary/mod.rs"]
mod ordinary;

use battalion_desktop::serve::AppServer;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[test]
fn an_ordinary_app_works_on_its_own_computer() {
    static STOP: AtomicBool = AtomicBool::new(false);
    let program = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Arc::new(Mutex::new(Some(format!("http://{}", program.local_addr().unwrap()))));
    let runs = std::thread::spawn(move || ordinary_app::server::serve(program, &STOP));
    let now = url.clone();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ordinary-app");
    let srv = AppServer::start_on(root, Some(PathBuf::from("ui")), vec![], 0, Some(Arc::new(move || now.lock().unwrap().clone()))).unwrap();
    let mut page = ordinary::Page::new(([127, 0, 0, 1], srv.port()).into(), &format!("127.0.0.1:{}", srv.port()));
    ordinary::works(&mut page);
    // The program stopped: its files are there, and what it would answer is not.
    *url.lock().unwrap() = None;
    STOP.store(true, Ordering::SeqCst);
    runs.join().unwrap();
    assert_eq!((page.get("/ui/index.html").status, page.get("/api/hello?who=you").status, page.post("/api/login", b"").status), (200, 404, 405));
}
