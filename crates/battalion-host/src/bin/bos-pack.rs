// SPDX-License-Identifier: MPL-2.0
//! BOS-SDK-LIGHT-1: `bos-pack`, package and sign a BattalionOS app with no Node. The same files as the page-app template's
//! `scripts/package.mjs`, written by the OS's own packer (`battalion_host::armory::pack`, next to the package check).
//!
//! ```text
//! bos-pack <app-folder> [--out <dir>] [--key <file>] [--base-url <https://.../>] [--platforms a,b] [--channel <name>]
//! bos-pack --new-key <file>        make an unprotected minisign key (<file>, and its public half <file>.pub)
//! bos-pack bake <definition.json> <out-dir> [--views manage,table] [--id <app-id>] [--force] [--embed]
//! bos-pack submit <app-folder> [--release-dir <out>] [--feed <https url>] [--public-key <file>] [--dry-run] ...
//! ```
//! APPS-SUBMIT-1 `submit`: the catalog entry of a released app, checked like the catalog repository's PR check, and the
//! pull request that adds it (with `gh`; without it, or with `--dry-run`, the steps are printed). See `submit/mod.rs`.
//! CRUD-6 `bake`: a plain no-build app that mounts the core CRUD views (packages/crud) for one collection definition,
//! checked with packages/crud/collection.schema.json. A re-bake keeps a file the user edited unless `--force`.
//! CRUD-7: the baked page loads the crud library the OS serves (`/_bos/sdk/crud/1/`); `--embed` copies it into `lib/` instead.
//! `<app-folder>` holds `app.json` at its root (an unpacked app). `--out` (default `out`) is left out of the package when
//! it is inside the app folder. `--key`: a minisign secret key file without a password (`minisign -G -W`, or `--new-key`);
//! without it a THROWAWAY key signs (fine for a local test, never for a release). The key is read from the path given
//! and from nowhere else. Exit 0 = packed, 1 = refused, 64 = bad use.

use battalion_host::armory::devicekey::DeviceKey;
use battalion_host::armory::pack::{pack, PackOptions};
use std::path::PathBuf;

#[path = "bake/mod.rs"]
mod bake;
#[path = "submit/mod.rs"]
mod submit;
#[cfg(test)]
#[path = "../test_dir.rs"]
mod test_dir;

/// BOS-PACK-PLATFORMS-1: the platform keys `--platforms` takes (`<os>-<arch>` as `supervisor::platform_key` reports it).
/// A name outside this list would make a feed entry no OS ever asks for.
const PLATFORMS: &[&str] = &["windows-x86_64", "linux-x86_64", "linux-aarch64", "macos-x86_64", "macos-aarch64", "android-aarch64"];

fn usage() -> ! {
    eprintln!("usage: bos-pack <app-folder> [--out <dir>] [--key <file>] [--base-url <url>] [--platforms windows-x86_64,android-aarch64,linux-x86_64] [--channel stable]\n       bos-pack --new-key <file>
       bos-pack bake <definition.json> <out-dir> [--views manage,table] [--id <app-id>] [--force] [--embed]
       {}", submit::USAGE);
    std::process::exit(64)
}

fn fail(m: impl std::fmt::Display) -> ! {
    eprintln!("bos-pack: {m}");
    std::process::exit(1)
}

fn new_key(path: PathBuf) {
    let pubp = PathBuf::from(format!("{}.pub", path.display()));
    if path.exists() || pubp.exists() {
        fail(format!("{} or its .pub is there already; a key is never overwritten", path.display()));
    }
    let k = DeviceKey::generate().unwrap_or_else(|e| fail(e));
    let write_new = |p: &PathBuf, text: String| {
        use std::io::Write;
        if let Some(d) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(d).unwrap_or_else(|e| fail(format!("{}: {e}", d.display())));
        }
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(p).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
        f.write_all(text.as_bytes()).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
    };
    write_new(&path, k.secret_box("bos-pack secret key (no password: keep this file private)"));
    write_new(&pubp, format!("untrusted comment: bos-pack public key\n{}\n", k.public_line()));
    println!("Made {} (secret: keep it private) and {} (public: its line goes in your catalog entry)", path.display(), pubp.display());
}

