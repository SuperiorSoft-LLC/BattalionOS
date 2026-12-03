// SPDX-License-Identifier: MPL-2.0
//! `bos-backup`: the database half of a service snapshot (CM-BKP-1, design section 7.4). The engine starts the helper
//! image (this binary, the PostgreSQL client and busybox) on the provider's private network with the backups volume
//! mounted, writes the binding's password to a file in the helper, and runs one of:
//!
//! ```text
//! bos-backup pg-dump    --host H --port P --user U --db D --pass-file F --out /backup/<service>/<ts>/<alias>.pgdump
//! bos-backup pg-restore --host H --port P --user U --db D --pass-file F --in  /backup/<service>/<ts>/<alias>.pgdump
//! bos-backup pg-size    --host H --port P --user U --db D --pass-file F        prints the database size in bytes
//! bos-backup version
//! ```
//!
//! - The password never reaches an argv: it is read from `--pass-file` (which is then deleted) and handed to the
//!   PostgreSQL tools as `PGPASSWORD` in their own environment only.
//! - `pg-dump` writes `pg_dump -Fc` (custom format, compressed) to `<out>.part`, syncs it, then renames it: a snapshot
//!   never holds half a dump under its final name.
//! - `pg-restore` replaces everything the binding's role owns in its database, in ONE transaction:
//!   `pg_restore -f - <dump> | psql -1 -c "DROP OWNED BY CURRENT_USER" -f -`. A failure leaves the database as it was.
//!   Tables a newer version added are dropped with the rest (its migrations are forward-only, design note C6c).
//! - Every name is checked before use (no flag, no conninfo string, no path outside `/backup`).

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// Where snapshots live inside the helper (the backups volume's mount).
const BACKUP_ROOT: &str = "/backup";
/// How long a connection attempt may take (`PGCONNECT_TIMEOUT`, seconds).
const CONNECT_TIMEOUT_S: &str = "10";
/// The largest password file read.
const MAX_PASSWORD_BYTES: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Conn {
    host: String,
    port: u16,
    user: String,
    db: String,
    pass_file: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Cmd {
    Dump { conn: Conn, out: PathBuf },
    Restore { conn: Conn, input: PathBuf },
    Size { conn: Conn },
    Version,
}

/// A host name or address: letters, digits, `.`, `-`, `:` (IPv6); never a leading `-`.
fn valid_host(s: &str) -> bool {
    !s.is_empty() && s.len() <= 253 && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'))
}

/// A role or database name as the engine provisions them: `[A-Za-z0-9_][A-Za-z0-9_-]*`. No `=` or `/`, so libpq never
/// reads it as a connection string.
fn valid_ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 63 && !s.starts_with('-') && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// An absolute path under `root` with plain components only (no `..`, no `.`).
fn under(root: &str, p: &str) -> Option<PathBuf> {
    let rest = p.strip_prefix(root)?.strip_prefix('/')?;
    let ok = !rest.is_empty()
        && rest.split('/').all(|c| !c.is_empty() && c != "." && c != ".." && !c.starts_with('-') && c.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')));
    ok.then(|| PathBuf::from(p))
}

fn usage() -> String {
    "usage: bos-backup pg-dump|pg-restore|pg-size --host H --port P --user U --db D --pass-file F [--out FILE | --in FILE] | version".into()
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    let (cmd, rest) = args.split_first().ok_or_else(usage)?;
    if cmd == "version" {
        return if rest.is_empty() { Ok(Cmd::Version) } else { Err(usage()) };
    }
    let mut flags: Vec<(&str, &str)> = Vec::new();
    let mut it = rest.iter();
    while let Some(k) = it.next() {
        let key = k.strip_prefix("--").ok_or_else(|| format!("unexpected argument {k:?}"))?;
        let v = it.next().ok_or_else(|| format!("--{key} needs a value"))?;
        if flags.iter().any(|(f, _)| *f == key) {
            return Err(format!("--{key} given twice"));
        }
        flags.push((key, v));
    }
    let get = |k: &str| flags.iter().find(|(f, _)| *f == k).map(|(_, v)| *v).ok_or_else(|| format!("--{k} is missing"));
    let allowed: &[&str] = match cmd.as_str() {
        "pg-dump" => &["host", "port", "user", "db", "pass-file", "out"],
        "pg-restore" => &["host", "port", "user", "db", "pass-file", "in"],
        "pg-size" => &["host", "port", "user", "db", "pass-file"],
        _ => return Err(usage()),
    };
    if let Some((k, _)) = flags.iter().find(|(f, _)| !allowed.contains(f)) {
        return Err(format!("--{k} is not an option of {cmd}"));
    }
    let host = get("host")?;
    let user = get("user")?;
    let db = get("db")?;
    if !valid_host(host) {
        return Err("--host is not a host name".into());
    }
    if !valid_ident(user) || !valid_ident(db) {
        return Err("--user and --db must be plain names".into());
    }
    let port: u16 = get("port")?.parse().ok().filter(|p| *p > 0).ok_or("--port is not a port")?;
    let pass_file = get("pass-file")?;
    if !pass_file.starts_with('/') || pass_file.contains("..") {
        return Err("--pass-file must be an absolute path".into());
    }
    let conn = Conn { host: host.into(), port, user: user.into(), db: db.into(), pass_file: pass_file.into() };
    match cmd.as_str() {
        "pg-dump" => Ok(Cmd::Dump { conn, out: under(BACKUP_ROOT, get("out")?).ok_or("--out must be a file under /backup")? }),
        "pg-restore" => Ok(Cmd::Restore { conn, input: under(BACKUP_ROOT, get("in")?).ok_or("--in must be a file under /backup")? }),
        _ => Ok(Cmd::Size { conn }),
    }
}

/// Reads the password file, then deletes it (it is a one-use hand-over from the engine). Trailing newlines are dropped.
fn take_password(p: &Path) -> Result<String, String> {
    let mut f = File::open(p).map_err(|e| format!("password file: {e}"))?;
    let mut s = String::new();
    f.by_ref().take(MAX_PASSWORD_BYTES + 1).read_to_string(&mut s).map_err(|e| format!("password file: {e}"))?;
    drop(f);
    let _ = fs::remove_file(p);
    if s.len() as u64 > MAX_PASSWORD_BYTES {
        return Err("password file is too large".into());
    }
    Ok(s.trim_end_matches(['\r', '\n']).to_string())
}

/// The environment every PostgreSQL tool gets: the password and a connect timeout, nothing from the caller's
/// `PG*` variables (a stray `PGSERVICE` or `PGOPTIONS` would change what runs).
fn pg_command(program: &str, password: &str) -> Command {
    let mut c = Command::new(program);
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("PG") {
            c.env_remove(k);
        }
    }
    c.env("PGPASSWORD", password).env("PGCONNECT_TIMEOUT", CONNECT_TIMEOUT_S).env("PGAPPNAME", "bos-backup");
    c
}

fn conn_args(c: &Conn) -> Vec<OsString> {
    ["-h", &c.host, "-p", &c.port.to_string(), "-U", &c.user, "-d", &c.db].iter().map(OsString::from).collect()
}

fn status_ok(what: &str, s: io::Result<std::process::ExitStatus>) -> Result<(), String> {
    match s {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("{what} failed ({s})")),
        Err(e) => Err(format!("{what} could not run: {e}")),
    }
}

