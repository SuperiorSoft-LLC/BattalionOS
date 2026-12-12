// SPDX-License-Identifier: MPL-2.0
//! WEB-7: telemetry (design `docs/web-version.md` section 6). One sampler for every platform: a thread reads the host
//! ([`probe`]), the app processes and the people every `telemetry.sampleMs`, folds them with the timed calls and routes into one
//! in-memory minute, and appends one line per minute to `<home>/telemetry/<yyyy-mm-dd>.jsonl`. Histograms are fixed buckets, not
//! raw samples. Retention is `telemetry.retainDays` and `telemetry.maxMb`; the oldest day goes first.
//!
//! Privacy (6.4): a line holds numbers and names the OS itself defines: command and capability names, route classes (`call`,
//! `upload`, ...), error codes, app ids and user ids. Never a request body, a file name or path, an argument or an address: a
//! caller passes a name, [`clean_name`] keeps it only if it is made of the safe characters, and a minute keeps a bounded number of
//! distinct names.
//!
//! On by default on a server, off on the desktop: the host that starts the sampler passes the default; `telemetry.enabled` in
//! os.json (true or false) overrides it, and is read again at every tick, so a switch needs no restart. Off stops the sampler and
//! deletes nothing; [`Telemetry::clear`] deletes the folder.

pub mod cap;
pub mod probe;

use crate::paths::Paths;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use probe::{NullProbe, Probe};

// Units and file layouts: facts of the formats, not limits.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const PERCENT: f64 = 100.0;
pub(crate) const BYTES_PER_KB: u64 = 1024;
const BYTES_PER_MB: u64 = 1024 * 1024;
pub(crate) const STAT_CPU_FIELDS: usize = 8;
pub(crate) const NET_TX_FIELD: usize = 8;
pub(crate) const DISK_NAME_FIELD: usize = 2;
pub(crate) const DISK_READ_FIELD: usize = 5;
pub(crate) const DISK_WRITE_FIELD: usize = 9;
pub(crate) const SECTOR_BYTES: u64 = 512;
pub(crate) const PID_UTIME_FIELD: usize = 11;
pub(crate) const PID_THREADS_FIELD: usize = 17;
pub const SECS_PER_MINUTE: u64 = 60;
const SECS_PER_HOUR: u64 = 3600;
const SECS_PER_DAY: u64 = 86_400;
/// The name every refused or surplus name is counted under.
const OTHER: &str = "other";

/// os.json `telemetry`. Every number of the sampler is here, named, with its default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TelemetrySettings {
    /// `None`: the default of the host that started the sampler (server on, desktop off). `Some` overrides it.
    pub enabled: Option<bool>,
    /// How often the sampler reads the host and the processes.
    pub sample_ms: u64,
    /// Days of lines kept; an older day file is deleted.
    pub retain_days: u64,
    /// The folder's size cap, MB; the oldest day goes first.
    pub max_mb: u64,
    /// `GET /v1/metrics` (Prometheus text) for an external scraper. Off.
    pub prometheus: bool,
    /// The upper bounds (ms) of the latency histogram; one more bucket holds everything slower.
    pub bucket_ms: Vec<u64>,
    /// The most distinct call names (and route classes) one minute keeps; the rest count under `other`.
    pub max_names: usize,
    /// The longest name kept; a longer one counts under `other`.
    pub name_max_len: usize,
    /// A person who made a request in this window counts as active.
    pub active_ms: u64,
    /// The most minutes one `range` answer holds (the coarsest group is applied past it).
    pub max_range_minutes: usize,
    /// Clock ticks per second of `/proc` process times.
    pub clock_ticks: u64,
}

impl Default for TelemetrySettings {
    fn default() -> Self {
        // limits:begin
        TelemetrySettings {
            enabled: None,
            sample_ms: 10_000,
            retain_days: 14,
            max_mb: 50,
            prometheus: false,
            bucket_ms: vec![1, 5, 20, 50, 100, 250, 500, 1000, 2500, 10_000],
            max_names: 128,
            name_max_len: 48,
            active_ms: 5 * 60 * 1000,
            max_range_minutes: 2880,
            clock_ticks: 100,
        }
        // limits:end
    }
}

