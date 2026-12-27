// SPDX-License-Identifier: MPL-2.0
//! OS-INBOX-1: the three stages of the desktop's inbox pass (phone answers, collection events, armory inbox), one by one, each on
//! its own thread with a time limit, against a COPY of the non-secret state of a real home. `INBOX_COPY_SRC` = the original home
//! (only read; no key, cert or token file is copied); without it the test does nothing.
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

mod common;

fn within<T: Send + 'static>(name: &str, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    let t0 = Instant::now();
    std::thread::spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        let _ = tx.send(r);
    });
    match rx.recv_timeout(Duration::from_secs(150)) {
        Ok(Ok(v)) => { println!("STAGE {name}: returned in {:?}", t0.elapsed()); Some(v) }
        Ok(Err(_)) => { println!("STAGE {name}: PANICKED"); None }
        Err(_) => { println!("STAGE {name}: HUNG (no return in 150 s)"); None }
    }
}

#[test]
fn the_three_stages_on_a_copy_of_the_real_state() {
    let Ok(src) = std::env::var("INBOX_COPY_SRC") else { return };
    let dst = std::env::var("INBOX_COPY_DST").expect("INBOX_COPY_DST");
    let (src, dst) = (std::path::PathBuf::from(src), std::path::PathBuf::from(dst));
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::create_dir_all(dst.join("inbox")).unwrap();
    std::fs::create_dir_all(dst.join("pc-repo")).unwrap();
    for e in std::fs::read_dir(src.join("inbox")).unwrap().flatten() {
        if e.path().is_file() { std::fs::copy(e.path(), dst.join("inbox").join(e.file_name())).unwrap(); }
    }
    // an allow-list: records only; never tls-*.der, keys/, users/
    for f in ["approvals.json", "devices.json", "share.json", "catalog-seen.json", "notices.json"] {
        let _ = std::fs::copy(src.join("pc-repo").join(f), dst.join("pc-repo").join(f));
    }
    let _ = std::fs::copy(src.join("os.json"), dst.join("os.json"));
    let paths = Paths::new(dst.clone());
    paths.ensure().unwrap();
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    let armory = Arc::new(Armory::with_parts(paths.clone(), sup, "0.2.22", Settings::default(), Arc::new(DefaultFetcher { timeout_ms: 5000, allow_loopback_http: false })));
    let pc = Arc::new(PcRepo::with_settings(paths.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() }));
    let (a, p) = (Arc::clone(&armory), Arc::clone(&pc));
    within("1 remote_answers", move || p.apply_remote_answers_with(&a, |_| Err("n/a".into())).len());
    let p = Arc::clone(&pc);
    within("2 collection_events", move || p.take_collection_events().len());
    let a = Arc::clone(&armory);
    let ev = within("3 armory.process_inbox", move || a.process_inbox().len());
    println!("EVENTS from the armory read: {ev:?}");
    let mut results: Vec<String> = std::fs::read_dir(dst.join("inbox")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.contains("result")).collect();
    results.sort();
    println!("RESULT FILES in the copy: {results:?}");
}
