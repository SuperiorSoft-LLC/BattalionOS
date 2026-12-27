// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPS-1: an app's own address on this computer's screen. The desktop's page server (`battalion-desktop` `serve.rs`) answers with
//! the page's files; what is no file it hands on to the app's program here, by the same rules as in a browser and through a paired
//! computer's link ([`crate::apphost`]), so an app works the same in all three.

use crate::apphost;
use crate::http::{Reply, Request};
use crate::WebSettings;
use std::net::TcpStream;

/// Hand `req` on `stream` (a request to the page server at `host`) to the program of `app` at `url`, under policy `csp`. An answer is for
/// the caller to write; `None`: the exchange is over. The program listens on this machine already, with its own say about who may; what is
/// refused here is a page of another origin, which would otherwise pass for this one.
pub fn pass(stream: &mut TcpStream, req: &Request, host: &str, app: &str, url: &str, csp: String) -> Option<Reply> {
    if !apphost::own_page(req, host) {
        return Some(Reply::error("origin", "a page of another origin may not call this host"));
    }
    let s = WebSettings::default();
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(s.write_timeout_ms)));
    crate::procproxy::pass_here(stream, req, app, url, &format!("http://{host}"), csp, &s)
}