impl TelemetrySettings {
    pub fn load(paths: &Paths) -> TelemetrySettings {
        battalion_app_api::settings::section(&paths.os_json(), "telemetry")
    }
    /// Is the sampler on, given the host's default?
    pub fn is_on(&self, default_on: bool) -> bool {
        self.enabled.unwrap_or(default_on)
    }
}

/// One read of the host. A field the system cannot give is `None`; the counters are totals since boot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostSample {
    pub cpu_pct: Option<f64>,
    pub steal_pct: Option<f64>,
    pub load: Option<[f64; 3]>,
    pub mem_used: Option<u64>,
    pub mem_avail: Option<u64>,
    /// The container's memory ceiling (cgroup), when it has one.
    pub mem_limit: Option<u64>,
    /// The container's CPU ceiling in CPUs (cgroup), when it has one.
    pub cpu_limit: Option<f64>,
    pub swap_used: Option<u64>,
    pub disk_used: Option<u64>,
    pub disk_free: Option<u64>,
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub net_in: Option<u64>,
    pub net_out: Option<u64>,
}

/// A running app process, as the host's supervisors name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcRef {
    pub user: String,
    pub app: String,
    pub pid: u32,
    pub restarts: u32,
}

/// Counts of people (never who).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct People {
    pub sessions: u32,
    pub active: u32,
    pub sockets: u32,
}

/// What the sampler asks its host for each tick.
pub trait Source: Send + Sync {
    fn procs(&self) -> Vec<ProcRef>;
    fn people(&self) -> People;
}

/// One minute of a host, finalized: the averages and extremes of the samples it held.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostRoll {
    pub cpu: Option<f64>,
    pub cpu_max: Option<f64>,
    pub steal: Option<f64>,
    pub load: Option<[f64; 3]>,
    pub mem_used: Option<u64>,
    pub mem_avail: Option<u64>,
    pub mem_limit: Option<u64>,
    pub cpu_limit: Option<f64>,
    pub swap_used: Option<u64>,
    pub disk_used: Option<u64>,
    pub disk_free: Option<u64>,
    /// Bytes moved during the minute.
    pub disk_read: Option<u64>,
    pub disk_write: Option<u64>,
    pub net_in: Option<u64>,
    pub net_out: Option<u64>,
}

/// One app process of one person over a minute.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProcRoll {
    pub user: String,
    pub app: String,
    pub cpu: Option<f64>,
    pub rss: u64,
    pub threads: u32,
    pub fds: u32,
    pub restarts: u32,
}

/// Count, errors and a latency histogram of one call name or route class.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timing {
    pub n: u64,
    pub err: BTreeMap<String, u64>,
    pub bytes: u64,
    pub sum_ms: u64,
    /// Counts per bucket of `telemetry.bucketMs`, then one for everything slower.
    pub hist: Vec<u64>,
}

impl Timing {
    fn add(&mut self, bounds: &[u64], ms: u64, bytes: u64, code: Option<&str>) {
        if self.hist.len() != bounds.len() + 1 {
            self.hist = vec![0; bounds.len() + 1];
        }
        self.n += 1;
        self.bytes += bytes;
        self.sum_ms += ms;
        let i = bounds.iter().position(|b| ms <= *b).unwrap_or(bounds.len());
        self.hist[i] += 1;
        if let Some(c) = code {
            *self.err.entry(c.to_string()).or_insert(0) += 1;
        }
    }

    pub fn merge(&mut self, o: &Timing) {
        self.n += o.n;
        self.bytes += o.bytes;
        self.sum_ms += o.sum_ms;
        for (k, v) in &o.err {
            *self.err.entry(k.clone()).or_insert(0) += v;
        }
        if self.hist.len() < o.hist.len() {
            self.hist.resize(o.hist.len(), 0);
        }
        for (i, v) in o.hist.iter().enumerate() {
            self.hist[i] += v;
        }
    }

    /// The upper bound (ms) of the bucket holding quantile `q` (0..1); the last bucket answers with the largest bound doubled.
    pub fn quantile(&self, bounds: &[u64], q: f64) -> Option<u64> {
        if self.n == 0 {
            return None;
        }
        let want = (self.n as f64 * q).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (i, c) in self.hist.iter().enumerate() {
            seen += c;
            if seen >= want {
                return Some(bounds.get(i).copied().unwrap_or_else(|| bounds.last().copied().unwrap_or(0).saturating_mul(2)));
            }
        }
        None
    }
}

