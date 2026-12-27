// SPDX-License-Identifier: MPL-2.0
//! What runs on the server: the look, root's part, the reading of the job's log. Text only, so it is tested without a server.

use crate::{Job, Watch};

/// Root's folder of the job on the server, and the job.
pub const WORK: &str = "/var/lib/bos-kit";
const UNIT: &str = "bos-kit-install";
/// The installer's line after which it prints how to sign in and the pairing link: nothing from here on is shown.
const DONE_LINE: &str = "BattalionOS is running on this server.";
const LINK: &str = "battalion://";
const PREFIX: &str = "bos-install: ";

/// A name the installer takes (the same rule, checked here so that nothing is sent for a typing mistake).
pub fn valid_domain(d: &str) -> bool {
    let ok = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-';
    // An IP address: no certificate is made for one, which would show only after everything is installed.
    let number = d.rsplit('.').next().is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()));
    d.len() <= 253 && d.contains('.') && d.bytes().all(ok) && !d.starts_with(['.', '-']) && !d.ends_with('.') && !d.contains("..") && !number
}

/// What the look at the server found (`key=value` lines of [`LOOK`]).
#[derive(Debug, Default, PartialEq)]
pub struct Found {
    os: String,
    arch: String,
    systemd: bool,
    /// `root`, `sudo` (no password asked) or `none`.
    pub rights: String,
    free_mb: u64,
    /// An installation started before still runs.
    pub running: bool,
}

pub const LOOK: &str = r#"os=$(. /etc/os-release 2>/dev/null; echo "${ID:-}"); echo "os=$os"; echo "arch=$(uname -m)"
[ -d /run/systemd/system ] && echo systemd=1
if [ "$(id -u)" = 0 ]; then echo rights=root; elif sudo -n true 2>/dev/null; then echo rights=sudo; else echo rights=none; fi
echo "free=$(df -Pk /var/tmp | awk 'NR == 2 { print int($4 / 1024) }')"
systemctl is-active --quiet bos-kit-install 2>/dev/null && echo running=1
exit 0
"#;

impl Found {
    pub fn read(text: &str) -> Found {
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").trim().to_string();
        Found { os: get("os"), arch: get("arch"), systemd: get("systemd") == "1", rights: get("rights"), free_mb: get("free").parse().unwrap_or(0), running: get("running") == "1" }
    }

    /// The refusals of install.sh that can be known before the kit is sent, and the one that is only this way's (rights).
    pub fn refusal(&self, user: &str, kit: u64) -> Option<String> {
        let need = kit.saturating_mul(6) / (1024 * 1024) + 100;
        if !["debian", "ubuntu"].contains(&self.os.as_str()) {
            return Some(format!("BattalionOS runs on Debian or Ubuntu, and this server has '{}'", if self.os.is_empty() { "unknown" } else { &self.os }));
        }
        if self.arch != "x86_64" {
            return Some(format!("BattalionOS runs on x86_64, and this server is {}", self.arch));
        }
        if !self.systemd {
            return Some("systemd is not running on this server: BattalionOS runs as a systemd service".into());
        }
        if !["root", "sudo"].contains(&self.rights.as_str()) {
            return Some(format!("setting up a server needs root, and {user} may not use sudo without typing a password. Sign in as root, or let {user} use sudo without one"));
        }
        (self.free_mb < need).then(|| format!("only {} MB of disk is free on this server, and setting it up needs {need} MB at first. Free some space or take a larger disk", self.free_mb))
    }

    /// The shell that takes a script as root from its stdin: nothing of ours is on a command line there.
    pub fn root_shell(&self) -> &'static str {
        if self.rights == "root" {
            "sh -s"
        } else {
            "sudo -n sh -s"
        }
    }
}

