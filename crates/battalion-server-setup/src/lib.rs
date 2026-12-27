// SPDX-License-Identifier: MPL-2.0
//! SERVER-KIT-1 (docs/server-install.md): set up a new server from the desktop, over SSH, with a server kit and nothing published.
//!
//! ```text
//! host_key   connect, read the host key, send nothing: the person compares the fingerprint
//! run        sign in, accepting exactly that key
//!            look      system, rights, room (nothing is changed)
//!            send      the kit into a new private folder of the login user
//!            root      copy it out of that user's reach, compare the SHA-256 that came over this checked connection, let the kit's own
//!                      program check the signature as `nobody`, then start install.sh as a systemd job
//!            follow    read the job's log until it ends; a lost connection is made again and goes on at the same byte
//! ```
//!
//! The caller has checked the kit's signature (`battalion_host::serverkit::check`): the SHA-256 it gives is what the server compares, and
//! that is what protects there, because a new server has nothing that could check a signature.
//!
//! Secrets: a password lives in the caller's [`SshAuth`] and is used again only to reconnect. The pairing link is in the answer and never
//! in a line given to [`Watch::line`]. The job's folder on the server is root's alone and is removed at the end.

mod remote;

pub use remote::valid_domain;

use battalion_ssh::{ConnectOptions, ExecLimits, ExecOutput, HostKeyConfirm, HostKeyPolicy, KnownHosts, SshAuth, SshConnection, SshError, SshPassword, SshTarget, TofuPrompt};
use remote::{follow_script, start_script, Found, Log, ENDED_WELL, GONE, LOOK, RUNS, STOPPED, WORK};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, ReadBuf};

/// Why it stopped, for the person. `code` is for the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Stop {
    pub code: &'static str,
    pub text: String,
}

fn stop<T>(code: &'static str, text: impl Into<String>) -> Result<T, Stop> {
    Err(Stop { code, text: text.into() })
}

impl From<SshError> for Stop {
    fn from(e: SshError) -> Stop {
        let (code, text) = match &e {
            SshError::HostKeyChanged { host, .. } => (
                "host-key-changed",
                format!("{host} shows another identity than the one this computer knows for it. If you set the server up anew, forget the old one first; if not, do not go on: someone may be in between"),
            ),
            SshError::HostKeyRejected { .. } => ("host-key-changed", "the server showed another identity than the one you confirmed. Nothing was sent. Start again and compare it once more".into()),
            SshError::AuthRejected { user, method } => {
                let what = match *method {
                    "password" => "this password (many servers take no password for this user: use a key then)",
                    "agent" => "the keys of your SSH agent",
                    _ => "this computer's key",
                };
                ("sign-in", format!("the server did not accept {what} for {user}"))
            }
            SshError::Locked => ("locked", "unlock the keystore first: this computer's key is in it".into()),
            SshError::Agent(t) => ("agent", t.clone()),
            SshError::Timeout(_) => ("connection", "the server does not answer in time".into()),
            _ => ("connection", format!("the connection to the server failed: {e}")),
        };
        Stop { code, text }
    }
}

/// The numbers (`os.json` `serverSetup`).
#[derive(Debug, Clone)]
pub struct Limits {
    pub connect: Duration,
    /// One short command.
    pub command: Duration,
    /// Sending the kit.
    pub send: Duration,
    /// The whole installation (Docker and the certificate take the time).
    pub install: Duration,
    /// How long a lost connection is tried again while the installer works on.
    pub reconnect: Duration,
    /// How often the job's log is read.
    pub poll: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        let s = Duration::from_secs;
        Limits { connect: s(15), command: s(60), send: s(3600), install: s(2700), reconnect: s(300), poll: s(1) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    SigningIn,
    Looking,
    Sending,
    Checking,
    Installing,
}

/// What the caller hears while it runs.
pub trait Watch: Send + Sync {
    fn step(&self, step: Step);
    /// Of the kit, while [`Step::Sending`].
    fn sent(&self, bytes: u64, total: u64);
    /// One line of the installer, without secrets.
    fn line(&self, line: &str);
    /// Asked until the installer starts; from then on it runs to its end.
    fn cancelled(&self) -> bool {
        false
    }
}

/// A checked kit on this computer.
#[derive(Debug, Clone)]
pub struct Kit {
    pub file: PathBuf,
    /// The text of its `kit.json`.
    pub about: String,
    /// Lower-case hex, from the check of the signature.
    pub sha256: String,
    pub size: u64,
}

#[derive(Clone)]
pub struct Job {
    pub target: SshTarget,
    pub auth: SshAuth,
    /// The host key the person confirmed (`SHA256:...`).
    pub fingerprint: String,
    pub kit: Kit,
    /// The server's own https name.
    pub domain: String,
    /// Another certificate authority than Let's Encrypt: its directory url, and the PEM root of that url's own https.
    pub acme: Option<(String, Option<String>)>,
}

/// A host key, as `ssh-keygen -lf` prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct HostKey {
    pub algorithm: String,
    pub fingerprint: String,
}

