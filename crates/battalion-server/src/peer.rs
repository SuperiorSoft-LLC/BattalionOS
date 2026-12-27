// SPDX-License-Identifier: MPL-2.0
//! PAIR-2: the listener's two routes for a paired computer (docs/pairing.md). Machine to machine: a request that carries any
//! `Origin` (a browser page, of this site or another) is refused, and no session cookie is read. The same routes serve
//! bos-server and the desktop's Browser access (both run this gateway).
//!
//! - `POST /v1/peer/pair` `{v, code, name}` -> `{v: 1, id, secret, name}`. Every try spends the code
//!   ([`battalion_host::peers::Peers::accept`]); a refusal is `{error}` with 401, or 429 when tries come too fast.
//! - `GET /v1/peer` with `Authorization: Bearer <id>.<secret>` -> the link's WebSocket ([`battalion_host::peerlink`]). A bearer
//!   this computer does not know (never paired, or unpaired here) is 401: the dialer stops.

use crate::gateway::Shared;
use crate::http::{self, Reply, Request};
use serde_json::{json, Value};
use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;

fn no_origin(req: &Request) -> Result<(), Reply> {
    match req.header("origin") {
        Some(_) => Err(Reply::error("origin", "a paired computer's route takes no browser request")),
        None => Ok(()),
    }
}

fn refused(code: &str, error: String) -> Reply {
    Reply::json(http::status_of(code), &json!({"ok": false, "code": code, "error": error}))
}

/// `POST /v1/peer/pair` with its JSON body already read.
pub(crate) fn pair(req: &Request, body: &Value, shared: &Shared) -> Reply {
    if let Err(r) = no_origin(req) {
        return r;
    }
    let peers = &shared.shell.core.peers;
    let code = body.get("code").and_then(Value::as_str).unwrap_or_default();
    let name = body.get("name").and_then(Value::as_str).unwrap_or_default();
    match peers.accept(code, name, crate::signin::now_ms()) {
        Ok(a) => Reply::json(http::OK, &json!({"v": battalion_host::peers::WIRE_VERSION, "id": a.id, "secret": a.secret, "name": peers.own_name()})),
        Err(battalion_host::pairing::PairError::TooMany) => refused("rate_limited", battalion_host::pairing::PairError::TooMany.peer_message().to_string()),
        Err(e) => refused("sign_in", e.peer_message().to_string()),
    }
}

/// `GET /v1/peer`: the bearer checked, the upgrade answered, then the socket is the link's until it closes.
pub(crate) fn link(mut stream: TcpStream, req: Request, shared: &Arc<Shared>) {
    let fail = |stream: &mut TcpStream, r: Reply| {
        let _ = r.write(stream, false);
    };
    if let Err(r) = no_origin(&req) {
        return fail(&mut stream, r);
    }
    let bearer = req.header("authorization").and_then(|a| a.strip_prefix("Bearer ").or_else(|| a.strip_prefix("bearer "))).unwrap_or_default();
    let Some(peer) = shared.shell.core.peers.authenticate(bearer, crate::signin::now_ms()) else {
        return fail(&mut stream, refused("sign_in", "this computer does not know that pairing (unpaired here?)".into()));
    };
    let wants = req.header("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && req.header("connection").is_some_and(|c| c.split(',').any(|t| t.trim().eq_ignore_ascii_case("upgrade")))
        && req.header("sec-websocket-version") == Some("13");
    let key = req.header("sec-websocket-key").filter(|k| !k.is_empty());
    let (Some(key), true) = (key, wants) else {
        return fail(&mut stream, Reply::error("bad_request", "/v1/peer is a WebSocket (version 13)"));
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n");
    if stream.write_all(head.as_bytes()).and_then(|_| stream.flush()).is_err() {
        return;
    }
    battalion_host::peerlink::serve_accepted(&shared.shell, &peer, stream, req.rest);
}
