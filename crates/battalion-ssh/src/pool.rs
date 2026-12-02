// SPDX-License-Identifier: MPL-2.0
//! The tunnel pool (CLOUD-MANAGER.md 5.1): one SSH connection per target, opened on first use, kept alive with SSH
//! keepalives, closed after the idle setting, reconnected with backoff after a network loss.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

use crate::{ConnectOptions, HostKeyPolicy, HttpRequest, HttpResponse, SshAuth, SshConnection, SshError, SshTarget};

/// The pool's numbers. Each is a setting of the caller; the defaults are the design's.
#[derive(Debug, Clone)]
pub struct PoolSettings {
    /// `services.tunnelIdleMs`: close a connection nobody used for this long (10 minutes).
    pub idle: Duration,
    /// Connect attempts before giving up on a transient failure (network, timeout).
    pub connect_attempts: u32,
    /// First wait between attempts; doubles each time up to `backoff_max`.
    pub backoff_initial: Duration,
    pub backoff_max: Duration,
    pub connect: ConnectOptions,
}

impl Default for PoolSettings {
    fn default() -> Self {
        PoolSettings {
            idle: Duration::from_millis(600_000),
            connect_attempts: 4,
            backoff_initial: Duration::from_millis(500),
            backoff_max: Duration::from_secs(8),
            connect: ConnectOptions::default(),
        }
    }
}

/// Gives the login for each NEW connection. A droplet's source fetches a fresh 1-hour certificate here; an existing
/// server's source returns the device key. [`SshAuth`] itself is a source that always returns itself.
pub trait AuthSource: Send + Sync {
    fn auth(&self) -> Pin<Box<dyn Future<Output = Result<SshAuth, SshError>> + Send + '_>>;
}

impl AuthSource for SshAuth {
    fn auth(&self) -> Pin<Box<dyn Future<Output = Result<SshAuth, SshError>> + Send + '_>> {
        let a = self.clone();
        Box::pin(async move { Ok(a) })
    }
}

/// A target the pool can connect to.
#[derive(Clone)]
pub struct PoolTarget {
    pub target: SshTarget,
    pub policy: HostKeyPolicy,
    pub auth: Arc<dyn AuthSource>,
}

struct Entry {
    spec: PoolTarget,
    conn: Option<Arc<SshConnection>>,
    last_used: Instant,
}

/// One connection per target id.
pub struct TunnelPool {
    settings: PoolSettings,
    entries: Mutex<HashMap<String, Entry>>,
}

impl TunnelPool {
    pub fn new(settings: PoolSettings) -> Arc<TunnelPool> {
        Arc::new(TunnelPool { settings, entries: Mutex::new(HashMap::new()) })
    }

    /// Add or replace a target. A replaced target's open connection is dropped from the pool.
    pub async fn add_target(&self, id: &str, spec: PoolTarget) {
        self.entries.lock().await.insert(id.to_string(), Entry { spec, conn: None, last_used: Instant::now() });
    }

    /// Remove a target and close its connection.
    pub async fn remove_target(&self, id: &str) {
        let removed = self.entries.lock().await.remove(id);
        if let Some(conn) = removed.and_then(|e| e.conn) {
            conn.disconnect().await;
        }
    }

    /// The live connection for `id`: reused while open, opened on first use or after a loss.
    pub async fn connection(&self, id: &str) -> Result<Arc<SshConnection>, SshError> {
        let mut entries = self.entries.lock().await;
        let entry = entries.get_mut(id).ok_or_else(|| SshError::Ssh(format!("no target named {id}")))?;
        entry.last_used = Instant::now();
        if let Some(conn) = &entry.conn {
            if !conn.is_closed() {
                return Ok(conn.clone());
            }
            entry.conn = None;
        }
        // Held across the connect on purpose: two callers for one target share the one new connection.
        let conn = Arc::new(self.connect_with_backoff(&entry.spec).await?);
        entry.conn = Some(conn.clone());
        Ok(conn)
    }

    /// One HTTP request to `host:port` on the target's side, over a fresh channel on the pooled connection.
    pub async fn http(&self, id: &str, host: &str, port: u16, request: HttpRequest) -> Result<HttpResponse, SshError> {
        self.connection(id).await?.http(host, port, request).await
    }

    /// Close connections idle longer than the setting. A connection someone still holds (a log-follow channel) stays.
    /// Returns the ids closed.
    pub async fn close_idle(&self) -> Vec<String> {
        let mut closed = Vec::new();
        let mut to_close = Vec::new();
        {
            let mut entries = self.entries.lock().await;
            for (id, e) in entries.iter_mut() {
                let idle = e.last_used.elapsed() >= self.settings.idle;
                let held = e.conn.as_ref().map(|c| Arc::strong_count(c) > 1).unwrap_or(false);
                if idle && !held {
                    if let Some(c) = e.conn.take() {
                        to_close.push(c);
                        closed.push(id.clone());
                    }
                }
            }
        }
        for c in to_close {
            c.disconnect().await;
        }
        closed
    }

    /// Run [`close_idle`](Self::close_idle) in the background until the pool is dropped.
    pub fn spawn_reaper(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(self);
        let every = (self.settings.idle / 2).max(Duration::from_millis(10));
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(every).await;
                match weak.upgrade() {
                    Some(pool) => {
                        pool.close_idle().await;
                    }
                    None => return,
                }
            }
        })
    }

    /// True when `id` has an open connection right now.
    pub async fn is_connected(&self, id: &str) -> bool {
        self.entries.lock().await.get(id).and_then(|e| e.conn.as_ref()).map(|c| !c.is_closed()).unwrap_or(false)
    }

    async fn connect_with_backoff(&self, spec: &PoolTarget) -> Result<SshConnection, SshError> {
        let mut wait = self.settings.backoff_initial;
        let mut attempt = 1;
        loop {
            let auth = spec.auth.auth().await?;
            match SshConnection::connect(&spec.target, &auth, spec.policy.clone(), &self.settings.connect).await {
                Ok(c) => return Ok(c),
                Err(e) if !transient(&e) || attempt >= self.settings.connect_attempts => return Err(e),
                Err(_) => {
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(self.settings.backoff_max);
                    attempt += 1;
                }
            }
        }
    }
}

/// A host-key, login or key problem will not fix itself by retrying.
fn transient(e: &SshError) -> bool {
    matches!(e, SshError::Ssh(_) | SshError::Timeout(_) | SshError::Io(_))
}