fn part_path(out: &Path) -> PathBuf {
    let mut p = out.as_os_str().to_owned();
    p.push(".part");
    PathBuf::from(p)
}

fn dump(conn: &Conn, out: &Path) -> Result<(), String> {
    let password = take_password(&conn.pass_file)?;
    if let Some(dir) = out.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let part = part_path(out);
    let r = status_ok(
        "pg_dump",
        pg_command("pg_dump", &password).args(["-Fc", "--no-owner", "--no-privileges", "-f"]).arg(&part).args(conn_args(conn)).stdin(Stdio::null()).status(),
    )
    .and_then(|_| File::open(&part).and_then(|f| f.sync_all()).map_err(|e| format!("sync: {e}")))
    .and_then(|_| fs::rename(&part, out).map_err(|e| format!("rename: {e}")));
    if r.is_err() {
        let _ = fs::remove_file(&part);
    }
    r
}

fn restore(conn: &Conn, input: &Path) -> Result<(), String> {
    let password = take_password(&conn.pass_file)?;
    if !input.is_file() {
        return Err(format!("{} is not a dump", input.display()));
    }
    // The dump as SQL, piped into ONE psql transaction that first drops what the role owns.
    let mut sql = pg_command("pg_restore", &password)
        .args(["--no-owner", "--no-privileges", "-f", "-"])
        .arg(input)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("pg_restore could not run: {e}"))?;
    let pipe = sql.stdout.take().ok_or("pg_restore: no output")?;
    let applied = pg_command("psql", &password)
        .args(["-X", "-q", "-1", "-v", "ON_ERROR_STOP=1", "-c", "DROP OWNED BY CURRENT_USER", "-f", "-"])
        .args(conn_args(conn))
        .stdin(Stdio::from(pipe))
        .status();
    let produced = sql.wait();
    status_ok("psql (restore)", applied)?;
    status_ok("pg_restore", produced)
}

