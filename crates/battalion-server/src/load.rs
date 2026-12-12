// SPDX-License-Identifier: MPL-2.0
//! WEB-7: `bos-server load --users N --duration 10m` (feature `load`, dev only): the answer to "how far does this droplet go".
//! It makes a test home with N test people, starts the core and the gateway on it (login on, port 0), signs every person in over
//! HTTP like a browser and replays a call mix until the time is up. The report is the telemetry of that run (design 6.3).

use crate::{Gateway, Options, WebSettings};
use battalion_host::auth::{self, Credential, Providers, PASSWORD};
use battalion_host::telemetry::{Rollup, Timing};
use battalion_host::{Paths, UserId};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What a run is told. Every number is here, named.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadOptions {
    pub users: usize,
    pub duration: Duration,
    /// A person's pause between two requests.
    pub think_ms: u64,
    /// Longest an HTTP answer is waited for.
    pub read_timeout_ms: u64,
    /// The password of every test person (a throwaway home).
    pub password: String,
    /// The quantiles the report prints (p50, p95, p99).
    pub quantiles: [f64; 3],
    /// How many per-call rows the report lists.
    pub top_calls: usize,
}

impl Default for LoadOptions {
    fn default() -> Self {
        // limits:begin
        LoadOptions { users: 10, duration: Duration::from_secs(60), think_ms: 200, read_timeout_ms: 30_000, password: "load-test-pw-1".into(), quantiles: [0.5, 0.95, 0.99], top_calls: 12 }
        // limits:end
    }
}

/// `30s`, `10m`, `2h` (a bare number is seconds).
pub fn parse_duration(s: &str) -> Result<Duration, String> {
    let s = s.trim();
    let (num, unit) = match s.char_indices().find(|(_, c)| !c.is_ascii_digit()) {
        Some((i, _)) => s.split_at(i),
        None => (s, "s"),
    };
    let n: u64 = num.parse().map_err(|_| format!("'{s}' is not a duration (30s, 10m, 2h)"))?;
    let per = match unit {
        "s" => 1,
        "m" => 60,        // not-a-limit: seconds in a minute
        "h" => 3600,      // not-a-limit: seconds in an hour
        _ => return Err(format!("'{s}' is not a duration (30s, 10m, 2h)")),
    };
    Ok(Duration::from_secs(n.saturating_mul(per)))
}

/// The call mix: shell commands every signed-in person may run, so the run measures the core and not refusals.
const MIX: &[&str] = &["os_catalog", "os_login_status", "os_update_state", "os_auto_update_get"];

fn http(addr: SocketAddr, read_timeout_ms: u64, method: &str, path: &str, headers: &[(&str, String)], body: Option<&Value>) -> Option<(u16, String)> {
    let mut s = TcpStream::connect(addr).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(read_timeout_ms))).ok()?;
    let b = body.map(Value::to_string).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n");
    for (n, v) in headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if body.is_some() {
        head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", b.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).ok()?;
    s.write_all(b.as_bytes()).ok()?;
    let mut out = Vec::new();
    s.read_to_end(&mut out).ok()?;
    let raw = String::from_utf8_lossy(&out).to_string();
    let status = raw.split(' ').nth(1)?.parse().ok()?;
    Some((status, raw))
}

/// Sign `user` in over HTTP: the cookie and the CSRF token.
fn sign_in(addr: SocketAddr, o: &LoadOptions, user: &str) -> Option<(String, String)> {
    let (status, raw) = http(addr, o.read_timeout_ms, "POST", "/v1/login", &[], Some(&json!({"user": user, "password": o.password})))?;
    if status != crate::http::OK {
        return None;
    }
    let cookie = raw.lines().find_map(|l| l.strip_prefix("Set-Cookie: bos_sid=")).map(|v| v.split(';').next().unwrap_or("").to_string())?;
    let body: Value = serde_json::from_str(raw.split("\r\n\r\n").nth(1)?).ok()?;
    let csrf = body["value"]["csrf"].as_str().or_else(|| body["csrf"].as_str())?.to_string();
    Some((cookie, csrf))
}