/// One line of a day file: one minute.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rollup {
    /// The minute's start, seconds since the epoch.
    pub t: u64,
    pub samples: u32,
    pub host: HostRoll,
    pub procs: Vec<ProcRoll>,
    pub calls: BTreeMap<String, Timing>,
    pub routes: BTreeMap<String, Timing>,
    pub sessions: u32,
    pub active: u32,
    pub sockets: u32,
}

#[derive(Default)]
struct Bucket {
    minute: u64,
    hosts: Vec<HostSample>,
    procs: BTreeMap<(String, String), Vec<(Option<f64>, u64, u32, u32, u32)>>,
    calls: BTreeMap<String, Timing>,
    routes: BTreeMap<String, Timing>,
    people: People,
}

struct State {
    bucket: Bucket,
    probe: Box<dyn Probe>,
    last: Option<Rollup>,
}

struct Inner {
    paths: Paths,
    state: Mutex<State>,
    source: Mutex<Option<Arc<dyn Source>>>,
    /// Is recording on? Read on every call, so a stopped sampler costs one atomic load.
    on: AtomicBool,
    stop: AtomicBool,
    started: AtomicBool,
    default_on: AtomicBool,
    bounds: Mutex<Vec<u64>>,
    max_names: Mutex<(usize, usize)>,
}

/// The telemetry of one home. Cheap to clone; every clone is the same sampler.
#[derive(Clone)]
pub struct Telemetry {
    inner: Arc<Inner>,
}

/// `name` if it is made of lowercase letters, digits and `_ . : -` and is no longer than `max`; else `other`.
pub fn clean_name(name: &str, max: usize) -> String {
    // A name starts with a letter (so a bare number or an address never qualifies) and is never an IP address in disguise.
    let ok = name.len() <= max
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | ':' | '-'))
        && name.parse::<std::net::IpAddr>().is_err();
    if ok {
        name.to_string()
    } else {
        OTHER.to_string()
    }
}

impl Telemetry {
    /// The one telemetry of a home: the shell, the capability and the gateway of one OS all reach the same sampler.
    pub fn of(paths: &Paths) -> Telemetry {
        static ALL: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, Telemetry>>> = std::sync::OnceLock::new();
        let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
        all.entry(paths.root().to_path_buf()).or_insert_with(|| Telemetry::new(paths.clone())).clone()
    }

    pub fn new(paths: Paths) -> Telemetry {
        let s = TelemetrySettings::load(&paths);
        let probe = probe::system_probe(s.clock_ticks);
        Telemetry::with_probe(paths, probe)
    }

    /// With a probe given (the tests').
    pub fn with_probe(paths: Paths, probe: Box<dyn Probe>) -> Telemetry {
        let s = TelemetrySettings::load(&paths);
        Telemetry {
            inner: Arc::new(Inner {
                paths,
                state: Mutex::new(State { bucket: Bucket::default(), probe, last: None }),
                source: Mutex::new(None),
                on: AtomicBool::new(false),
                stop: AtomicBool::new(false),
                started: AtomicBool::new(false),
                default_on: AtomicBool::new(false),
                bounds: Mutex::new(s.bucket_ms.clone()),
                max_names: Mutex::new((s.max_names, s.name_max_len)),
            }),
        }
    }

    pub fn dir(&self) -> PathBuf {
        self.inner.paths.telemetry_dir()
    }

    pub fn set_source(&self, source: Arc<dyn Source>) {
        *self.inner.source.lock().unwrap_or_else(|p| p.into_inner()) = Some(source);
    }

    pub fn settings(&self) -> TelemetrySettings {
        TelemetrySettings::load(&self.inner.paths)
    }

    /// Is recording on right now?
    pub fn is_on(&self) -> bool {
        self.inner.on.load(Ordering::Relaxed)
    }