fn size(conn: &Conn) -> Result<u64, String> {
    let password = take_password(&conn.pass_file)?;
    let out = pg_command("psql", &password)
        .args(["-X", "-A", "-t", "-v", "ON_ERROR_STOP=1", "-c", "SELECT pg_database_size(current_database())"])
        .args(conn_args(conn))
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("psql could not run: {e}"))?;
    if !out.status.success() {
        return Err(format!("psql failed ({})", out.status));
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().map_err(|_| "psql answered no size".into())
}

fn run(cmd: Cmd) -> Result<(), String> {
    match cmd {
        Cmd::Version => {
            println!("bos-backup {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Cmd::Dump { conn, out } => dump(&conn, &out),
        Cmd::Restore { conn, input } => restore(&conn, &input),
        Cmd::Size { conn } => size(&conn).map(|n| println!("{n}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args).and_then(run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bos-backup: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_string).collect()
    }

    const C: &str = "--host postgres --port 5432 --user starbase --db starbase --pass-file /tmp/bos-pass";

    #[test]
    fn parses_the_three_commands() {
        let conn = Conn { host: "postgres".into(), port: 5432, user: "starbase".into(), db: "starbase".into(), pass_file: "/tmp/bos-pass".into() };
        assert_eq!(parse(&args(&format!("pg-dump {C} --out /backup/starbase/0000000000001/db.pgdump"))), Ok(Cmd::Dump { conn: conn.clone(), out: "/backup/starbase/0000000000001/db.pgdump".into() }));
        assert_eq!(parse(&args(&format!("pg-restore {C} --in /backup/starbase/0000000000001/db.pgdump"))), Ok(Cmd::Restore { conn: conn.clone(), input: "/backup/starbase/0000000000001/db.pgdump".into() }));
        assert_eq!(parse(&args(&format!("pg-size {C}"))), Ok(Cmd::Size { conn }));
        assert_eq!(parse(&args("version")), Ok(Cmd::Version));
    }

    #[test]
    fn refuses_flags_conninfo_and_escapes() {
        let bad = [
            "".to_string(),
            "pg-dump".into(),
            format!("pg-dump {C}"),                                            // no --out
            format!("pg-dump {C} --out /etc/passwd"),                          // outside /backup
            format!("pg-dump {C} --out /backup/../etc/x"),                     // escape
            format!("pg-dump {C} --out /backup/a/-rf"),                        // a flag as a name
            format!("pg-dump {C} --in /backup/a/x --out /backup/a/x"),         // a foreign option
            format!("pg-size {C} --host other"),                               // twice
            "pg-size --host -oProxyCommand=x --port 5432 --user u --db d --pass-file /tmp/p".into(),
            "pg-size --host h --port 5432 --user u --db dbname=x --pass-file /tmp/p".into(), // conninfo
            "pg-size --host h --port 5432 --user u --db postgres://x --pass-file /tmp/p".into(),
            "pg-size --host h --port 0 --user u --db d --pass-file /tmp/p".into(),
            "pg-size --host h --port 5432 --user u --db d --pass-file rel".into(),
            "version extra".into(),
        ];
        for b in bad {
            assert!(parse(&args(&b)).is_err(), "{b:?}");
        }
    }

    #[test]
    fn the_password_file_is_read_once_and_removed() {
        let dir = std::env::temp_dir().join(format!("bos-backup-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("pass");
        fs::write(&p, "s3cret\n").unwrap();
        assert_eq!(take_password(&p).unwrap(), "s3cret");
        assert!(!p.exists(), "deleted after reading");
        fs::write(&p, "x".repeat(MAX_PASSWORD_BYTES as usize + 1)).unwrap();
        assert!(take_password(&p).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_password_is_never_an_argument() {
        let c = Conn { host: "h".into(), port: 1, user: "u".into(), db: "d".into(), pass_file: "/tmp/p".into() };
        let cmd = pg_command("pg_dump", "hunter2");
        assert!(cmd.get_args().all(|a| a != "hunter2"));
        assert!(conn_args(&c).iter().all(|a| a != "hunter2"));
        assert!(cmd.get_envs().any(|(k, v)| k == "PGPASSWORD" && v == Some(std::ffi::OsStr::new("hunter2"))));
        assert_eq!(part_path(Path::new("/backup/s/1/db.pgdump")), PathBuf::from("/backup/s/1/db.pgdump.part"));
    }
}
