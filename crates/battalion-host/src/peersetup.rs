// SPDX-License-Identifier: MPL-2.0
//! SERVER-SETUP-1: get a paired computer ready for a job from this one ("Set up this server for sites", docs/pairing.md section 13).
//! The `setup` capability (`os_setup_*`), served by the OS on the computer being set up. On a server it is on unless turned off,
//! like `desktop`: only a person who holds `os.peers.manage` pairs, and with `desktop` that person could already do each step by hand
//! there. On a desktop or phone both are off until turned on there (SEC-LAND-1, [`crate::peers::grant_of`]).
//!
//! The OS knows no job: the calling side says what to look at (which apps, which ports, which capability to turn on). Nothing here
//! names an app, a container engine or a port.
//!
//! - `os_setup_check {apps?: [id], ports?: [port]}` -> `{name, os, arch, apps: [{id, installed, version?}], ports: [{port, inUse?}],
//!   keystore: {exists, unlocked}, publicUrl, publicAddresses: [ip], grants: {<capability>: {on, write}}}`. `inUse` is read from the system's socket table
//!   (Linux); where that cannot be read it is left out ("not known"), never guessed. `publicAddresses` (SERVER-READY-1): what a domain must
//!   point at to reach this computer ([`public_addresses`]); empty when it has no public address it can see.
//! - `os_setup_install {app}` -> installs that app from THIS computer's catalogs, as the person who paired (`os_install_app`'s body,
//!   its rights and its source rules). An app from a source this computer has not accepted answers `needs_confirm`: it is accepted on
//!   this computer's own desktop, never over the link.
//! - `os_setup_grant {capability, write?}` -> turns on, for the pairing that calls, a capability served by an app (`by_app`). The
//!   calling side asks its person first. `files` and `desktop` are never turned on this way.

use crate::peerlink::CallError;
use crate::peers::{Grant, CAPABILITIES};
use crate::shell::{ShellApi, ShellCtx};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::{IpAddr, ToSocketAddrs, UdpSocket};

/// The capability: get this computer ready for a job from the paired one.
pub const SETUP: &str = "setup";
pub const CHECK: &str = "os_setup_check";
pub const INSTALL: &str = "os_setup_install";
pub const GRANT: &str = "os_setup_grant";

fn err(code: &str, msg: impl Into<String>) -> CallError {
    CallError { code: code.to_string(), message: msg.into() }
}

/// The `setup` call `cmd` from pairing `id` (the grant and the person were checked by `peerlink::serve_call`).
pub fn serve(api: &ShellApi, id: &str, ctx: &ShellCtx, cmd: &str, args: &Value) -> Result<Value, CallError> {
    match cmd {
        CHECK => check(api, id, ctx, args),
        INSTALL => install(api, ctx, args),
        GRANT => grant(api, id, ctx, args),
        _ => Err(err("unsupported", crate::peers::not_callable(cmd))),
    }
}

fn ids(args: &Value, key: &str, max: usize) -> Result<Vec<Value>, CallError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) if a.len() <= max => Ok(a.clone()),
        Some(_) => Err(err("bad_args", format!("{key} must be a list of at most {max}"))),
    }
}

/// The most apps or ports one check looks at (a page asks for a handful).
pub const MAX_CHECK_ITEMS: usize = 16;