/// A throwaway home with `o.users` people (role user) and the owner, password sign-in, login on.
pub fn make_home(paths: &Paths, o: &LoadOptions) -> Result<Vec<String>, String> {
    battalion_host::userreg::save_users(paths, &battalion_host::userreg::Users::default()).map_err(|e| e.to_string())?;
    let ps = Providers::shipped();
    let mut names = Vec::new();
    for i in 0..o.users {
        let id = format!("load{i}");
        battalion_host::usermgmt::add(paths, &id, &id, "user", 0).map_err(|e| e.to_string())?;
        auth::enroll(paths, &ps, &UserId::new(&id).map_err(|e| e.to_string())?, PASSWORD, &Credential::secret(&o.password)).map_err(|e| format!("{e:?}"))?;
        names.push(id);
    }
    auth::enroll(paths, &ps, &UserId::owner(), PASSWORD, &Credential::secret(&o.password)).map_err(|e| format!("{e:?}"))?;
    auth::set_login(paths, &ps, true).map_err(|e| format!("{e:?}"))?;
    Ok(names)
}

/// Run the load on `paths` (made by [`make_home`]) and answer the report text.
pub fn run(paths: Paths, people: Vec<String>, o: &LoadOptions) -> Result<String, String> {
    let booted = crate::start_core(paths.clone());
    let settings = WebSettings { listen: "127.0.0.1:0".into(), ..WebSettings::default() };
    let gateway = Gateway::start_with(booted.shell.clone(), settings, Options { sign_in: true, ..Options::default() }).map_err(|e| e.to_string())?;
    let telemetry = booted.shell.telemetry().clone();
    telemetry.start(true);
    let addr = gateway.addr();
    let began = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let deadline = Instant::now() + o.duration;
    let (done, failed) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let stop = Arc::new(AtomicBool::new(false));
    let threads: Vec<_> = people
        .into_iter()
        .map(|user| {
            let (o, done, failed, stop) = (o.clone(), done.clone(), failed.clone(), stop.clone());
            std::thread::spawn(move || {
                let Some((cookie, csrf)) = sign_in(addr, &o, &user) else {
                    failed.fetch_add(1, Ordering::Relaxed);
                    return;
                };
                let cookie = ("Cookie", format!("bos_sid={cookie}"));
                let mut i = 0usize;
                while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                    let cmd = MIX[i % MIX.len()];
                    i += 1;
                    let ok = if i % (MIX.len() + 1) == 0 {
                        http(addr, o.read_timeout_ms, "GET", "/v1/session", std::slice::from_ref(&cookie), None).is_some_and(|(s, _)| s == crate::http::OK)
                    } else {
                        let h = [cookie.clone(), (crate::signin::CSRF_HEADER, csrf.clone())];
                        http(addr, o.read_timeout_ms, "POST", "/v1/call", &h, Some(&json!({"cmd": cmd, "args": {}}))).is_some_and(|(s, _)| s == crate::http::OK)
                    };
                    (if ok { &done } else { &failed }).fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(Duration::from_millis(o.think_ms));
                }
            })
        })
        .collect();
    for t in threads {
        let _ = t.join();
    }
    stop.store(true, Ordering::Relaxed);
    // Take one last sample and write the minute in hand, then read the run back.
    telemetry.sample_at(began + o.duration.as_secs(), &telemetry.settings());
    telemetry.flush_now();
    let lines = telemetry.range(began - began % battalion_host::telemetry::SECS_PER_MINUTE, u64::MAX, "minute");
    let bounds = telemetry.settings().bucket_ms;
    drop(gateway);
    Ok(report(&lines, &bounds, o, done.load(Ordering::Relaxed), failed.load(Ordering::Relaxed)))
}

