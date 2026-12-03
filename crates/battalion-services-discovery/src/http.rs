// SPDX-License-Identifier: MPL-2.0
//! The This PC transport: the call goes to a loopback address only (a This PC service publishes on 127.0.0.1).

use crate::{Limits, Outbound, Reply, Transport};
use std::io::Read;
use std::time::Duration;

/// Calls `http://127.0.0.1`, `http://localhost` or `http://[::1]` only; any other address is refused, so a wrong `internal`
/// never sends a credential off the machine.
#[derive(Default)]
pub struct LoopbackTransport;

/// Is `url` plain http to a loopback host?
pub fn loopback_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else { return false };
    // CM-SEC1: the authority ends at the first `/`, `?`, `#` or `\` (the WHATWG parser treats `\` as `/`). A `@` in it is
    // userinfo: `http://127.0.0.1:1@evil/` is a call to host `evil`, so it is refused, not read as loopback.
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = authority;
    let host = if host.starts_with('[') { host.split(']').next().map(|h| &h[1..]).unwrap_or("") } else { host.split(':').next().unwrap_or("") };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

impl Transport for LoopbackTransport {
    fn send(&self, req: &Outbound, limits: &Limits) -> Result<Reply, String> {
        if !loopback_url(&req.url) {
            return Err("This PC services are called on loopback only".into());
        }
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_millis(limits.timeout_ms)).redirects(0).build();
        let mut r = agent.request(&req.method, &req.url);
        for (k, v) in &req.headers {
            r = r.set(k, v);
        }
        let res = if req.body.is_empty() { r.call() } else { r.send_bytes(&req.body) };
        let res = match res {
            Ok(res) => res,
            // A 4xx or 5xx is an answer the page should see, not a failure of the proxy.
            Err(ureq::Error::Status(_, res)) => res,
            Err(e) => return Err(e.to_string()),
        };
        let status = res.status();
        let headers = res.headers_names().into_iter().filter_map(|n| res.header(&n).map(|v| (n.clone(), v.to_string()))).collect();
        let mut body = Vec::new();
        res.into_reader().take(limits.max_reply as u64 + 1).read_to_end(&mut body).map_err(|e| e.to_string())?;
        if body.len() > limits.max_reply {
            return Err(format!("the reply is over {} bytes", limits.max_reply));
        }
        Ok(Reply { status, headers, body })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn loopback_only() {
        for ok in ["http://127.0.0.1:3000/api", "http://localhost:8080", "http://[::1]:3000/x"] {
            assert!(super::loopback_url(ok), "{ok}");
        }
        for bad in ["https://127.0.0.1/x", "http://203.0.113.5:3000", "http://127.0.0.1.evil.example/", "http://localhost@evil/", "http://starbase:3000", "http://127.0.0.1:1@evil/", "http://localhost:80@evil:3000/x", "http://[::1]:1@evil/"] {
            assert!(!super::loopback_url(bad), "{bad}");
        }
    }
}
