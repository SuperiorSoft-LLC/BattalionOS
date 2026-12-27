// SPDX-License-Identifier: MPL-2.0
//! OS-GAP-NET-1: the OS wakes an app every N minutes (`schedule.*`, permission `schedule`). A page has no background timer of its
//! own that the OS knows about, and a process part should not keep one per app: the OS owns one timer for every app and tells the
//! app `schedule` `{name}` when its time comes (the page as `os_schedule`, the process part as the `schedule` event).
//!
//! MOD-SCHEDULE-1: the schedule LOGIC is the swappable `schedule.` module ([`crate::modules::schedule_logic`]); what stays here is
//! the OS's one real timer thread, the waker, and the numbers (os.json `schedule`, [`ScheduleSettings`], passed to the module in
//! each `schedule.every`). The timer asks the module `schedule.next` how long to sleep and calls `schedule.due {now}` when that has
//! passed. Every registered wake lives in the module's state, so a swap hands them over and (`Slot::persist`) an OS restart keeps
//! them; a wake missed while the OS was off or the machine slept is ONE wake, not many. Names are the app's own.

use crate::caps::{Caller, CapError, Capability};
use crate::modules::Slot;
use crate::Paths;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
        battalion_app_api::settings::section_for(&paths.os_json(), Some(&paths.user_json()), "schedule")
    }
}

/// Wakes app `id` for schedule `name` (the desktop tells the app's page and its process part).
pub type Waker = dyn Fn(&str, &str, &str) + Send + Sync;

/// The schedule slot's host side: the timer, and the calls the host (not an app) makes on the module.
pub struct Schedules {
    slot: Arc<Slot>,
    /// Wakes the timer when the set of schedules changed (the timer sleeps on this).
    gate: Mutex<()>,
    cv: Condvar,
    settings: ScheduleSettings,
}

/// A schedule name: 1 to 64 of `A-Z a-z 0-9 . _ -`.
pub use crate::modules::schedule_logic::valid_name;

/// Now, as epoch ms (the module's clock, so a wake survives a restart).
pub fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn host() -> Caller {
    Caller { id: "os".into(), permissions: vec![battalion_app_api::manifest::PERM_SCHEDULE.into()], user: crate::paths::UserId::owner() }
}

/// LOCK-PERSON-1: the name the module knows person `user`'s app `id` by: the owner's is the app id (as every wake saved before), another
/// person's `<uid>/<id>`. The host names it; the module only keeps it apart.
fn scope(user: &crate::paths::UserId, id: &str) -> String {
    if user.is_owner() { id.to_string() } else { format!("{user}/{id}") }
}

/// Whose app a [`scope`] names.
fn scope_of(name: &str) -> (crate::paths::UserId, &str) {
    match name.split_once('/').and_then(|(u, id)| Some((crate::paths::UserId::new(u).ok()?, id))) {
        Some(x) => x,
        None => (crate::paths::UserId::owner(), name),
    }
}

impl Schedules {
    pub fn new(slot: Arc<Slot>, settings: ScheduleSettings) -> Arc<Schedules> {
        Arc::new(Schedules { slot, gate: Mutex::new(()), cv: Condvar::new(), settings })
    }

    pub fn slot(&self) -> &Arc<Slot> {
        &self.slot
    }

    fn limits(&self) -> Value {
        json!({"minMinutes": self.settings.min_minutes, "maxMinutes": self.settings.max_minutes, "maxPerApp": self.settings.max_per_app})
    }

    fn changed(&self) {
        let _g = self.gate.lock().unwrap_or_else(|p| p.into_inner());
        self.cv.notify_all();
    }

    /// Wake app `id` every `minutes` as `name`, the first time `minutes` from `now` (epoch ms). Setting the same name again replaces it.
    pub fn every_at(&self, id: &str, name: &str, minutes: u32, now: u64) -> Result<(), CapError> {
        let who = Caller { id: id.into(), permissions: host().permissions, user: crate::paths::UserId::owner() };
        self.slot.call(&who, "schedule.every", &json!({"name": name, "minutes": minutes, "now": now, "limits": self.limits()}))?;
        self.changed();
        Ok(())
    }

