// SPDX-License-Identifier: MPL-2.0
//! BOS-P0-1: safe mode's hold is the supervisor's one start door, and it drops the OS update's resume list unstarted.

use battalion_host::{supervisor::Supervisor, Paths};

#[test]
fn a_held_app_is_refused_with_a_plain_reason_and_others_are_not_held() {
    let d = tempfile::tempdir().unwrap();
    let p = Paths::new(d.path().to_path_buf());
    p.ensure().unwrap();
    let sup = Supervisor::new(p);
    sup.hold("blog-app");
    assert!(sup.is_held("blog-app") && !sup.is_held("other-app"));
    let e = sup.start("blog-app").unwrap_err().to_string();
    assert!(e.contains("safe mode"), "{e}");
    // Another app is not refused by the hold (it fails for its own reason: it is not installed).
    let e2 = sup.start("other-app").unwrap_err().to_string();
    assert!(!e2.contains("safe mode"), "{e2}");
}
