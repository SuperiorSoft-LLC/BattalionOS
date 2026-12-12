// SPDX-License-Identifier: MPL-2.0
//! APPS-SUBMIT-1: `bos-pack submit`, the command half of [`entry`]: build and check the catalog
//! entry of a released app, write it, and open the pull request on the catalog repository with `gh` (or print the steps).
//! CORE-OUT-1: both halves live in the `bos-pack` binary; the OS library (and so the desktop and android builds) carries
//! neither (`crates/battalion-desktop/tests/dev_tooling_guard.rs`).

#[path = "entry.rs"]
pub mod entry;

use entry::{branch_name, merge_entry, pr_body, pr_plan, prepare, Submission, SubmitOptions, DEFAULT_CATALOG_REPO};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// How often, and how far apart, the first write to a fresh fork is tried (GitHub makes a fork in the background).
const FORK_READY_TRIES: u32 = 6;
const FORK_READY_WAIT_MS: u64 = 5_000;

pub const USAGE: &str = "bos-pack submit <app-folder> [--release-dir <bos-pack out>] [--feed <https url of feed.json>] [--public-key <file>]
              [--channel stable] [--summary <text>] [--homepage <https url>] [--icon-url <https url>]
              [--repo owner/name] [--out <dir>] [--catalog <catalog.json>] [--dry-run]";

struct Args {
    o: SubmitOptions,
    repo: String,
    out: PathBuf,
    catalog: Option<PathBuf>,
    dry_run: bool,
}

fn fail(m: impl std::fmt::Display) -> ! {
    eprintln!("bos-pack submit: {m}");
    std::process::exit(1)
}

fn parse(mut args: impl Iterator<Item = String>, usage: fn() -> !) -> Args {
    let (mut app, mut a) = (None::<String>, Args { o: SubmitOptions::new(""), repo: DEFAULT_CATALOG_REPO.into(), out: PathBuf::new(), catalog: None, dry_run: false });
    let mut out = None;
    while let Some(x) = args.next() {
        let mut val = || args.next().unwrap_or_else(|| usage());
        match x.as_str() {
            "--release-dir" => a.o.release_dir = Some(PathBuf::from(val())),
            "--feed" => a.o.feed_url = Some(val()),
            "--public-key" => {
                let p = val();
                a.o.public_key = Some(std::fs::read_to_string(&p).unwrap_or_else(|e| fail(format!("{p}: {e}"))));
            }
            "--channel" => a.o.channel = val(),
            "--summary" => a.o.summary = Some(val()),
            "--homepage" => a.o.homepage = Some(val()),
            "--icon-url" => a.o.icon_url = Some(val()),
            "--repo" => a.repo = val(),
            "--out" => out = Some(PathBuf::from(val())),
            "--catalog" => a.catalog = Some(PathBuf::from(val())),
            "--dry-run" => a.dry_run = true,
            s if s.starts_with("--") => usage(),
            _ if app.is_some() => usage(),
            _ => app = Some(x),
        }
    }
    let Some(app) = app else { usage() };
    a.o.app = PathBuf::from(&app);
    a.out = out.unwrap_or_else(|| a.o.release_dir.clone().unwrap_or_else(|| PathBuf::from(&app)).join("submit"));
    a
}

fn write(p: &Path, text: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).unwrap_or_else(|e| fail(format!("{}: {e}", d.display())));
    }
    std::fs::write(p, text).unwrap_or_else(|e| fail(format!("{}: {e}", p.display())));
}