/// Accepts exactly `want` (`None`: nothing), and keeps what it was shown.
struct Exactly {
    want: Option<String>,
    seen: Mutex<Option<HostKey>>,
}

impl HostKeyConfirm for Exactly {
    fn confirm(&self, p: TofuPrompt) -> Pin<Box<dyn Future<Output = bool> + Send + '_>> {
        let ok = self.want.as_deref() == Some(p.fingerprint.as_str());
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(HostKey { algorithm: p.algorithm, fingerprint: p.fingerprint });
        Box::pin(async move { ok })
    }
}

/// Read the server's host key. Nothing is sent and nothing is remembered: `empty` is a folder with no known hosts.
pub async fn host_key(target: &SshTarget, empty: &Path, limits: &Limits) -> Result<HostKey, Stop> {
    let confirm = Arc::new(Exactly { want: None, seen: Mutex::new(None) });
    let policy = HostKeyPolicy::Tofu { known_hosts: KnownHosts::in_dir(empty), confirm: confirm.clone() };
    // Never used: the key is declined before any login.
    let auth = SshAuth::Password(SshPassword::new(String::new()));
    let r = SshConnection::connect(target, &auth, policy, &options(limits)).await;
    let seen = confirm.seen.lock().unwrap_or_else(|e| e.into_inner()).take();
    match (seen, r) {
        (Some(k), _) => Ok(k),
        (None, Err(e)) => Err(e.into()),
        (None, Ok(_)) => stop("connection", "the server showed no identity"),
    }
}

fn options(l: &Limits) -> ConnectOptions {
    ConnectOptions { connect_timeout: l.connect, keepalive_interval: Some(Duration::from_secs(10)), keepalive_max: 3 }
}

/// Counts what was read of the kit.
struct Counted<R> {
    inner: R,
    n: Arc<AtomicU64>,
    total: u64,
    watch: Arc<dyn Watch>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Counted<R> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        if self.watch.cancelled() {
            return Poll::Ready(Err(std::io::Error::other("cancelled")));
        }
        let before = buf.filled().len();
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        let got = (buf.filled().len() - before) as u64;
        if got > 0 {
            let n = self.n.fetch_add(got, Ordering::Relaxed) + got;
            self.watch.sent(n, self.total);
        }
        r
    }
}

struct Run<'a> {
    job: &'a Job,
    known: &'a Path,
    limits: &'a Limits,
    watch: Arc<dyn Watch>,
}

/// Set the server up. `known` is the OS's SSH folder: the confirmed host key is remembered there. Answers the pairing link.
pub async fn run(job: &Job, known: &Path, limits: &Limits, watch: Arc<dyn Watch>) -> Result<String, Stop> {
    if !valid_domain(&job.domain) {
        return stop("domain", format!("'{}' is not a name a server can have: something like os.example.com", job.domain));
    }
    if job.kit.sha256.len() != 64 || !job.kit.sha256.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return stop("kit", "the server kit was not checked");
    }
    if job.acme.as_ref().is_some_and(|(u, _)| !u.starts_with("https://") || u.contains(['\n', '\r'])) {
        return stop("domain", "the certificate authority needs an https address");
    }
    Run { job, known, limits, watch }.all().await
}