    pub fn cancel(&self, id: &str, name: &str) -> bool {
        let who = Caller { id: id.into(), permissions: host().permissions, user: crate::paths::UserId::owner() };
        let gone = self.slot.call(&who, "schedule.cancel", &json!({"name": name})).ok().and_then(|v| v["cancelled"].as_bool()).unwrap_or(false);
        self.changed();
        gone
    }

    /// Drop every schedule of app `id` (it stopped or was removed).
    pub fn cancel_app(&self, id: &str) {
        let _ = self.slot.call(&host(), "schedule.cancel_app", &json!({"app": id}));
        self.changed();
    }

    /// App `id`'s schedules: `(name, minutes, ms until the next wake)`.
    pub fn list_at(&self, id: &str, now: u64) -> Vec<(String, u32, u64)> {
        let who = Caller { id: id.into(), permissions: host().permissions, user: crate::paths::UserId::owner() };
        let v = self.slot.call(&who, "schedule.list", &json!({"now": now})).unwrap_or(Value::Null);
        v["schedules"].as_array().into_iter().flatten().map(|s| (s["name"].as_str().unwrap_or("").to_string(), s["minutes"].as_u64().unwrap_or(0) as u32, s["nextInMs"].as_u64().unwrap_or(0))).collect()
    }

    /// The schedules due at `now`, each moved to its next time by the module. `Err` when the module could not answer (a swap is
    /// running, or it failed): nothing was moved, so no wake is lost; the timer asks again.
    pub fn take_due(&self, now: u64) -> Result<Vec<(String, String)>, CapError> {
        let v = self.slot.call(&host(), "schedule.due", &json!({"now": now}))?;
        Ok(v["due"].as_array().into_iter().flatten().filter_map(|p| Some((p[0].as_str()?.to_string(), p[1].as_str()?.to_string()))).collect())
    }

    /// The time until the first schedule is due, if any.
    fn wait_for(&self, now: u64) -> Option<Duration> {
        let v = self.slot.call(&host(), "schedule.next", &json!({"now": now})).ok()?;
        v["inMs"].as_u64().map(Duration::from_millis)
    }

    /// The OS's one timer: wakes each app when its time comes. Runs on its own thread for the life of the OS. It stays in the host
    /// (a module has no thread and no clock) and only asks the module what is due.
    pub fn start(self: &Arc<Self>, wake: Arc<Waker>) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("bos-schedule".into()).spawn(move || loop {
            if let Ok(due) = me.take_due(now_ms()) {
                for (id, name) in due {
                    let (user, app) = scope_of(&id);
                    wake(user.as_str(), app, &name);
                }
            }
            // Wait for the next one, a change, or a minute at most (a clock that jumped is noticed).
            let wait = me.wait_for(now_ms()).unwrap_or(Duration::from_secs(60)).min(Duration::from_secs(60)).max(Duration::from_millis(50));
            let g = me.gate.lock().unwrap_or_else(|p| p.into_inner());
            let _ = me.cv.wait_timeout(g, wait);
        });
    }
}