    fn refresh(&self, s: &TelemetrySettings) -> bool {
        let on = s.is_on(self.inner.default_on.load(Ordering::Relaxed));
        *self.inner.bounds.lock().unwrap_or_else(|p| p.into_inner()) = s.bucket_ms.clone();
        *self.inner.max_names.lock().unwrap_or_else(|p| p.into_inner()) = (s.max_names, s.name_max_len);
        self.inner.on.store(on, Ordering::Relaxed);
        on
    }

    /// Start the sampler thread (once). `default_on`: whether this host samples when os.json says nothing (server true, desktop
    /// false). The thread reads the settings again at every tick; while the sampler is off it only waits.
    /// Apply the host default and the settings without starting the thread (what `start` does first; the tests drive `sample_at`).
    pub(crate) fn enable(&self, default_on: bool) -> bool {
        self.inner.default_on.store(default_on, Ordering::Relaxed);
        self.refresh(&self.settings())
    }

    pub fn start(&self, default_on: bool) {
        self.enable(default_on);
        if self.inner.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("telemetry".into())
            .spawn(move || {
                while !me.inner.stop.load(Ordering::Relaxed) {
                    let s = me.settings();
                    if me.refresh(&s) {
                        me.sample_at(now_secs(), &s);
                    }
                    std::thread::sleep(Duration::from_millis(s.sample_ms.max(1)));
                }
            })
            .ok();
    }