/// The telemetry of a run as text: the host against its limit, the cost of each app, the latency of each call.
pub fn report(lines: &[Rollup], bounds: &[u64], o: &LoadOptions, ok: u64, failed: u64) -> String {
    let mb = |b: u64| b / (1024 * 1024); // not-a-limit: bytes in a megabyte
    let mut out = format!("bos-server load: {} people for {:?}; {ok} requests answered, {failed} failed\n", o.users, o.duration);
    let cpu_max = lines.iter().filter_map(|l| l.host.cpu_max).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x))));
    let cpu_avg = {
        let v: Vec<f64> = lines.iter().filter_map(|l| l.host.cpu).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    };
    let limit = lines.iter().rev().find_map(|l| l.host.cpu_limit).map(|c| format!("{c} CPUs")).unwrap_or_else(|| "no CPU limit seen".into());
    out.push_str(&format!("cpu: avg {}  peak {}  ({limit})\n", cpu_avg.map_or("n/a".into(), |c| format!("{c:.1}%")), cpu_max.map_or("n/a".into(), |c| format!("{c:.1}%"))));
    let mem = lines.iter().filter_map(|l| l.host.mem_used).max();
    let mem_limit = lines.iter().rev().find_map(|l| l.host.mem_limit);
    out.push_str(&format!("memory: peak {} MB of {}\n", mem.map_or("n/a".into(), |m| mb(m).to_string()), mem_limit.map_or("no limit seen".into(), |m| format!("{} MB limit", mb(m)))));
    out.push_str(&format!("people: {} sessions, {} sockets at the peak\n", lines.iter().map(|l| l.sessions).max().unwrap_or(0), lines.iter().map(|l| l.sockets).max().unwrap_or(0)));
    let mut apps: std::collections::BTreeMap<(String, String), (f64, u64)> = Default::default();
    for p in lines.iter().flat_map(|l| &l.procs) {
        let e = apps.entry((p.user.clone(), p.app.clone())).or_default();
        e.0 = e.0.max(p.cpu.unwrap_or(0.0));
        e.1 = e.1.max(p.rss);
    }
    for ((user, app), (cpu, rss)) in &apps {
        out.push_str(&format!("app {app} ({user}): peak cpu {cpu:.1}%  rss {} MB\n", mb(*rss)));
    }
    let mut calls: std::collections::BTreeMap<&String, Timing> = Default::default();
    for (k, t) in lines.iter().flat_map(|l| &l.calls) {
        calls.entry(k).or_default().merge(t);
    }
    let mut rows: Vec<_> = calls.into_iter().collect();
    rows.sort_by(|a, b| b.1.n.cmp(&a.1.n));
    out.push_str("call                          count  errors   p50   p95   p99 (ms)\n");
    for (name, t) in rows.into_iter().take(o.top_calls) {
        let q = |p: f64| t.quantile(bounds, p).map_or("-".into(), |v| v.to_string());
        out.push_str(&format!("{name:<28} {:>6} {:>7} {:>5} {:>5} {:>5}\n", t.n, t.err.values().sum::<u64>(), q(o.quantiles[0]), q(o.quantiles[1]), q(o.quantiles[2])));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("10m"), Ok(Duration::from_secs(600)));
        assert_eq!(parse_duration("30"), Ok(Duration::from_secs(30)));
        assert_eq!(parse_duration("2h"), Ok(Duration::from_secs(7200)));
        assert!(parse_duration("ten").is_err() && parse_duration("5x").is_err() && parse_duration("").is_err());
    }

    #[test]
    fn a_short_run_reports_the_calls_it_made() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::new(d.path().join("os"));
        paths.ensure().unwrap();
        let o = LoadOptions { users: 2, duration: Duration::from_secs(2), think_ms: 20, ..LoadOptions::default() };
        let people = make_home(&paths, &o).unwrap();
        let text = run(paths, people, &o).unwrap();
        assert!(text.contains("2 people") && text.contains("os_catalog"), "{text}");
        assert!(!text.contains("0 requests answered"), "{text}");
    }
}