fn bake_cmd(mut args: impl Iterator<Item = String>) {
    let (mut pos, mut o) = (Vec::new(), bake::BakeOptions { views: vec![], id: None, force: false, embed: false });
    while let Some(a) = args.next() {
        match a.as_str() {
            "--views" => o.views = args.next().unwrap_or_else(|| usage()).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
            "--id" => o.id = Some(args.next().unwrap_or_else(|| usage())),
            "--force" => o.force = true,
            "--embed" => o.embed = true,
            s if s.starts_with("--") => usage(),
            _ => pos.push(a),
        }
    }
    let [def, out] = pos.as_slice() else { usage() };
    let text = std::fs::read_to_string(def).unwrap_or_else(|e| fail(format!("{def}: {e}")));
    let doc = bake::check(&text).unwrap_or_else(|ps| {
        for p in &ps {
            eprintln!("{def}: {p}");
        }
        fail(format!("{def}: {} problem(s); nothing written", ps.len()))
    });
    let done = bake::bake(&doc, std::path::Path::new(out), &o).unwrap_or_else(|e| fail(e));
    let mut kept = 0;
    for (f, a) in &done {
        let w = match a {
            bake::Action::Wrote => "wrote   ",
            bake::Action::Replaced => "replaced",
            bake::Action::Same => "same    ",
            bake::Action::Kept => {
                kept += 1;
                "KEPT    "
            }
        };
        println!("  {w} {f}");
    }
    println!("Baked {} into {}{}", doc["slug"].as_str().unwrap_or(""), out, if kept > 0 { format!(" ({kept} file(s) you edited were kept; --force replaces them)") } else { String::new() });
}

fn main() {
    let mut args = std::env::args().skip(1).peekable();
    if args.peek().map(String::as_str) == Some("bake") {
        args.next();
        return bake_cmd(args);
    }
    if args.peek().map(String::as_str) == Some("submit") {
        args.next();
        return submit::run(args, usage);
    }
    let (mut out, mut key, mut base, mut plats, mut channel, mut app) = (None, None, None, None, None, None::<String>);
    while let Some(a) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| usage());
        match a.as_str() {
            "--new-key" => return new_key(PathBuf::from(val())),
            "--out" => out = Some(val()),
            "--key" => key = Some(val()),
            "--base-url" => base = Some(val()),
            "--platforms" => plats = Some(val()),
            "--channel" => channel = Some(val()),
            "-h" | "--help" => usage(),
            s if s.starts_with("--") => usage(),
            _ if app.is_some() => usage(),
            _ => app = Some(a),
        }
    }
    let Some(app) = app else { usage() };
    let mut o = PackOptions::new(&app, out.unwrap_or_else(|| "out".into()));
    o.base_url = base;
    if let Some(p) = plats {
        o.platforms = p.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        let unknown: Vec<&str> = o.platforms.iter().map(String::as_str).filter(|p| !PLATFORMS.contains(p)).collect();
        if !unknown.is_empty() {
            fail(format!("unknown platform {}; the valid names are {}", unknown.join(", "), PLATFORMS.join(", ")));
        }
    }
    if let Some(c) = channel {
        o.channel = c;
    }
    let (k, trusted) = match &key {
        Some(path) => {
            let text = std::fs::read_to_string(path).unwrap_or_else(|e| fail(format!("{path}: {e}")));
            (DeviceKey::parse_secret(&text, &format!("the key {path}")).unwrap_or_else(|e| fail(e)), true)
        }
        None => {
            println!("No --key: signed with a THROWAWAY key. Fine for a local test; never publish this package.");
            (DeviceKey::generate().unwrap_or_else(|e| fail(e)), false)
        }
    };
    let p = pack(&o, &k).unwrap_or_else(|e| fail(e));
    println!(
        "Packed {} {} for {} into {}{}",
        p.manifest.id,
        p.manifest.version,
        o.platforms.join(", "),
        p.out_dir.display(),
        if trusted { "" } else { " (NOT TRUSTED: throwaway key)" }
    );
}