impl Run<'_> {
    async fn connect(&self) -> Result<SshConnection, SshError> {
        let confirm = Arc::new(Exactly { want: Some(self.job.fingerprint.clone()), seen: Mutex::new(None) });
        // A key this computer knows for the address must still be the same; a new one must be the one that was confirmed now.
        let policy = HostKeyPolicy::Tofu { known_hosts: KnownHosts::in_dir(self.known), confirm };
        SshConnection::connect(&self.job.target, &self.job.auth, policy, &options(self.limits)).await
    }

    fn limit(&self, timeout: Duration) -> ExecLimits {
        ExecLimits { timeout, ..ExecLimits::default() }
    }

    async fn script(&self, c: &SshConnection, shell: &str, script: String) -> Result<ExecOutput, SshError> {
        c.exec_with_stdin(shell, Some(std::io::Cursor::new(script.into_bytes())), &self.limit(self.limits.command)).await
    }

    fn go_on(&self) -> Result<(), Stop> {
        if self.watch.cancelled() {
            return stop("cancelled", "stopped. Nothing was installed");
        }
        Ok(())
    }

    async fn all(&self) -> Result<String, Stop> {
        self.watch.step(Step::SigningIn);
        let c = self.connect().await?;
        self.go_on()?;
        self.watch.step(Step::Looking);
        let found = Found::read(&self.script(&c, "sh -s", LOOK.into()).await?.stdout_text());
        if let Some(why) = found.refusal(&self.job.target.user, self.job.kit.size) {
            return stop("server", why);
        }
        // One that was started before (this computer was closed meanwhile) is followed from its beginning.
        if !found.running {
            let dir = self.send(&c).await?;
            let r = self.start(&c, found.root_shell(), &dir).await;
            self.drop_sent(&c, &dir).await;
            r?;
        }
        self.watch.step(Step::Installing);
        self.follow(c, found.root_shell()).await
    }

    /// The login user's copy, by the exact name the server made.
    async fn drop_sent(&self, c: &SshConnection, dir: &str) {
        let _ = self.script(c, "sh -s", format!("rm -rf -- {dir}\n")).await;
    }

    async fn send(&self, c: &SshConnection) -> Result<String, Stop> {
        self.watch.step(Step::Sending);
        let out = self.script(c, "sh -s", "umask 077; mktemp -d /var/tmp/bos-kit.XXXXXXXX\n".into()).await?;
        let dir = out.stdout_text();
        let name = dir.strip_prefix("/var/tmp/bos-kit.").unwrap_or("");
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return stop("server", format!("the server made no folder for the kit: {}", out.stderr_text()));
        }
        let r = self.put(c, &dir).await;
        if r.is_err() {
            self.drop_sent(c, &dir).await;
        }
        r.map(|_| dir)
    }

    async fn put(&self, c: &SshConnection, dir: &str) -> Result<(), Stop> {
        let kit = &self.job.kit;
        let file = tokio::fs::File::open(&kit.file).await.map_err(|e| Stop { code: "kit", text: format!("the server kit cannot be read: {e}") })?;
        let n = Arc::new(AtomicU64::new(0));
        let body = Counted { inner: file, n: n.clone(), total: kit.size, watch: self.watch.clone() };
        let out = c.exec_with_stdin(&format!("umask 077; cat > {dir}/kit"), Some(body), &self.limit(self.limits.send)).await;
        self.go_on()?;
        let failed = |out: &ExecOutput| {
            let why = out.stderr_text();
            stop("connection", format!("the kit could not be sent: {}", if why.is_empty() { "the connection ended" } else { &why }))
        };
        let out = out?;
        if !out.ok() || n.load(Ordering::Relaxed) != kit.size {
            return failed(&out);
        }
        let about = std::io::Cursor::new(kit.about.clone().into_bytes());
        let out = c.exec_with_stdin(&format!("umask 077; cat > {dir}/kit.json"), Some(about), &self.limit(self.limits.command)).await?;
        if out.ok() {
            return Ok(());
        }
        failed(&out)
    }

    async fn start(&self, c: &SshConnection, root: &str, dir: &str) -> Result<(), Stop> {
        self.watch.step(Step::Checking);
        self.go_on()?;
        let out = self.script(c, root, start_script(dir, self.job)).await?;
        if out.ok() {
            return Ok(());
        }
        let why = out.stderr_text();
        stop("kit", format!("the server refused the kit, and nothing was installed: {}", if why.is_empty() { "it gave no reason" } else { &why }))
    }

    async fn follow(&self, c: SshConnection, root: &str) -> Result<String, Stop> {
        let begun = Instant::now();
        let (mut log, mut conn) = (Log::default(), Some(c));
        let (mut lost, mut gone) = (None::<Instant>, 0);
        loop {
            if begun.elapsed() > self.limits.install {
                return stop("slow", "the installation takes too long. It may still end on the server: start again to look");
            }
            let answer = match &conn {
                Some(c) => self.script(c, root, follow_script(log.read)).await,
                None => Err(SshError::Timeout("ssh connect")),
            };
            match answer {
                Ok(out) if matches!(out.status, Some(RUNS..=GONE)) => {
                    lost = None;
                    log.take(&out.stdout, &*self.watch);
                    match out.status {
                        Some(ENDED_WELL) => return self.end(conn.as_ref(), root, true, log).await,
                        Some(STOPPED) => return self.end(conn.as_ref(), root, false, log).await,
                        // It may have ended between the two looks: only a second time counts.
                        Some(GONE) => gone += 1,
                        _ => gone = 0,
                    }
                    if gone > 1 {
                        return stop("install", "the installation ended on the server without a word (was it restarted?). Start again: it goes on from there");
                    }
                }
                _ => {
                    let since = *lost.get_or_insert_with(Instant::now);
                    if since.elapsed() > self.limits.reconnect {
                        return stop("connection", "the connection to the server was lost. The installation goes on there: start again to see how it ended");
                    }
                    conn = self.connect().await.ok();
                }
            }
            tokio::time::sleep(self.limits.poll).await;
        }
    }

    async fn end(&self, c: Option<&SshConnection>, root: &str, ok: bool, log: Log) -> Result<String, Stop> {
        if let Some(c) = c {
            // The log holds the link, and the kit is in place: the folder has done its work.
            let _ = self.script(c, root, format!("rm -rf {WORK}\n")).await;
        }
        match (ok, log.link) {
            (true, Some(link)) => Ok(link),
            (true, None) => stop("pair", format!("BattalionOS runs at https://{}, but it made no pairing link. Start again for one, or sign in there: Settings > Paired computers", self.job.domain)),
            (false, _) => stop("install", log.last),
        }
    }
}

#[cfg(test)]
mod tests;