/// Run `gh` and return its stdout; an error carries its stderr.
fn gh(args: &[String]) -> Result<String, String> {
    let mut c = Command::new("gh");
    c.args(args).stdin(Stdio::null());
    battalion_host::process::quiet(&mut c);
    let o = c.output().map_err(|e| format!("gh: {e}"))?;
    if o.status.success() {
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    } else {
        Err(format!("gh {}: {}", args.first().map(String::as_str).unwrap_or(""), String::from_utf8_lossy(&o.stderr).trim()))
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

fn quote(a: &str) -> String {
    if a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=+@".contains(c)) { a.to_string() } else { format!("'{}'", a.replace('\'', "'\\''")) }
}

/// The steps when there is no `gh`, or in a dry run: what to run, by hand or by `bos-pack submit` without --dry-run.
fn print_steps(a: &Args, sub: &Submission, branch: &str, entry: &Path, body: &Path, catalog: Option<&Path>) {
    let title = format!("Add {} {}", sub.entry.name, sub.version);
    let put = a.out.join("put-catalog.json");
    println!("\nTo open the pull request (bos-pack submit does these with gh when it is installed and --dry-run is left out):");
    println!("  1. fork:   gh api -X POST repos/{}/forks --jq .full_name          -> <you>/<fork>", a.repo);
    println!("  2. base:   gh api repos/{}/git/ref/heads/main --jq .object.sha     -> <sha>", a.repo);
    println!("  3. catalog.json at <sha> with your entry ({}) added or replaced{}", entry.display(), catalog.map(|c| format!(": done locally in {}", c.display())).unwrap_or_default());
    for c in pr_plan(&a.repo, "main", "<you>/<fork>", "<sha>", branch, &put, &title, body) {
        println!("  -  {}: gh {}", c.what, c.args.iter().map(|x| quote(x)).collect::<Vec<_>>().join(" "));
    }
    println!("  ({} holds {{message, content: base64 of the merged catalog.json, sha: the blob sha of catalog.json at <sha>, branch}})", put.display());
}

fn open_pr(a: &Args, sub: &Submission, branch: &str, body: &Path) -> Result<String, String> {
    use base64::Engine;
    let fork = gh(&s(&["api", "-X", "POST", &format!("repos/{}/forks", a.repo), "--jq", ".full_name"]))?;
    println!("  fork            {fork}");
    let default_branch = gh(&s(&["api", &format!("repos/{}", a.repo), "--jq", ".default_branch"]))?;
    let base_sha = gh(&s(&["api", &format!("repos/{}/git/ref/heads/{default_branch}", a.repo), "--jq", ".object.sha"]))?;
    println!("  base            {} {default_branch} at {base_sha}", a.repo);
    let file: serde_json::Value = serde_json::from_str(&gh(&s(&["api", &format!("repos/{}/contents/catalog.json?ref={base_sha}", a.repo)]))?).map_err(|e| format!("catalog.json: {e}"))?;
    let raw = base64::engine::general_purpose::STANDARD.decode(file["content"].as_str().unwrap_or("").replace(['\n', '\r'], "")).map_err(|e| format!("catalog.json: {e}"))?;
    let catalog = String::from_utf8(raw).map_err(|e| format!("catalog.json: {e}"))?;
    let (merged, replaced) = merge_entry(&catalog, &sub.entry).map_err(|e| e.to_string())?;
    let title = format!("{} {} {}", if replaced { "Update" } else { "Add" }, sub.entry.name, sub.version);
    let put = a.out.join("put-catalog.json");
    let put_body = serde_json::json!({
        "message": format!("catalog: {} {} {} (bos-pack submit)", if replaced { "update" } else { "add" }, sub.entry.id, sub.version),
        "content": base64::engine::general_purpose::STANDARD.encode(merged.as_bytes()),
        "sha": file["sha"],
        "branch": branch,
    });
    write(&put, &serde_json::to_string(&put_body).unwrap_or_default());
    let plan = pr_plan(&a.repo, &default_branch, &fork, &base_sha, branch, &put, &title, body);
    let mut last = String::new();
    for (i, c) in plan.iter().enumerate() {
        let mut tries = 0;
        last = loop {
            match gh(&c.args) {
                Ok(o) => break o,
                // A fresh fork is made in the background: its first write can come too early.
                Err(e) if i == 0 && tries + 1 < FORK_READY_TRIES && !e.contains("Reference already exists") => {
                    tries += 1;
                    std::thread::sleep(std::time::Duration::from_millis(FORK_READY_WAIT_MS));
                }
                Err(e) => return Err(format!("{}: {e}", c.what)),
            }
        };
        println!("  done            {}", c.what);
    }
    Ok(last)
}

pub fn run(args: impl Iterator<Item = String>, usage: fn() -> !) {
    let a = parse(args, usage);
    println!("Checking {} ...", a.o.app.display());
    let sub = prepare(&a.o).unwrap_or_else(|e| fail(e));
    for (c, d) in &sub.passed {
        println!("  PASS  {c}: {d}");
    }
    let entry = a.out.join("catalog-entry.json");
    let body = a.out.join("pr.md");
    write(&entry, &(sub.entry_text.clone() + "\n"));
    write(&body, &pr_body(&sub));
    println!("Wrote {} and {}", entry.display(), body.display());
    let merged = a.catalog.as_ref().map(|c| {
        let text = std::fs::read_to_string(c).unwrap_or_else(|e| fail(format!("{}: {e}", c.display())));
        let (out, replaced) = merge_entry(&text, &sub.entry).unwrap_or_else(|e| fail(e));
        let p = a.out.join("catalog.json");
        write(&p, &out);
        println!("{} {} in a copy of {}: {}", if replaced { "Replaced" } else { "Added" }, sub.entry.id, c.display(), p.display());
        p
    });
    let branch = branch_name(&sub.entry, &sub.version);
    if a.dry_run {
        println!("\n--dry-run: no pull request. The entry:\n{}", sub.entry_text);
        print_steps(&a, &sub, &branch, &entry, &body, merged.as_deref());
        return;
    }
    if gh(&s(&["--version"])).is_err() {
        println!("\nNo `gh` (GitHub CLI) found. The entry:\n{}", sub.entry_text);
        print_steps(&a, &sub, &branch, &entry, &body, merged.as_deref());
        return;
    }
    println!("Opening the pull request on {} ...", a.repo);
    match open_pr(&a, &sub, &branch, &body) {
        Ok(url) => println!("Pull request: {url}"),
        Err(e) => fail(format!("{e}\nThe entry is in {}; the steps above can be run by hand.", entry.display())),
    }
}
