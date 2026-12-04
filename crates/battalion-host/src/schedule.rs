// SPDX-License-Identifier: MPL-2.0
//! OS-GAP-NET-1: the OS wakes an app every N minutes (`schedule.*`, permission `schedule`). A page has no background timer of its
//! own that the OS knows about, and a process part should not keep one per app: the OS owns one timer for every app and tells the
//! app `schedule` `{name}` when its time comes (the page as `os_schedule`, the process part as the `schedule` event).
//!
//! Minimal by design: a schedule lives while the OS runs (an app sets it again when it starts), names are the app's own, and a
//! wake the app missed while its page was closed is not queued. Numbers are os.json `schedule` ([`ScheduleSettings`]).

use crate::caps::{Caller, CapError, Capability};
use crate::Paths;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The numbers of `schedule.*` (os.json `schedule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScheduleSettings {
    /// The shortest interval an app may ask for (minutes).
    pub min_minutes: u32,
    /// The longest interval (minutes).
    pub max_minutes: u32,
    /// Schedules one app may hold.
    pub max_per_app: usize,
}

impl Default for ScheduleSettings {
    fn default() -> Self {
        ScheduleSettings { min_minutes: 5, max_minutes: 24 * 60, max_per_app: 8 }
    }
}

impl ScheduleSettings {
    pub fn load(paths: &Paths) -> ScheduleSettings {
        battalion_app_api::settings::section(&paths.os_json(), "schedule")
    }
}

/// Wakes app `id` for schedule `name` (the desktop tells the app's page and its process part).
pub type Waker = dyn Fn(&str, &str) + Send + Sync;

#[derive(Debug, Clone)]
struct Entry {
    minutes: u32,
    next: Instant,
}

/// Every app's schedules, keyed (app, name).
pub struct Schedules {
    inner: Mutex<BTreeMap<(String, String), Entry>>,
    cv: Condvar,
    settings: ScheduleSettings,
}

/// A schedule name: 1 to 64 of `A-Z a-z 0-9 . _ -`.
pub fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

impl Schedules {
    pub fn new(settings: ScheduleSettings) -> Arc<Schedules> {
        Arc::new(Schedules { inner: Mutex::default(), cv: Condvar::new(), settings })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<(String, String), Entry>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Wake app `id` every `minutes` as `name`, the first time `minutes` from `now`. Setting the same name again replaces it.
    pub fn every_at(&self, id: &str, name: &str, minutes: u32, now: Instant) -> Result<(), CapError> {
        if !valid_name(name) {
            return Err(CapError::new("bad-name", "a schedule name is 1 to 64 of A-Z a-z 0-9 . _ -"));
        }
        let (lo, hi) = (self.settings.min_minutes.max(1), self.settings.max_minutes.max(1));
        if minutes < lo || minutes > hi {
            return Err(CapError::bad_args(format!("minutes is {lo} to {hi} on this OS")));
        }
        let mut m = self.lock();
        let key = (id.to_string(), name.to_string());
        if !m.contains_key(&key) && m.keys().filter(|(a, _)| a == id).count() >= self.settings.max_per_app {
            return Err(CapError::new("too-many", format!("app '{id}' holds {} schedules already", self.settings.max_per_app)));
        }
        m.insert(key, Entry { minutes, next: now + Duration::from_secs(u64::from(minutes) * 60) });
        self.cv.notify_all();
        Ok(())
    }

    pub fn cancel(&self, id: &str, name: &str) -> bool {
        let gone = self.lock().remove(&(id.to_string(), name.to_string())).is_some();
        self.cv.notify_all();
        gone
    }

    /// Drop every schedule of app `id` (it stopped or was removed).
    pub fn cancel_app(&self, id: &str) {
        self.lock().retain(|(a, _), _| a != id);
        self.cv.notify_all();
    }

    /// App `id`'s schedules: `(name, minutes, ms until the next wake)`.
    pub fn list_at(&self, id: &str, now: Instant) -> Vec<(String, u32, u64)> {
        self.lock().iter().filter(|((a, _), _)| a == id).map(|((_, n), e)| (n.clone(), e.minutes, e.next.saturating_duration_since(now).as_millis() as u64)).collect()
    }

    /// The schedules due at `now`, each moved to its next time (a wake missed while the machine slept is one wake, not many).
    pub fn take_due(&self, now: Instant) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for ((a, n), e) in self.lock().iter_mut() {
            if e.next <= now {
                let every = Duration::from_secs(u64::from(e.minutes) * 60);
                e.next += every;
                if e.next <= now {
                    e.next = now + every;
                }
                out.push((a.clone(), n.clone()));
            }
        }
        out
    }

    /// The time until the first schedule is due, if any.
    fn wait_for(&self, now: Instant) -> Option<Duration> {
        self.lock().values().map(|e| e.next.saturating_duration_since(now)).min()
    }

    /// The OS's one timer: wakes each app when its time comes. Runs on its own thread for the life of the OS.
    pub fn start(self: &Arc<Self>, wake: Arc<Waker>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("bos-schedule".into()).spawn(move || loop {
            for (id, name) in me.take_due(Instant::now()) {
                wake(&id, &name);
            }
            // Wait for the next one, a change, or a minute at most (a clock that jumped is noticed).
            let wait = me.wait_for(Instant::now()).unwrap_or(Duration::from_secs(60)).min(Duration::from_secs(60)).max(Duration::from_millis(50));
            let g = me.lock();
            let _ = me.cv.wait_timeout(g, wait);
        });
    }
}

/// `schedule.*` (permission `schedule`).
///
/// | cmd | args | value |
/// |---|---|---|
/// | `schedule.every` | `minutes`, `name`? (default `default`) | `{name, minutes}`: the app hears `schedule` `{name}` every `minutes` |
/// | `schedule.cancel` | `name`? | `{cancelled}` |
/// | `schedule.list` | | `{schedules: [{name, minutes, nextInMs}]}` |
pub struct ScheduleCap {
    schedules: Arc<Schedules>,
}

impl ScheduleCap {
    pub fn new(schedules: Arc<Schedules>) -> ScheduleCap {
        ScheduleCap { schedules }
    }
}

fn name_of(args: &Value) -> &str {
    args.get("name").and_then(Value::as_str).unwrap_or("default")
}

impl Capability for ScheduleCap {
    fn prefix(&self) -> &'static str {
        "schedule."
    }
    fn permission(&self) -> Option<&'static str> {
        Some(battalion_app_api::manifest::PERM_SCHEDULE)
    }
    fn call(&self, caller: &Caller, cmd: &str, args: &Value) -> Result<Value, CapError> {
        let now = Instant::now();
        match cmd {
            "schedule.every" => {
                let minutes = args.get("minutes").and_then(Value::as_u64).ok_or_else(|| CapError::bad_args("'minutes' (a whole number) is needed"))?;
                let minutes = u32::try_from(minutes).map_err(|_| CapError::bad_args("minutes is too large"))?;
                self.schedules.every_at(&caller.id, name_of(args), minutes, now)?;
                Ok(json!({"name": name_of(args), "minutes": minutes}))
            }
            "schedule.cancel" => Ok(json!({"cancelled": self.schedules.cancel(&caller.id, name_of(args))})),
            "schedule.list" => Ok(json!({"schedules": self.schedules.list_at(&caller.id, now).into_iter().map(|(n, m, ms)| json!({"name": n, "minutes": m, "nextInMs": ms})).collect::<Vec<_>>()})),
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a schedule call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caller(id: &str) -> Caller {
        Caller { id: id.into(), permissions: vec!["schedule".into()] }
    }

    #[test]
    fn a_schedule_comes_due_every_interval_and_a_missed_one_is_one_wake() {
        let s = Schedules::new(ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        let t0 = Instant::now();
        s.every_at("aa", "sync", 2, t0).unwrap();
        assert!(s.take_due(t0 + Duration::from_secs(119)).is_empty());
        assert_eq!(s.take_due(t0 + Duration::from_secs(120)), vec![("aa".to_string(), "sync".to_string())]);
        assert!(s.take_due(t0 + Duration::from_secs(121)).is_empty());
        // The machine slept for an hour: one wake, then the next in 2 minutes.
        let late = t0 + Duration::from_secs(3600);
        assert_eq!(s.take_due(late).len(), 1);
        assert!(s.take_due(late + Duration::from_secs(60)).is_empty());
        assert_eq!(s.take_due(late + Duration::from_secs(120)).len(), 1);
        assert_eq!(s.list_at("aa", late + Duration::from_secs(120))[0].0, "sync");
        assert!(s.list_at("bb", t0).is_empty(), "an app sees its own only");
    }

    #[test]
    fn intervals_names_and_counts_are_bounded() {
        let s = Schedules::new(ScheduleSettings { min_minutes: 5, max_minutes: 60, max_per_app: 2 });
        let t = Instant::now();
        assert_eq!(s.every_at("aa", "x", 4, t).unwrap_err().code, "bad-args");
        assert_eq!(s.every_at("aa", "x", 61, t).unwrap_err().code, "bad-args");
        assert_eq!(s.every_at("aa", "a b", 5, t).unwrap_err().code, "bad-name");
        s.every_at("aa", "one", 5, t).unwrap();
        s.every_at("aa", "two", 5, t).unwrap();
        s.every_at("aa", "two", 10, t).unwrap();
        assert_eq!(s.every_at("aa", "three", 5, t).unwrap_err().code, "too-many");
        assert!(s.every_at("bb", "three", 5, t).is_ok(), "each app has its own count");
        assert!(s.cancel("aa", "one"));
        assert!(!s.cancel("aa", "one"));
        s.cancel_app("bb");
        assert!(s.list_at("bb", t).is_empty());
    }

    #[test]
    fn the_capability_sets_lists_and_cancels_the_callers_own() {
        let s = Schedules::new(ScheduleSettings::default());
        let cap = ScheduleCap::new(s.clone());
        assert_eq!(cap.call(&caller("aa"), "schedule.every", &json!({"minutes": 15})).unwrap(), json!({"name": "default", "minutes": 15}));
        assert_eq!(cap.call(&caller("aa"), "schedule.every", &json!({"minutes": "15"})).unwrap_err().code, "bad-args");
        let l = cap.call(&caller("aa"), "schedule.list", &Value::Null).unwrap();
        assert_eq!(l["schedules"][0]["minutes"], 15);
        assert_eq!(cap.call(&caller("bb"), "schedule.cancel", &Value::Null).unwrap()["cancelled"], false);
        assert_eq!(cap.call(&caller("aa"), "schedule.cancel", &Value::Null).unwrap()["cancelled"], true);
    }

    #[test]
    fn the_timer_wakes_the_app() {
        let s = Schedules::new(ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        let woke: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let w2 = woke.clone();
        s.start(Arc::new(move |a: &str, n: &str| w2.lock().unwrap().push((a.into(), n.into()))));
        // Due now (set in the past), so the timer fires at once.
        s.every_at("aa", "now", 1, Instant::now() - Duration::from_secs(60)).unwrap();
        for _ in 0..100 {
            if !woke.lock().unwrap().is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(woke.lock().unwrap()[0], ("aa".to_string(), "now".to_string()));
    }
}
