// SPDX-License-Identifier: MPL-2.0
//! COLL-SYNC-6: the collection sync entry point for the background notice job (`PcNotices.kt`). The job already fetched the
//! PC's notices (`nativeFetch`); this runs `pcsync::on_notices` over them (one round per granted `pc.collection` notice) and
//! tells the job which of those notices it may ack. No Tauri app, window or shell is needed, so it is plain Rust here and
//! the JNI wrapper (`notices_jni.rs`, Android only) is a few lines. Nothing here starts a service or a thread.
//! MOD-SYNC-1: the rounds run through the `sync.` module (`sync.on_notices`, `sync.run_due`) of this home's one slot, the same
//! version the shell reaches, never the engine's functions.

use battalion_host::armory::pcsource::PcNotice;
use battalion_host::armory::pcsync::{self, state};
use battalion_host::collsync::module as sync;
use battalion_host::Paths;
use serde_json::{json, Value};

/// Runs the collection rounds that `notices_json` (the array `nativeFetch` answered) asks for, at `now` (ms). Answers
/// `{"outcomes": [...], "ack": [{"pc", "id"}...]}`: a `pc.collection` notice is acked once its round settled (or was never
/// ours to run); one whose round found the PC unreachable, or failed, is left on the PC so the next run tries again.
pub fn sync_notices(paths: &Paths, notices_json: &str, now: u64) -> Value {
    let notices: Vec<PcNotice> = serde_json::from_str::<Vec<Value>>(notices_json).unwrap_or_default().into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
    let ours: Vec<&PcNotice> = notices.iter().filter(|n| pcsync::notice_slug(n).is_some()).collect();
    let outcomes: Vec<Value> = if ours.is_empty() {
        Vec::new()
    } else {
        // A call the module refused (a swap that did not finish in time) acks nothing: the next run tries again.
        match sync::call(paths, "sync.on_notices", json!({"notices": ours, "now": now})) {
            Ok(v) => v.as_array().cloned().unwrap_or_default(),
            Err(_) => return json!({"outcomes": [], "ack": []}),
        }
    };
    let retry = |slug: &str, pc: &str| outcomes.iter().any(|o| o["slug"] == slug && o["pc"] == pc && (o["state"] == state::OFFLINE || o["state"] == state::ERROR));
    let ack: Vec<Value> = notices
        .iter()
        .filter_map(|n| pcsync::notice_slug(n).map(|slug| (n, slug)))
        .filter(|(n, slug)| !retry(slug, &n.pc))
        .map(|(n, _)| json!({"pc": n.pc, "id": n.notice.id}))
        .collect();
    json!({"outcomes": outcomes, "ack": ack})
}

/// COLL-SYNC-12: one pass of the phone's scheduler at `now` (ms): the debounced local changes that are due, one round per
/// linked PC each (back-off kept). Cheap when nothing is due (one read of `sync/client.json`).
pub fn scheduler_tick(paths: &Paths, now: u64) -> Vec<Value> {
    sync::call(paths, "sync.run_due", json!({"now": now})).ok().and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

/// COLL-SYNC-12: the scheduler thread of the running OS: a pass every `sync.scanDebounceMs` (read each time, so a changed
/// setting applies). A panic in one pass is caught; the next pass runs.
pub fn start_scheduler(paths: Paths) {
    std::thread::spawn(move || loop {
        let wait = battalion_host::collsync::Settings::load(&paths).scan_debounce_ms.max(1);
        std::thread::sleep(std::time::Duration::from_millis(wait));
        let p = paths.clone();
        let _ = std::panic::catch_unwind(move || scheduler_tick(&p, battalion_host::collsync::now_ms()));
    });
}

/// The JNI string form: always valid JSON, `{"outcomes":[],"ack":[]}` on a panic.
pub fn sync_notices_text(home: &str, notices_json: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    let (home, notices_json) = (home.to_string(), notices_json.to_string());
    std::panic::catch_unwind(move || sync_notices(&Paths::new(home), &notices_json, now).to_string()).unwrap_or_else(|_| json!({"outcomes": [], "ack": []}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_and_other_notices_run_no_round() {
        let _guard_dir = tempfile::Builder::new().prefix("bos-collsync-jni-").tempdir().unwrap();
        let dir = _guard_dir.path().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let paths = Paths::new(dir.to_string_lossy().to_string());
        for text in ["", "not json", "{}", "[1,2]"] {
            let v = sync_notices(&paths, text, 1);
            assert_eq!(v, json!({"outcomes": [], "ack": []}), "{text}");
        }
        // A notice of another kind is not ours: no round, nothing to ack here (the job shows it).
        let other = json!([{"pc": "p1", "pcName": "PC", "id": "n1", "kind": "pc.approval", "title": "t", "text": "x", "at": 1}]).to_string();
        let v = sync_notices(&paths, &other, 1);
        assert_eq!(v["ack"], json!([]));
        assert_eq!(v["outcomes"], json!([]));
        // COLL-SYNC-12: a scheduler pass with a change marked and no PC linked runs no round and does not fail.
        sync::call(&paths, "sync.local_change", json!({"slug": "events", "now": 1})).unwrap();
        assert!(scheduler_tick(&paths, 1).is_empty(), "not quiet long enough yet, and no PC");
        assert!(scheduler_tick(&paths, 1 + battalion_host::collsync::Settings::default().scan_debounce_ms).is_empty());
        let text = sync_notices_text(&dir.to_string_lossy(), "nope");
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), json!({"outcomes": [], "ack": []}));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
