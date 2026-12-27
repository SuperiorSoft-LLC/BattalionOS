// SPDX-License-Identifier: MPL-2.0
//! MOD-SCHEDULE-1: the pure logic of the `schedule.` module, ONE source for both runtimes (the compiled-in `schedule.rs` here and
//! the wasm crate `modules/schedule`, which `#[path]`-includes this file). No clock, no host calls: the host passes `now` (epoch ms)
//! in every call that needs time, and the numbers (`limits`, os.json `schedule`) in `schedule.every`, so a wasm module needs neither.
//!
//! The OS's real timer stays in the host: it asks `schedule.next {now}` how long to sleep and calls `schedule.due {now}` when that
//! has passed; the answer is the wakes to deliver. Calls (JSON in, JSON out; the caller's id is the app):
//! - `schedule.every {minutes, name?, now, limits}` -> `{name, minutes}`; errors `bad-name`, `bad-args`, `too-many`.
//! - `schedule.cancel {name?}` -> `{cancelled}`.
//! - `schedule.list {now}` -> `{schedules: [{name, minutes, nextInMs}]}`.
//! - HOST ONLY (the host fronts the slot; an app never reaches them): `schedule.due {now}` -> `{due: [[app, name]]}`,
//!   `schedule.next {now}` -> `{inMs}` (null when nothing is registered), `schedule.cancel_app {app}` -> `{}`.
//!
//! State = every registered wake, `{"v": 1, "wakes": [{app, name, minutes, nextMs}]}`, so a swap and a restart keep each one.

use serde_json::{json, Value};
use std::collections::BTreeMap;

/// A refused call: the stable code and a sentence (the host maps it to a `CapError`).
pub type Fail = (&'static str, String);

/// A schedule name: 1 to 64 of `A-Z a-z 0-9 . _ -`.
pub fn valid_name(n: &str) -> bool {
    (1..=64).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    minutes: u32,
    /// Epoch ms of the next wake.
    next_ms: u64,
}

/// The module's whole state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Logic {
    entries: BTreeMap<(String, String), Entry>,
}

fn num(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn name_of(args: &Value) -> &str {
    args.get("name").and_then(Value::as_str).unwrap_or("default")
}

fn every_ms(minutes: u32) -> u64 {
    u64::from(minutes) * 60_000
}

impl Logic {
    pub fn call(&mut self, caller: &str, cmd: &str, args: &Value) -> Result<Value, Fail> {
        let now = || num(args, "now").ok_or(("bad-args", "'now' (epoch ms) is needed".to_string()));
        match cmd {
            "schedule.every" => {
                let minutes = args.get("minutes").and_then(Value::as_u64).ok_or(("bad-args", "'minutes' (a whole number) is needed".to_string()))?;
                let minutes = u32::try_from(minutes).map_err(|_| ("bad-args", "minutes is too large".to_string()))?;
                let name = name_of(args);
                if !valid_name(name) {
                    return Err(("bad-name", "a schedule name is 1 to 64 of A-Z a-z 0-9 . _ -".into()));
                }
                let limits = args.get("limits").ok_or(("bad-args", "'limits' is needed".to_string()))?;
                let (lo, hi, per) = (num(limits, "minMinutes").unwrap_or(1).max(1), num(limits, "maxMinutes").unwrap_or(1).max(1), num(limits, "maxPerApp").unwrap_or(0) as usize);
                if u64::from(minutes) < lo || u64::from(minutes) > hi {
                    return Err(("bad-args", format!("minutes is {lo} to {hi} on this OS")));
                }
                let key = (caller.to_string(), name.to_string());
                if !self.entries.contains_key(&key) && self.entries.keys().filter(|(a, _)| a == caller).count() >= per {
                    return Err(("too-many", format!("app '{caller}' holds {per} schedules already")));
                }
                self.entries.insert(key, Entry { minutes, next_ms: now()?.saturating_add(every_ms(minutes)) });
                Ok(json!({"name": name, "minutes": minutes}))
            }
            "schedule.cancel" => Ok(json!({"cancelled": self.entries.remove(&(caller.to_string(), name_of(args).to_string())).is_some()})),
            "schedule.list" => {
                let now = now()?;
                let list: Vec<Value> = self.entries.iter().filter(|((a, _), _)| a == caller).map(|((_, n), e)| json!({"name": n, "minutes": e.minutes, "nextInMs": e.next_ms.saturating_sub(now)})).collect();
                Ok(json!({"schedules": list}))
            }
            "schedule.due" => {
                let now = now()?;
                let mut due = Vec::new();
                for ((a, n), e) in self.entries.iter_mut() {
                    // A clock set back would leave the wake more than one interval away: bring it in.
                    if e.next_ms > now.saturating_add(every_ms(e.minutes)) {
                        e.next_ms = now + every_ms(e.minutes);
                    }
                    if e.next_ms <= now {
                        e.next_ms += every_ms(e.minutes);
                        if e.next_ms <= now {
                            // Slept through several: one wake, not many.
                            e.next_ms = now + every_ms(e.minutes);
                        }
                        due.push(json!([a, n]));
                    }
                }
                Ok(json!({"due": due}))
            }
            "schedule.next" => {
                let now = now()?;
                Ok(json!({"inMs": self.entries.values().map(|e| e.next_ms.saturating_sub(now)).min()}))
            }
            "schedule.cancel_app" => {
                let app = args.get("app").and_then(Value::as_str).ok_or(("bad-args", "'app' is needed".to_string()))?;
                self.entries.retain(|(a, _), _| a != app);
                Ok(json!({}))
            }
            _ => Err(("unknown", format!("'{cmd}' is not a schedule call"))),
        }
    }

    pub fn export(&self) -> Value {
        json!({"v": 1, "wakes": self.entries.iter().map(|((a, n), e)| json!({"app": a, "name": n, "minutes": e.minutes, "nextMs": e.next_ms})).collect::<Vec<_>>()})
    }

    /// Take the state of this version.
    pub fn import(&mut self, v: &Value) -> Result<(), String> {
        if v["v"] != 1 {
            return Err(format!("state version {} is not understood", v["v"]));
        }
        let wakes = v["wakes"].as_array().ok_or("wakes missing")?;
        self.entries = wakes
            .iter()
            .filter_map(|w| {
                let (app, name) = (w["app"].as_str()?, w["name"].as_str()?);
                let minutes = u32::try_from(w["minutes"].as_u64()?).ok()?;
                valid_name(name).then(|| ((app.to_string(), name.to_string()), Entry { minutes, next_ms: w["nextMs"].as_u64().unwrap_or(0) }))
            })
            .collect();
        Ok(())
    }
}