    /// Stop the thread after its current tick and write the minute it holds.
    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::Relaxed);
        self.flush_now();
    }

    /// Time one shell command or capability call. `code`: the error code when it failed.
    pub fn record_call(&self, name: &str, ms: u64, code: Option<&str>) {
        self.record(name, ms, 0, code, false);
    }

    /// Time one gateway request of class `route` (`call`, `upload`, `download`, `static`, `ws`, ...), never a path.
    pub fn record_route(&self, route: &str, ms: u64, bytes: u64, code: Option<&str>) {
        self.record(route, ms, bytes, code, true);
    }

    fn record(&self, name: &str, ms: u64, bytes: u64, code: Option<&str>, route: bool) {
        if !self.is_on() {
            return;
        }
        let (max_names, max_len) = *self.inner.max_names.lock().unwrap_or_else(|p| p.into_inner());
        let bounds = self.inner.bounds.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let name = clean_name(name, max_len);
        let code = code.map(|c| clean_name(c, max_len));
        let mut st = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
        let map = if route { &mut st.bucket.routes } else { &mut st.bucket.calls };
        let key = if map.contains_key(&name) || map.len() < max_names { name } else { OTHER.to_string() };
        map.entry(key).or_default().add(&bounds, ms, bytes, code.as_deref());
    }

    /// One sampler tick at `now` (seconds): finish the previous minute if a new one began, then add this read to the minute.
    pub fn sample_at(&self, now: u64, s: &TelemetrySettings) {
        let minute = now / SECS_PER_MINUTE;
        let source = self.inner.source.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let procs = source.as_ref().map(|x| x.procs()).unwrap_or_default();
        let people = source.as_ref().map(|x| x.people()).unwrap_or_default();
        let mut finished = None;
        {
            let mut st = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.bucket.minute != minute && (st.bucket.minute != 0 || !st.bucket.hosts.is_empty()) {
                finished = Some(finish(&mut st.bucket));
            }
            st.bucket.minute = minute;
            let host = st.probe.host(self.inner.paths.root());
            st.bucket.hosts.push(host);
            for p in procs {
                let Some((cpu, rss, threads, fds)) = st.probe.process(p.pid) else { continue };
                st.bucket.procs.entry((clean_name(&p.user, s.name_max_len), clean_name(&p.app, s.name_max_len))).or_default().push((cpu, rss, threads, fds, p.restarts));
            }
            st.bucket.people.sessions = st.bucket.people.sessions.max(people.sessions);
            st.bucket.people.active = st.bucket.people.active.max(people.active);
            st.bucket.people.sockets = st.bucket.people.sockets.max(people.sockets);
            let live = peek(&st.bucket);
            st.last = Some(live);
        }
        if let Some(r) = finished {
            self.write(&r, s);
        }
    }

    /// Write the minute in hand now (a stop, a test).
    pub fn flush_now(&self) {
        let r = {
            let mut st = self.inner.state.lock().unwrap_or_else(|p| p.into_inner());
            if st.bucket.hosts.is_empty() && st.bucket.calls.is_empty() && st.bucket.routes.is_empty() {
                return;
            }
            finish(&mut st.bucket)
        };
        self.write(&r, &self.settings());
    }

    fn write(&self, r: &Rollup, s: &TelemetrySettings) {
        let dir = self.dir();
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let Ok(line) = serde_json::to_string(r) else { return };
        let file = dir.join(format!("{}.jsonl", day_name(r.t / SECS_PER_DAY)));
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(file) {
            let _ = writeln!(f, "{line}");
        }
        enforce(&dir, s, r.t / SECS_PER_DAY);
    }

    /// The minute in progress (what the sampler holds now), for a live view.
    pub fn now(&self) -> Option<Rollup> {
        self.inner.state.lock().unwrap_or_else(|p| p.into_inner()).last.clone()
    }

    /// The written minutes from `from` to `to` (seconds, `to` exclusive), grouped by `group`: `minute`, `hour` or `day`. A range
    /// that holds more minutes than `telemetry.maxRangeMinutes` is grouped by the next coarser unit.
    pub fn range(&self, from: u64, to: u64, group: &str) -> Vec<Rollup> {
        let s = self.settings();
        let mut lines = read_range(&self.dir(), from, to);
        let mut unit = match group {
            "day" => SECS_PER_DAY,
            "hour" => SECS_PER_HOUR,
            _ => SECS_PER_MINUTE,
        };
        while unit < SECS_PER_DAY && (to.saturating_sub(from) / unit) as usize > s.max_range_minutes {
            unit = if unit == SECS_PER_MINUTE { SECS_PER_HOUR } else { SECS_PER_DAY };
        }
        if unit > SECS_PER_MINUTE {
            lines = group_by(lines, unit);
        }
        lines
    }

    /// Delete the telemetry folder.
    pub fn clear(&self) -> std::io::Result<()> {
        match std::fs::remove_dir_all(self.dir()) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// The Prometheus text of the minute in progress and the latest written one (names and numbers only).
    pub fn prometheus(&self) -> String {
        let s = self.settings();
        let r = self.now().unwrap_or_default();
        let mut out = String::new();
        let mut g = |name: &str, v: Option<f64>| {
            if let Some(v) = v {
                out.push_str(&format!("# TYPE {name} gauge\n{name} {v}\n"));
            }
        };
        g("bos_cpu_percent", r.host.cpu);
        g("bos_memory_used_bytes", r.host.mem_used.map(|v| v as f64));
        g("bos_memory_limit_bytes", r.host.mem_limit.map(|v| v as f64));
        g("bos_disk_free_bytes", r.host.disk_free.map(|v| v as f64));
        g("bos_sessions", Some(r.sessions as f64));
        g("bos_active_users", Some(r.active as f64));
        for (name, t) in &r.calls {
            out.push_str(&format!("bos_calls_total{{name=\"{name}\"}} {}\n", t.n));
            if let Some(p) = t.quantile(&s.bucket_ms, 0.95) {
                out.push_str(&format!("bos_call_p95_ms{{name=\"{name}\"}} {p}\n"));
            }
        }
        out
    }
}

fn finish(b: &mut Bucket) -> Rollup {
    let r = peek(b);
    *b = Bucket { minute: b.minute, ..Bucket::default() };
    r
}

fn avg(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (sum, n) = v.fold((0.0, 0u32), |a, x| (a.0 + x, a.1 + 1));
    (n > 0).then(|| sum / f64::from(n))
}