pub(crate) fn quoted(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Root's part. `from` is the folder the server made for the kit; every value was checked before (`crate::run`).
pub fn start_script(from: &str, job: &Job) -> String {
    let (sha, domain) = (&job.kit.sha256, &job.domain);
    let (mut more, mut pem_file) = (String::new(), String::new());
    if let Some((url, pem)) = &job.acme {
        more = format!(" --acme-ca {}", quoted(url));
        if let Some(pem) = pem {
            pem_file = format!("printf %s {} > acme-root.pem\n", quoted(pem));
            more.push_str(&format!(" --acme-ca-root {WORK}/acme-root.pem"));
        }
    }
    format!(
        r#"set -eu
umask 077
if systemctl is-active --quiet {UNIT} 2>/dev/null; then echo "another installation runs on this server" >&2; exit 1; fi
rm -rf {WORK}
mkdir {WORK}
cd {WORK}
cp -- {from}/kit kit.tar.gz
cp -- {from}/kit.json kit.json
got=$(sha256sum kit.tar.gz | cut -d' ' -f1)
if [ "$got" != {sha} ]; then cd /; rm -rf {WORK}; echo "it did not arrive as it was sent (SHA-256 $got)" >&2; exit 1; fi
mkdir x
tar -xzf kit.tar.gz -C x --no-same-owner ./bin/bos-server ./install.sh
chmod 0711 {WORK} x x/bin
chmod 0755 x/bin/bos-server
chmod 0644 kit.tar.gz kit.json
if ! runuser -u nobody -- {WORK}/x/bin/bos-server kit-check {WORK}/kit.tar.gz {WORK}/kit.json > /dev/null 2> check.err; then
  head -c 600 check.err >&2; cd /; rm -rf {WORK}; exit 1
fi
{pem_file}cat > run <<'END'
cd /
exec > {WORK}/log 2>&1
if sh {WORK}/x/install.sh --bundle {WORK}/kit.tar.gz --sha256 {sha} --domain {domain}{more}; then r=0; else r=1; fi
echo $r > {WORK}/rc.new
mv {WORK}/rc.new {WORK}/rc
END
: > log
systemctl reset-failed {UNIT} 2>/dev/null || true
systemd-run --quiet --unit={UNIT} --collect sh {WORK}/run
"#
    )
}

/// How the job stands, as the exit status of [`follow_script`].
pub const RUNS: u32 = 10;
pub const ENDED_WELL: u32 = 11;
pub const STOPPED: u32 = 12;
pub const GONE: u32 = 13;

/// The log from byte `at` on. The end is looked at before the log is read, so the log is whole when the end was seen.
pub fn follow_script(at: u64) -> String {
    format!(
        "cd {WORK} 2>/dev/null || exit {GONE}\nr=\n[ ! -f rc ] || r=$(cat rc)\na=1\nsystemctl is-active --quiet {UNIT} || a=0\ntail -c +{} log\ncase \"$r\" in 0) exit {ENDED_WELL} ;; ?*) exit {STOPPED} ;; esac\n[ $a = 1 ] || exit {GONE}\nexit {RUNS}\n",
        at + 1
    )
}

/// The installer's output: whole lines go on, up to the part with the sign-in and the link.
#[derive(Default)]
pub struct Log {
    /// Bytes taken: where a new connection goes on.
    pub read: u64,
    rest: Vec<u8>,
    done: bool,
    pub link: Option<String>,
    /// The last line shown: the reason, when it stopped.
    pub last: String,
}

impl Log {
    pub fn take(&mut self, bytes: &[u8], watch: &dyn Watch) {
        self.read += bytes.len() as u64;
        self.rest.extend_from_slice(bytes);
        while let Some(n) = self.rest.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=n).collect();
            self.line(String::from_utf8_lossy(&line).trim(), watch);
        }
    }

    fn line(&mut self, line: &str, watch: &dyn Watch) {
        if let Some(i) = line.find(LINK) {
            self.link = line[i..].split_whitespace().next().map(str::to_string);
            return;
        }
        self.done |= line == DONE_LINE;
        if self.done || line.is_empty() {
            return;
        }
        // The installer talks to someone who pasted its line; here nobody did.
        let said = line.strip_prefix(PREFIX).unwrap_or(line).replace("paste the same line again", "add the server here again");
        watch.line(&said);
        self.last = said;
    }
}
