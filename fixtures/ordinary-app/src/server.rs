// SPDX-License-Identifier: MPL-2.0
//! The app's program: a small web server of its own, with what web apps commonly have.

use serde_json::json;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Who is signed in: the value of the cookie `/api/login` sets.
const SESSION: &str = "abc123";

pub fn serve(listener: TcpListener, stop: &'static AtomicBool) {
    listener.set_nonblocking(true).expect("nonblocking");
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((s, _)) => {
                std::thread::spawn(move || {
                    let _ = s.set_nonblocking(false);
                    let _ = answer(s, stop);
                });
            }
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn send(s: &mut TcpStream, status: &str, extra: &str, ctype: &str, body: &[u8]) -> std::io::Result<()> {
    write!(s, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len())?;
    s.write_all(body)
}

fn answer(mut s: TcpStream, stop: &AtomicBool) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(20)))?;
    // The socket library reads the request itself.
    let mut first = [0u8; 8];
    if s.peek(&mut first)? >= 8 && &first == b"GET /ws " {
        s.set_read_timeout(None)?;
        let Ok(mut ws) = tungstenite::accept(s) else { return Ok(()) };
        while let Ok(m) = ws.read() {
            if m.is_text() && ws.send(tungstenite::Message::text(format!("echo {}", m.to_text().unwrap_or("")))).is_err() {
                break;
            }
        }
        return Ok(());
    }
    let mut r = BufReader::new(s.try_clone()?);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let (mut host, mut origin, mut cookie, mut length) = (String::new(), String::new(), String::new(), 0u64);
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 || h == "\r\n" {
            break;
        }
        let Some((k, v)) = h.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k.to_ascii_lowercase().as_str() {
            "host" => host = v,
            "origin" => origin = v,
            "cookie" => cookie = v,
            "content-length" => length = v.parse().unwrap_or(0),
            _ => {}
        }
    }
    let json = "application/json";
    let mut it = line.split(' ');
    let (method, target) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    // As many web servers do: a change is taken only from a page of this server's own address.
    if method == "POST" && !origin.is_empty() && origin.split("://").nth(1) != Some(&host) {
        return send(&mut s, "403 Forbidden", "", json, json!({"error": "another site", "host": host, "origin": origin}).to_string().as_bytes());
    }
    match (method, target) {
        ("GET", "/health") => send(&mut s, "200 OK", "", json, b"{\"ok\":true}"),
        ("GET", "/api/hello?who=you") => send(&mut s, "200 OK", "", json, json!({"hello": "you"}).to_string().as_bytes()),
        ("POST", "/api/login") => send(&mut s, "200 OK", &format!("Set-Cookie: session={SESSION}; Path=/; HttpOnly; SameSite=Lax\r\nSet-Cookie: theme=dark; Path=/\r\n"), json, b"{\"ok\":true}"),
        ("GET", "/api/me") => {
            let mine = cookie.split(';').any(|c| c.trim() == format!("session={SESSION}"));
            send(&mut s, if mine { "200 OK" } else { "401 Unauthorized" }, "", json, json!({"signedIn": mine, "cookie": cookie}).to_string().as_bytes())
        }
        ("POST", "/api/upload") => {
            let (mut n, mut sum, mut buf) = (0u64, 0u64, vec![0u8; 64 * 1024]);
            while n < length {
                let k = r.read(&mut buf)?;
                if k == 0 {
                    break;
                }
                sum += buf[..k].iter().map(|b| *b as u64).sum::<u64>();
                n += k as u64;
            }
            send(&mut s, "200 OK", "", json, json!({"bytes": n, "sum": sum}).to_string().as_bytes())
        }
        ("POST", "/api/form") => {
            let mut b = vec![0u8; length.min(1024) as usize];
            r.read_exact(&mut b)?;
            send(&mut s, "200 OK", "", "text/html; charset=utf-8", &[b"<!doctype html><body>got ", &b[..], b"</body>"].concat())
        }
        ("GET", "/api/old") => send(&mut s, "302 Found", "Location: /api/hello?who=you\r\n", "text/plain", b""),
        // Many frameworks name the whole address they were asked at.
        ("GET", "/api/old-full") => send(&mut s, "302 Found", &format!("Location: http://{host}/api/hello?who=you\r\n"), "text/plain", b""),
        ("GET", "/api/report.csv") => send(&mut s, "200 OK", "Content-Disposition: attachment; filename=\"report.csv\"\r\n", "text/csv", b"a,b\r\n1,2\r\n"),
        ("GET", "/about") => send(&mut s, "200 OK", "", "text/html; charset=utf-8", b"<!doctype html><title>About</title><p id=\"about\">a page the program makes</p><script src=\"/assets/about.js\"></script>"),
        ("GET", "/api/events") => {
            write!(s, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
            for n in 0u64.. {
                write!(s, "data: {n}\n\n")?;
                s.flush()?;
                std::thread::sleep(Duration::from_millis(200));
                if stop.load(Ordering::SeqCst) {
                    break;
                }
            }
            Ok(())
        }
        _ => send(&mut s, "404 Not Found", "", json, b"{\"error\":\"not found\"}"),
    }
}