/// The rollup of what the minute holds so far.
fn peek(b: &Bucket) -> Rollup {
    let hs = &b.hosts;
    let last = |f: fn(&HostSample) -> Option<u64>| hs.iter().rev().find_map(f);
    // A counter's change over the minute: the last read minus the first.
    let delta = |f: fn(&HostSample) -> Option<u64>| -> Option<u64> {
        let first = hs.iter().find_map(f)?;
        Some(last(f)?.saturating_sub(first))
    };
    let host = HostRoll {
        cpu: avg(hs.iter().filter_map(|h| h.cpu_pct)),
        cpu_max: hs.iter().filter_map(|h| h.cpu_pct).fold(None, |a: Option<f64>, x| Some(a.map_or(x, |a| a.max(x)))),
        steal: avg(hs.iter().filter_map(|h| h.steal_pct)),
        load: hs.iter().rev().find_map(|h| h.load),
        mem_used: hs.iter().filter_map(|h| h.mem_used).max(),
        mem_avail: hs.iter().filter_map(|h| h.mem_avail).min(),
        mem_limit: last(|h| h.mem_limit),
        cpu_limit: hs.iter().rev().find_map(|h| h.cpu_limit),
        swap_used: hs.iter().filter_map(|h| h.swap_used).max(),
        disk_used: last(|h| h.disk_used),
        disk_free: last(|h| h.disk_free),
        disk_read: delta(|h| h.disk_read),
        disk_write: delta(|h| h.disk_write),
        net_in: delta(|h| h.net_in),
        net_out: delta(|h| h.net_out),
    };
    let procs = b
        .procs
        .iter()
        .map(|((user, app), v)| ProcRoll {
            user: user.clone(),
            app: app.clone(),
            cpu: avg(v.iter().filter_map(|x| x.0)),
            rss: v.iter().map(|x| x.1).max().unwrap_or(0),
            threads: v.iter().map(|x| x.2).max().unwrap_or(0),
            fds: v.iter().map(|x| x.3).max().unwrap_or(0),
            restarts: v.iter().map(|x| x.4).max().unwrap_or(0),
        })
        .collect();
    Rollup {
        t: b.minute * SECS_PER_MINUTE,
        samples: hs.len() as u32,
        host,
        procs,
        calls: b.calls.clone(),
        routes: b.routes.clone(),
        sessions: b.people.sessions,
        active: b.people.active,
        sockets: b.people.sockets,
    }
}

/// Merge minute lines into `unit`-second groups: averages are weighted by samples, extremes kept, counts added.
fn group_by(lines: Vec<Rollup>, unit: u64) -> Vec<Rollup> {
    let mut out: BTreeMap<u64, (Rollup, f64, f64, u32)> = BTreeMap::new();
    for l in lines {
        let key = l.t / unit * unit;
        let w = f64::from(l.samples.max(1));
        let e = out.entry(key).or_insert_with(|| (Rollup { t: key, ..Rollup::default() }, 0.0, 0.0, 0));
        let g = &mut e.0;
        if let Some(c) = l.host.cpu {
            e.1 += c * w;
            e.2 += w;
        }
        g.samples += l.samples;
        g.host.cpu_max = max_opt(g.host.cpu_max, l.host.cpu_max);
        g.host.mem_used = max_opt(g.host.mem_used, l.host.mem_used);
        g.host.mem_avail = match (g.host.mem_avail, l.host.mem_avail) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        g.host.mem_limit = l.host.mem_limit.or(g.host.mem_limit);
        g.host.cpu_limit = l.host.cpu_limit.or(g.host.cpu_limit);
        g.host.disk_used = l.host.disk_used.or(g.host.disk_used);
        g.host.disk_free = l.host.disk_free.or(g.host.disk_free);
        g.host.load = l.host.load.or(g.host.load);
        g.host.disk_read = add_opt(g.host.disk_read, l.host.disk_read);
        g.host.disk_write = add_opt(g.host.disk_write, l.host.disk_write);
        g.host.net_in = add_opt(g.host.net_in, l.host.net_in);
        g.host.net_out = add_opt(g.host.net_out, l.host.net_out);
        g.sessions = g.sessions.max(l.sessions);
        g.active = g.active.max(l.active);
        g.sockets = g.sockets.max(l.sockets);
        for (k, t) in &l.calls {
            g.calls.entry(k.clone()).or_default().merge(t);
        }
        for (k, t) in &l.routes {
            g.routes.entry(k.clone()).or_default().merge(t);
        }
        for p in l.procs {
            match g.procs.iter_mut().find(|q| q.user == p.user && q.app == p.app) {
                Some(q) => {
                    q.cpu = match (q.cpu, p.cpu) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (a, b) => a.or(b),
                    };
                    q.rss = q.rss.max(p.rss);
                    q.threads = q.threads.max(p.threads);
                    q.fds = q.fds.max(p.fds);
                    q.restarts = q.restarts.max(p.restarts);
                }
                None => g.procs.push(p),
            }
        }
        e.3 += 1;
    }
    out.into_values()
        .map(|(mut g, sum, w, _)| {
            g.host.cpu = (w > 0.0).then(|| sum / w);
            g
        })
        .collect()
}