/// `schedule.*` (permission `schedule`), the app-facing front of the slot. It lets an app make only the three calls below, and it
/// puts `now` and the settings' numbers into them itself (an app cannot pass its own), then the slot's module answers. It is placed
/// before the slot's own capability so it answers `schedule.*` on the bus; the host-only calls (`due`, `next`, `cancel_app`) are
/// refused for an app.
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
        let now = now_ms();
        let me = scope(&caller.user, &caller.id);
        match cmd {
            "schedule.every" => {
                let minutes = args.get("minutes").and_then(Value::as_u64).ok_or_else(|| CapError::bad_args("'minutes' (a whole number) is needed"))?;
                let minutes = u32::try_from(minutes).map_err(|_| CapError::bad_args("minutes is too large"))?;
                self.schedules.every_at(&me, name_of(args), minutes, now)?;
                Ok(json!({"name": name_of(args), "minutes": minutes}))
            }
            "schedule.cancel" => Ok(json!({"cancelled": self.schedules.cancel(&me, name_of(args))})),
            "schedule.list" => Ok(json!({"schedules": self.schedules.list_at(&me, now).into_iter().map(|(n, m, ms)| json!({"name": n, "minutes": m, "nextInMs": ms})).collect::<Vec<_>>()})),
            _ => Err(CapError::new("unknown", format!("'{cmd}' is not a schedule call"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modules::schedule::Schedule;
    use crate::modules::{schedule_slot, Module, ModuleSettings};
    use std::sync::atomic::{AtomicBool, Ordering};

    const MIN: u64 = 60_000;

    fn caller(id: &str) -> Caller {
        Caller { id: id.into(), permissions: vec!["schedule".into()], user: crate::paths::UserId::owner() }
    }
    fn slot(settings: &ModuleSettings) -> Arc<Slot> {
        Slot::new("schedule.", Some("schedule"), Arc::new(Schedule::new("1.0.0")), settings.clone()).unwrap()
    }
    fn schedules(min_minutes: u32) -> Arc<Schedules> {
        Schedules::new(slot(&ModuleSettings::default()), ScheduleSettings { min_minutes, ..ScheduleSettings::default() })
    }
    fn home() -> (tempfile::TempDir, Paths) {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::new(d.path().join("home"));
        p.ensure().unwrap();
        (d, p)
    }

    #[test]
    fn a_schedule_comes_due_every_interval_and_a_missed_one_is_one_wake() {
        let s = schedules(1);
        let t0 = 1_000_000;
        s.every_at("aa", "sync", 2, t0).unwrap();
        assert!(s.take_due(t0 + 119_000).unwrap().is_empty());
        assert_eq!(s.take_due(t0 + 120_000).unwrap(), vec![("aa".to_string(), "sync".to_string())]);
        assert!(s.take_due(t0 + 121_000).unwrap().is_empty());
        // The machine slept for an hour: one wake, then the next in 2 minutes.
        let late = t0 + 3600_000;
        assert_eq!(s.take_due(late).unwrap().len(), 1);
        assert!(s.take_due(late + MIN).unwrap().is_empty());
        assert_eq!(s.take_due(late + 2 * MIN).unwrap().len(), 1);
        assert_eq!(s.list_at("aa", late + 2 * MIN)[0].0, "sync");
        assert!(s.list_at("bb", t0).is_empty(), "an app sees its own only");
    }

    #[test]
    fn a_clock_set_back_does_not_park_a_wake_for_hours() {
        let s = schedules(1);
        let t0 = 100_000_000;
        s.every_at("aa", "x", 5, t0).unwrap();
        // The clock jumped back a day: the wake is brought in to one interval from the new now.
        let back = t0 - 86_400_000;
        assert!(s.take_due(back).unwrap().is_empty());
        assert_eq!(s.list_at("aa", back)[0].2, 5 * MIN);
        assert_eq!(s.take_due(back + 5 * MIN).unwrap().len(), 1);
    }

    #[test]
    fn intervals_names_and_counts_are_bounded() {
        let s = Schedules::new(slot(&ModuleSettings::default()), ScheduleSettings { min_minutes: 5, max_minutes: 60, max_per_app: 2 });
        let t = 1_000_000;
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
    fn the_capability_sets_lists_and_cancels_the_callers_own_and_refuses_the_host_calls() {
        let s = schedules(5);
        let cap = ScheduleCap::new(s.clone());
        assert_eq!(cap.call(&caller("aa"), "schedule.every", &json!({"minutes": 15})).unwrap(), json!({"name": "default", "minutes": 15}));
        assert_eq!(cap.call(&caller("aa"), "schedule.every", &json!({"minutes": "15"})).unwrap_err().code, "bad-args");
        let l = cap.call(&caller("aa"), "schedule.list", &Value::Null).unwrap();
        assert_eq!(l["schedules"][0]["minutes"], 15);
        assert_eq!(cap.call(&caller("bb"), "schedule.cancel", &Value::Null).unwrap()["cancelled"], false);
        // An app cannot fire the timer, read the next time, drop another app's wakes, or pass its own clock and limits.
        for cmd in ["schedule.due", "schedule.next", "schedule.cancel_app"] {
            assert_eq!(cap.call(&caller("bb"), cmd, &json!({"now": u64::MAX, "app": "aa"})).unwrap_err().code, "unknown", "{cmd}");
        }
        assert_eq!(cap.call(&caller("aa"), "schedule.every", &json!({"minutes": 1, "now": 0, "limits": {"minMinutes": 1, "maxMinutes": 9, "maxPerApp": 99}})).unwrap_err().code, "bad-args", "the OS's limits, not the app's");
        assert_eq!(cap.call(&caller("aa"), "schedule.cancel", &Value::Null).unwrap()["cancelled"], true);
    }

    #[test]
    fn the_timer_wakes_the_app_through_the_module() {
        let s = schedules(1);
        let woke: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let w2 = woke.clone();
        s.start(Arc::new(move |u: &str, a: &str, n: &str| w2.lock().unwrap().push((format!("{u}:{a}"), n.into()))));
        // Due now (set a minute ago), so the timer fires at once through `schedule.due`.
        s.every_at("aa", "now", 1, now_ms() - MIN).unwrap();
        s.every_at("sam/aa", "hers", 1, now_ms() - MIN).unwrap();
        for _ in 0..100 {
            if woke.lock().unwrap().len() > 1 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut got = woke.lock().unwrap().clone();
        got.sort();
        assert_eq!(got, vec![("owner:aa".to_string(), "now".to_string()), ("sam:aa".to_string(), "hers".to_string())], "each person's copy is woken for its own");
    }

    #[test]
    fn a_swap_keeps_every_wake_and_fires_each_once() {
        let s = schedules(1);
        let t0 = 5_000_000;
        s.every_at("aa", "one", 2, t0).unwrap();
        s.every_at("aa", "two", 7, t0).unwrap();
        s.every_at("bb", "one", 3, t0).unwrap();
        // "one" of aa fires BEFORE the swap...
        assert_eq!(s.take_due(t0 + 2 * MIN).unwrap(), vec![("aa".to_string(), "one".to_string())]);
        s.slot().swap(Arc::new(Schedule::new("1.1.0"))).unwrap();
        assert_eq!(s.slot().version(), "1.1.0");
        // ...and is not doubled after it, the rest are all still there with their times, and each fires exactly once.
        assert!(s.take_due(t0 + 2 * MIN).unwrap().is_empty(), "not doubled");
        assert_eq!(s.list_at("aa", t0 + 2 * MIN).iter().map(|x| (x.0.as_str(), x.1, x.2)).collect::<Vec<_>>(), vec![("one", 2, 2 * MIN), ("two", 7, 5 * MIN)]);
        assert_eq!(s.take_due(t0 + 3 * MIN).unwrap(), vec![("bb".to_string(), "one".to_string())], "not lost");
        assert_eq!(s.take_due(t0 + 7 * MIN).unwrap().len(), 3, "aa one (4m), aa two (7m), bb one (6m) each once");
        assert!(s.take_due(t0 + 7 * MIN).unwrap().is_empty());
    }

    #[test]
    fn a_wake_due_during_a_swap_waits_and_is_not_lost() {
        // The timer's call during the swap is refused `busy` (nothing moves); once the swap is done it is delivered once.
        struct Slow(Schedule, Arc<AtomicBool>);
        impl Module for Slow {
            fn version(&self) -> String {
                "1.5.0".into()
            }
            fn call(&self, c: &Caller, cmd: &str, a: &Value) -> Result<Value, CapError> {
                self.0.call(c, cmd, a)
            }
            fn export_state(&self) -> Result<Vec<u8>, String> {
                self.0.export_state()
            }
            fn import_state(&self, b: &[u8]) -> Result<(), String> {
                self.1.store(true, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(300));
                self.0.import_state(b)
            }
        }
        let st = ModuleSettings { swap_wait_ms: 50, ..ModuleSettings::default() };
        let s = Schedules::new(slot(&st), ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        let t0 = 7_000_000;
        s.every_at("aa", "w", 1, t0).unwrap();
        let in_import = Arc::new(AtomicBool::new(false));
        let (slot2, flag) = (s.slot().clone(), in_import.clone());
        let h = std::thread::spawn(move || slot2.swap(Arc::new(Slow(Schedule::new("1.5.0"), flag))).unwrap());
        while !in_import.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(s.take_due(t0 + MIN).unwrap_err().code, "busy", "the timer is told to try again");
        h.join().unwrap();
        assert_eq!(s.take_due(t0 + MIN).unwrap().len(), 1, "delivered once after the swap");
        assert!(s.take_due(t0 + MIN).unwrap().is_empty());
    }

    #[test]
    fn wakes_survive_a_restart_and_a_missed_one_is_one_wake() {
        let (_d, paths) = home();
        let t0 = 9_000_000;
        {
            let s = Schedules::new(schedule_slot(&paths), ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
            s.every_at("aa", "sync", 10, t0).unwrap();
            s.every_at("aa", "other", 30, t0).unwrap();
            s.slot().flush();
        }
        // A new OS run: a fresh slot reads the saved wakes. 3 hours later (the OS was off): each is due once, not 18 and 6 times.
        let s = Schedules::new(schedule_slot(&paths), ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        assert_eq!(s.list_at("aa", t0).iter().map(|x| (x.0.as_str(), x.2)).collect::<Vec<_>>(), vec![("other", 30 * MIN), ("sync", 10 * MIN)]);
        let late = t0 + 3 * 3600_000;
        let mut due = s.take_due(late).unwrap();
        due.sort();
        assert_eq!(due, vec![("aa".to_string(), "other".to_string()), ("aa".to_string(), "sync".to_string())]);
        assert!(s.take_due(late + MIN).unwrap().is_empty());
        // A wake that already fired is not fired again by the next restart.
        s.slot().flush();
        drop(s);
        let s = Schedules::new(schedule_slot(&paths), ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        assert!(s.take_due(late + MIN).unwrap().is_empty(), "not doubled by a restart");
        assert_eq!(s.take_due(late + 10 * MIN).unwrap(), vec![("aa".to_string(), "sync".to_string())]);
    }

    #[test]
    fn a_bad_version_rolls_back_with_every_wake() {
        // 1.9.0 is healthy at the swap, then fails every call: back to 1.0.0 with the wakes, and not tried again.
        struct Bad(Schedule);
        impl Module for Bad {
            fn version(&self) -> String {
                "1.9.0".into()
            }
            fn call(&self, _: &Caller, _: &str, _: &Value) -> Result<Value, CapError> {
                Err(CapError::new("trap", "the module trapped"))
            }
            fn export_state(&self) -> Result<Vec<u8>, String> {
                self.0.export_state()
            }
            fn import_state(&self, b: &[u8]) -> Result<(), String> {
                self.0.import_state(b)
            }
        }
        let st = ModuleSettings { max_errors: 2, ..ModuleSettings::default() };
        let s = Schedules::new(slot(&st), ScheduleSettings { min_minutes: 1, ..ScheduleSettings::default() });
        let t0 = 3_000_000;
        s.every_at("aa", "w", 4, t0).unwrap();
        s.slot().swap(Arc::new(Bad(Schedule::new("1.9.0")))).unwrap();
        assert_eq!(s.slot().version(), "1.9.0");
        for _ in 0..2 {
            assert!(s.take_due(t0 + 4 * MIN).is_err(), "the bad version fails, nothing is delivered or moved");
        }
        assert_eq!(s.slot().version(), "1.0.0", "rolled back");
        assert_eq!(s.take_due(t0 + 4 * MIN).unwrap(), vec![("aa".to_string(), "w".to_string())], "the wake survived the failed version, once");
        assert!(s.slot().swap(Arc::new(Bad(Schedule::new("1.9.0")))).is_err(), "a rolled-back version is not retried");
    }
}