fn check(api: &ShellApi, id: &str, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    let want_apps = ids(args, "apps", MAX_CHECK_ITEMS)?;
    let want_ports = ids(args, "ports", MAX_CHECK_ITEMS)?;
    let installed = api.core.armory.installed().map_err(|e| err("io", format!("the installed apps cannot be read: {e}")))?;
    let mut apps = Vec::new();
    for a in &want_apps {
        let app = a.as_str().filter(|s| crate::shell::access::app_label(s).is_ok()).ok_or_else(|| err("bad_args", "apps holds an id that is not an app id"))?;
        match installed.iter().find(|i| i.id == app) {
            Some(i) => apps.push(json!({"id": app, "installed": true, "version": i.version})),
            None => apps.push(json!({"id": app, "installed": false})),
        }
    }
    let table = listening_ports();
    let mut ports = Vec::new();
    for p in &want_ports {
        let port = p.as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0).ok_or_else(|| err("bad_args", "ports holds a value that is not a port"))?;
        match &table {
            Some(t) => ports.push(json!({"port": port, "inUse": t.contains(&port)})),
            None => ports.push(json!({"port": port})),
        }
    }
    let vault = api.core.vault.for_user(&ctx.principal.uid).status();
    let peer = api.core.peers.get(id).ok_or_else(|| err("unpaired", "this computer is no longer paired with you"))?;
    let grants = crate::peers::grants_now(api.core.peers.is_server(), &peer.grants);
    let public_url = api.core.peers.settings().public_url.clone();
    // SERVER-SETUP-2: the installer's front (`<home>/front.json`, made by `install.sh --domain`) holds 80/443 for the OS's own
    // https address until the sites' edge takes them over.
    let front = std::fs::read_to_string(api.core.armory.paths().front_json()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).and_then(|v| v.get("domain").cloned());
    let own_name = front.as_ref().and_then(Value::as_str).map(str::to_string).or_else(|| url::Url::parse(&public_url).ok().and_then(|u| u.host_str().map(str::to_string)));
    let public_addresses = public_addresses(own_name.as_deref());
    Ok(json!({
        "name": api.core.peers.own_name(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "apps": apps,
        "ports": ports,
        "keystore": {"exists": vault.exists, "unlocked": vault.unlocked},
        "publicUrl": public_url,
        "publicAddresses": public_addresses,
        "front": front,
        "grants": grants,
    }))
}

fn install(api: &ShellApi, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    let app = args.get("app").and_then(Value::as_str).filter(|s| crate::shell::access::app_label(s).is_ok()).ok_or_else(|| err("bad_args", "os_setup_install needs an app id"))?;
    crate::shell::access::authorize_os(&ctx.label, &ctx.principal, "os_install_app").map_err(|e| err("permission", e.to_string()))?;
    let installed = api.core.armory.installed().map_err(|e| err("io", format!("the installed apps cannot be read: {e}")))?;
    if let Some(i) = installed.iter().find(|i| i.id == app) {
        return Ok(json!({"app": app, "installed": true, "version": i.version, "already": true}));
    }
    if api.core.armory.find(app).is_err() {
        return Err(err("not_found", format!("{app} is in none of the catalogs this computer reads (its Armory sources)")));
    }
    let v = api.install_app(&ctx.principal, app.to_string(), None).map_err(|e| err("failed", e.to_string()))?;
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        // TRUST-1: another source asks first. The person accepts it on this computer, where they see what it is.
        return Err(err("needs_confirm", format!("{app} comes from a source this computer has not accepted yet: open its desktop and install {app} from its Armory once")));
    }
    let version = api.core.armory.installed().ok().and_then(|l| l.into_iter().find(|i| i.id == app)).map(|i| i.version);
    crate::oslog::line(format!("peers: a paired computer installed {app} for '{}' (setup)", ctx.principal.uid.as_str()));
    Ok(json!({"app": app, "installed": true, "version": version, "already": false}))
}

fn grant(api: &ShellApi, id: &str, ctx: &ShellCtx, args: &Value) -> Result<Value, CallError> {
    let cap = args.get("capability").and_then(Value::as_str).unwrap_or("");
    let write = args.get("write").and_then(Value::as_bool).unwrap_or(false);
    let c = CAPABILITIES.iter().find(|c| c.id == cap).ok_or_else(|| err("bad_args", format!("unknown capability '{cap}'")))?;
    if !c.by_app {
        return Err(err("permission", format!("'{cap}' is turned on only on this computer (Settings > Paired computers)")));
    }
    let gs = BTreeMap::from([(cap.to_string(), Grant { on: true, write })]);
    api.core.peers.set(ctx.principal.uid.as_str(), id, None, Some(&gs)).map_err(CallError::from)?;
    api.core.peer_links.send_hello(id, &api.core.peers.own_name(), crate::peerlink::grants_write(api, id));
    crate::oslog::line(format!("peers: paired computer {id} turned on '{cap}' (write {write}) for '{}' (setup)", ctx.principal.uid.as_str()));
    Ok(json!({"capability": cap, "on": true, "write": write}))
}