fn max_opt<T: Copy + PartialOrd>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b > a { b } else { a }),
        (a, b) => a.or(b),
    }
}
fn add_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Days since the epoch to `yyyy-mm-dd` (proleptic Gregorian, Howard Hinnant's algorithm).
pub fn day_name(days: u64) -> String {
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `yyyy-mm-dd` to days since the epoch.
pub fn parse_day(name: &str) -> Option<u64> {
    let mut it = name.split('-');
    let (y, m, d): (i64, i64, i64) = (it.next()?.parse().ok()?, it.next()?.parse().ok()?, it.next()?.parse().ok()?);
    if it.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    u64::try_from(era * 146_097 + doe - 719_468).ok()
}

/// The day files of `dir`, oldest first: (days, path, bytes).
fn day_files(dir: &std::path::Path) -> Vec<(u64, PathBuf, u64)> {
    let mut v: Vec<(u64, PathBuf, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let day = parse_day(p.file_name()?.to_str()?.strip_suffix(".jsonl")?)?;
            Some((day, p, e.metadata().ok()?.len()))
        })
        .collect();
    v.sort();
    v
}

/// Retention: a day file older than `retainDays` goes, then the oldest goes until the folder is under `maxMb`. The day being
/// written is never deleted.
pub fn enforce(dir: &std::path::Path, s: &TelemetrySettings, today: u64) {
    let mut files = day_files(dir);
    files.retain(|(day, path, _)| {
        let old = today.saturating_sub(*day) >= s.retain_days.max(1);
        if old && *day != today {
            let _ = std::fs::remove_file(path);
        }
        !(old && *day != today)
    });
    let cap = s.max_mb.saturating_mul(BYTES_PER_MB);
    let mut total: u64 = files.iter().map(|f| f.2).sum();
    for (day, path, len) in &files {
        if total <= cap || *day == today {
            break;
        }
        if std::fs::remove_file(path).is_ok() {
            total = total.saturating_sub(*len);
        }
    }
}

fn read_range(dir: &std::path::Path, from: u64, to: u64) -> Vec<Rollup> {
    let mut out = Vec::new();
    for (day, path, _) in day_files(dir) {
        let start = day * SECS_PER_DAY;
        if start + SECS_PER_DAY <= from || start >= to {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        out.extend(text.lines().filter_map(|l| serde_json::from_str::<Rollup>(l).ok()).filter(|r| r.t >= from && r.t < to));
    }
    out
}

#[cfg(test)]
mod tests;

/// What `os_telemetry_set` may change (the rest of the section is the operator's, in os.json).
pub const EDITABLE: &[&str] = &["enabled", "retainDays", "maxMb", "prometheus"];

impl Telemetry {
    /// Merge `changes` (only the [`EDITABLE`] keys, each of the right type) into os.json `telemetry`, keeping every other key of
    /// the file. Takes effect at the sampler's next tick.
    pub fn set(&self, changes: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        let path = self.inner.paths.os_json();
        let mut root: serde_json::Value = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| format!("os.json does not read: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => serde_json::json!({}),
            Err(e) => return Err(e.to_string()),
        };
        let section = root.as_object_mut().ok_or("os.json is not an object")?.entry("telemetry").or_insert_with(|| serde_json::json!({}));
        let section = section.as_object_mut().ok_or("os.json telemetry is not an object")?;
        for (k, v) in changes.iter().filter(|(_, v)| !v.is_null()) {
            let right_type = match k.as_str() {
                "enabled" | "prometheus" => v.is_boolean(),
                "retainDays" | "maxMb" => v.as_u64().is_some_and(|n| n > 0),
                _ => return Err(format!("'{k}' is not a telemetry setting that can be changed here")),
            };
            if !right_type {
                return Err(format!("telemetry.{k}: wrong type or value"));
            }
            section.insert(k.clone(), v.clone());
        }
        crate::store::write_json(&path, &root).map_err(|e| e.to_string())?;
        self.refresh(&self.settings());
        Ok(())
    }
}
