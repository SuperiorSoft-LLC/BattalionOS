// SPDX-License-Identifier: MPL-2.0
use super::*;
use crate::remote::quoted;

#[derive(Default)]
struct Lines(Mutex<Vec<String>>);
impl Watch for Lines {
    fn step(&self, _: Step) {}
    fn sent(&self, _: u64, _: u64) {}
    fn line(&self, l: &str) {
        self.0.lock().unwrap().push(l.into());
    }
}

const OUTPUT: &str = "bos-install: installed BattalionOS 0.3.0\nthe reason of another program\nbos-install: https://os.example.com answers\n\nBattalionOS is running on this server.\n\n  Sign in:   https://os.example.com/\n             Person: owner    Password: shown by   cat /etc/bos/owner-password\n    2. Paste this, then Next, then Pair:\n         battalion://peer?url=https%3A%2F%2Fos.example.com&code=SECRET-1\n    3. On the server's row\n";

/// The log comes in pieces of any size: the shown lines are the same, and the link is never one of them.
#[test]
fn the_link_is_taken_and_never_shown() {
    for size in [1, 7, 64, 4096] {
        let (w, mut log) = (Lines::default(), Log::default());
        OUTPUT.as_bytes().chunks(size).for_each(|c| log.take(c, &w));
        assert_eq!(log.read, OUTPUT.len() as u64);
        assert_eq!(*w.0.lock().unwrap(), ["installed BattalionOS 0.3.0", "the reason of another program", "https://os.example.com answers"], "in pieces of {size}");
        assert_eq!(log.link.as_deref(), Some("battalion://peer?url=https%3A%2F%2Fos.example.com&code=SECRET-1"));
    }
}

#[test]
fn the_installer_does_not_ask_for_a_line_nobody_pasted() {
    let (w, mut log) = (Lines::default(), Log::default());
    log.take(b"bos-install: os.example.com does not point anywhere yet. Wait a few minutes, then paste the same line again\n", &w);
    assert_eq!(*w.0.lock().unwrap(), ["os.example.com does not point anywhere yet. Wait a few minutes, then add the server here again"]);
    assert_eq!(log.last, w.0.lock().unwrap()[0], "the reason is the same sentence");
}

#[test]
fn a_server_that_cannot_be_set_up_is_refused_before_anything_is_sent() {
    let good = "os=debian\narch=x86_64\nsystemd=1\nrights=sudo\nfree=9000\n";
    let why = |from: &str, to: &str| Found::read(&good.replace(from, to)).refusal("ann", 100 << 20);
    assert_eq!(why("-", "-"), None);
    assert!(why("debian", "fedora").unwrap().contains("'fedora'"));
    assert!(why("x86_64", "aarch64").unwrap().contains("aarch64"));
    assert!(why("systemd=1\n", "").unwrap().contains("systemd"));
    assert!(why("rights=sudo", "rights=none").unwrap().contains("ann may not use sudo"));
    assert!(why("free=9000", "free=500").unwrap().contains("only 500 MB"));
}

#[test]
fn only_a_plain_name_goes_into_the_script() {
    for d in ["os.example.com", "a-b.c1.io"] {
        assert!(valid_domain(d), "{d}");
    }
    for d in ["", "localhost", "203.0.113.5", "OS.example.com", "a b.c", "a.b;reboot", "$(x).b", "'.b", "-a.b", ".a.b", "a..b", "a.b.", "a.b\nc"] {
        assert!(!valid_domain(d), "{d:?}");
    }
    assert_eq!(quoted("a'b"), r"'a'\''b'");
}

/// Root compares the SHA-256, then the signature is checked without rights, and only then the installer starts.
#[test]
fn nothing_of_the_kit_runs_as_root_before_both_checks() {
    let job = Job {
        target: SshTarget { host: "h".into(), port: 22, user: "root".into() },
        auth: SshAuth::Agent(None),
        fingerprint: String::new(),
        kit: Kit { file: PathBuf::new(), about: String::new(), sha256: "ab".repeat(32), size: 1 },
        domain: "os.example.com".into(),
        acme: None,
    };
    let s = start_script("/var/tmp/bos-kit.Ab1", &job);
    let at = |t: &str| s.find(t).unwrap_or_else(|| panic!("no {t}"));
    assert!(at("cp -- /var/tmp/bos-kit.Ab1/kit ") < at("sha256sum kit.tar.gz"), "what is compared is root's own copy");
    assert!(at("sha256sum kit.tar.gz") < at("tar -xzf"));
    assert!(at("tar -xzf") < at("runuser -u nobody --"));
    assert!(at("runuser -u nobody --") < at("systemd-run"));
}

#[test]
fn a_refusal_says_what_to_do() {
    let s = Stop::from(SshError::AuthRejected { user: "root".into(), method: "password" });
    assert_eq!(s.code, "sign-in");
    assert!(s.text.contains("use a key"));
    let s = Stop::from(SshError::HostKeyChanged { host: "h".into(), port: 22, fingerprint: "SHA256:x".into(), known_hosts_line: Some(1) });
    assert_eq!(s.code, "host-key-changed");
    assert!(s.text.contains("do not go on"));
}
