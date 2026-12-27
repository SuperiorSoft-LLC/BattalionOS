// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1: an ordinary web app, for the tests that open one app on its own computer, through a paired computer's link and in a
//! browser at a server's address. The page (`ui/`) and the program ([`server`]) are written as for any web host: addresses that start
//! with `/`, a cookie, a socket on `/ws`, a redirect. Neither names BattalionOS, and neither is ever changed to make a test pass: what
//! does not work is the OS's to fix. This file is only the packaging every app's program has (app ABI 1): start, ready, stop.

pub mod server;

use battalion_app_api::abi::{Context, ABI_VERSION};
use battalion_app_api::ReadyFile;
use std::ffi::CStr;
use std::net::TcpListener;
use std::os::raw::c_char;
use std::sync::atomic::{AtomicBool, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);

#[no_mangle]
pub extern "C" fn battalion_abi_version() -> u32 {
    ABI_VERSION
}

#[no_mangle]
pub extern "C" fn battalion_app_stop() {
    STOP.store(true, Ordering::SeqCst);
}

/// # Safety
/// `context` is a NUL-terminated UTF-8 JSON string, valid for the call.
#[no_mangle]
pub unsafe extern "C" fn battalion_app_run(context: *const c_char) -> i32 {
    let Ok(ctx) = serde_json::from_str::<Context>(&CStr::from_ptr(context).to_string_lossy()) else { return 2 };
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let ready = ReadyFile { contract: ctx.contract, pid: std::process::id(), url, health: "/health".into(), stop: "/stop".into(), prepare: None };
    let tmp = format!("{}.tmp", ctx.ready_file);
    std::fs::write(&tmp, serde_json::to_vec(&ready).unwrap()).expect("ready tmp");
    std::fs::rename(&tmp, &ctx.ready_file).expect("ready file");
    server::serve(listener, &STOP);
    0
}