/// SERVER-READY-1: an address anyone on the internet can reach: not loopback, private, link-local, shared (100.64/10) or unset.
pub fn is_public(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let [x, y, ..] = a.octets();
            !(a.is_loopback() || a.is_private() || a.is_link_local() || a.is_unspecified() || a.is_broadcast() || a.is_multicast() || x == 0 || (x == 100 && (64..128).contains(&y)))
        }
        IpAddr::V6(a) => {
            let first = a.segments()[0];
            !(a.is_loopback() || a.is_unspecified() || a.is_multicast() || (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80 || a.to_ipv4_mapped().is_some())
        }
    }
}

/// SERVER-READY-1: the addresses a domain must point at to reach this computer. Its own address on the way out when that one is
/// public (most rented servers); else (a cloud that maps a public address onto a private one) what its own https name points at,
/// which the owner set before installing. Empty when neither is public: never a guess.
pub fn public_addresses(own_name: Option<&str>) -> Vec<String> {
    let way_out = || {
        // Connecting a UDP socket sends nothing: the system only picks the address it would use (192.0.2.1 is a documentation address).
        let s = UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect("192.0.2.1:9").ok()?;
        s.local_addr().ok().map(|a| a.ip()).filter(is_public)
    };
    if let Some(ip) = way_out() {
        return vec![ip.to_string()];
    }
    let mut out: Vec<String> = Vec::new();
    for a in own_name.and_then(|n| (n, 443).to_socket_addrs().ok()).into_iter().flatten() {
        let ip = a.ip().to_string();
        if is_public(&a.ip()) && !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

/// The TCP ports something listens on, from the system's socket table (`/proc/net/tcp` and `tcp6`). `None` where that table does
/// not exist (not Linux) or cannot be read.
pub fn listening_ports() -> Option<std::collections::BTreeSet<u16>> {
    let mut out = std::collections::BTreeSet::new();
    let mut read_any = false;
    for f in ["/proc/net/tcp", "/proc/net/tcp6"] {
        if let Ok(text) = std::fs::read_to_string(f) {
            read_any = true;
            out.extend(parse_listening(&text));
        }
    }
    read_any.then_some(out)
}

/// The listening ports of one `/proc/net/tcp`-shaped table: state `0A` (LISTEN), the local address's port in hex.
pub fn parse_listening(text: &str) -> Vec<u16> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let local = f.nth(1)?;
            let state = f.nth(1)?;
            (state == "0A").then(|| u16::from_str_radix(local.rsplit(':').next()?, 16).ok()).flatten()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_public_address_is_one_a_domain_can_point_at() {
        for no in ["127.0.0.1", "127.0.1.1", "10.0.0.4", "172.17.0.1", "192.168.1.9", "169.254.1.1", "100.64.0.1", "0.0.0.0", "::1", "fe80::1", "fd00::1", "::ffff:10.0.0.1"] {
            assert!(!is_public(&no.parse().unwrap()), "{no}");
        }
        for yes in ["203.0.113.7", "100.63.0.1", "172.32.0.1", "2001:db8::1"] {
            assert!(is_public(&yes.parse().unwrap()), "{yes}");
        }
        // Whatever this machine is, nothing private is ever answered.
        assert!(public_addresses(Some("localhost")).iter().all(|a| is_public(&a.parse().unwrap())));
    }

    #[test]
    fn only_listening_sockets_are_read_from_the_table() {
        let t = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000   999        0 1 1 0 100 0 0 10 0\n\
   1: 00000000:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 2 1 0 100 0 0 10 0\n\
   2: 0100007F:1F90 0100007F:D2A4 01 00000000:00000000 00:00000000 00000000   999        0 3 1 0 20 4 30 10 -1\n";
        assert_eq!(parse_listening(t), vec![8080, 80]);
        let t6 = "  sl  local_address                         remote_address                        st\n\
   0: 00000000000000000000000000000000:01BB 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000 0 0 4 1\n";
        assert_eq!(parse_listening(t6), vec![443]);
        assert!(parse_listening("").is_empty());
    }
}
