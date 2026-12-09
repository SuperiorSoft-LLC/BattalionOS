// SPDX-License-Identifier: MPL-2.0
//! REMOTE-APPROVE-1: approve and decline a personal app from the paired phone, end to end with no mock. The PC's real share
//! server (loopback, port 0) offers the PC prompt to the phone whose switch is on; the phone half (what the phone's shell
//! calls) fetches it over the pinned TLS, signs its decision with its own OS device key and sends it; the PC verifies it and
//! installs exactly as its own Install does. Temp homes only.

use battalion_host::armory::pcrepo::approvals::{Refusal, KIND_APPROVAL, KIND_APPROVAL_CLOSED};
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::pcsource::{answer_pc_approval, fetch_pc_approvals, fetch_pc_notices};
use battalion_host::armory::personal::{InboxEvent, PersonalOffer};
use battalion_host::armory::{Armory, DefaultFetcher, Settings};
use battalion_host::state::Current;
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use std::path::{Path, PathBuf};
use std::sync::Arc;

mod common;

fn side(root: &Path, name: &str) -> Paths {
    let paths = Paths::new(root.join(name));
    paths.ensure().unwrap();
    paths
}

fn armory(paths: &Paths) -> Armory {
    let sup = common::sup(paths.clone(), SupSettings { auto_restart: false, ..SupSettings::default() });
    Armory::with_parts(paths.clone(), sup, "1.0.0", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

/// A built page app, as an agent's build writes it.
fn built(root: &Path, id: &str, version: &str, permissions: &[&str]) -> PathBuf {
    let dir = root.join("agent-work").join(format!("{id}-{version}"));
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    std::fs::write(dir.join("ui/index.html"), format!("<h1>{id} {version}</h1>")).unwrap();
    let m = serde_json::json!({"manifest":1,"id":id,"name":format!("Tool {id}"),"version":version,"contract":{"min":1,"max":1},
        "ui":{"entry":"ui/index.html"},"state":{"schema":1},"permissions":permissions});
    std::fs::write(dir.join("app.json"), m.to_string()).unwrap();
    dir
}

/// The agent's request, read by the PC: the prompt it shows.
fn ask(pc: &Paths, a: &Armory, rid: &str, folder: &Path) -> PersonalOffer {
    let inbox = battalion_host::armory::personal::inbox_dir(pc);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), serde_json::json!({"schema":1,"op":"personal","folder":folder.display().to_string(),"agent":"fullstack agent"}).to_string()).unwrap();
    match a.process_inbox().into_iter().next() {
        Some(InboxEvent::Offer(o)) => o,
        other => panic!("expected a prompt, got {other:?}"),
    }
}

fn version(pc: &Paths, id: &str) -> Option<String> {
    Current::load(&pc.current_json(id).unwrap()).unwrap().map(|c| c.version)
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

#[test]
fn the_phone_approves_and_the_pc_installs_then_an_update_shows_only_the_permission_diff() {
    let root = std::env::temp_dir().join(format!("bos-rapprove-ok-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone) = (side(&root, "pc"), side(&root, "phone"));
    let a = armory(&pc);
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    share.set_sharing(true, false).unwrap();
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let dev = share.devices();
    // OS-APPROVE-REMOTE-1 (PM decision 12-08): the paired phone gets install approvals by default; the switch turns them off.
    assert!(dev[0].has_key && dev[0].approve_installs, "the key came with the pairing; the switch is on by default");
    assert!(share.set_device_approve(&src.id, false).unwrap());
    assert!(!share.devices()[0].approve_installs, "the owner's off is kept");

    // Switch off: the phone is offered nothing.
    let o = ask(&pc, &a, "r1", &built(&root, "todo-me", "1.0.0", &["notifications"]));
    assert_eq!(share.offer_approval(o.approval_request(now())).unwrap(), 0);
    assert!(fetch_pc_approvals(&phone).requests.is_empty());

    // Switch on: the offer and its notice reach the phone.
    assert!(share.set_device_approve(&src.id, true).unwrap());
    assert_eq!(share.offer_approval(o.approval_request(now())).unwrap(), 1);
    let notices = fetch_pc_notices(&phone);
    let n = notices.iter().find(|n| n.notice.kind == KIND_APPROVAL).expect("the approval notice");
    assert_eq!(n.notice.route.as_deref(), Some("approve:r1"));
    assert_eq!(n.notice.title, "Approve install: Tool todo-me");
    let got = fetch_pc_approvals(&phone);
    assert_eq!(got.enabled, vec![src.id.clone()]);
    let req = got.requests[0].request.clone();
    assert_eq!((req.app_id.as_str(), req.kind.as_str(), req.permissions.clone(), req.sha256.clone()), ("todo-me", "new", vec!["notifications".to_string()], o.sha256.clone()));

    // Approve on the phone: signed, verified, then installed by the PC's own install path.
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap());
    assert!(share.pending_approvals().is_empty(), "first come: off the pending list at once");
    // The PC's own click now loses: the host acts on the phone's answer first in this test, so the PC finds it answered.
    let done = share.apply_remote_answers(&a);
    assert_eq!(done.len(), 1);
    let r = done[0].1.as_ref().unwrap();
    assert_eq!((r.state.as_str(), done[0].0.device_name.as_str()), ("approved", "Pixel"));
    assert_eq!(version(&pc, "todo-me").as_deref(), Some("1.0.0"));
    assert!(a.personal_answer("r1", false).is_err(), "answered already");
    // The same answer again is refused (no longer pending).
    let again = answer_pc_approval(&phone, &src.id, &req, true).unwrap_err().to_string();
    assert!(again.contains(Refusal::NotPending.message()), "{again}");

    // An update asking for a new permission: the phone is shown only the diff.
    let o2 = ask(&pc, &a, "r2", &built(&root, "todo-me", "1.0.0", &["notifications", "network"]));
    assert_eq!((o2.kind.as_str(), o2.version.as_str()), ("update", "1.0.1"));
    share.offer_approval(o2.approval_request(now())).unwrap();
    let req2 = fetch_pc_approvals(&phone).requests[0].request.clone();
    assert_eq!((req2.kind.as_str(), req2.permissions.len(), req2.added_permissions.clone()), ("update", 0, vec!["network".to_string()]));
    // The PC changed the package after the phone saw it: the hash no longer matches, nothing is installed.
    let stale = battalion_host::armory::pcrepo::approvals::ApprovalRequest { sha256: "00".repeat(32), ..req2.clone() };
    let e = answer_pc_approval(&phone, &src.id, &stale, true).unwrap_err().to_string();
    assert!(e.contains(Refusal::Mismatch.message()), "{e}");
    assert!(share.apply_remote_answers(&a).is_empty());
    assert_eq!(version(&pc, "todo-me").as_deref(), Some("1.0.0"));
    // Approved on the PC: the phone's request is closed and its shown notice dismissed.
    a.personal_answer("r2", true).unwrap();
    share.answered_on_pc("r2", "todo-me", true, "installed");
    assert!(fetch_pc_approvals(&phone).requests.is_empty());
    assert!(fetch_pc_notices(&phone).iter().any(|n| n.notice.kind == KIND_APPROVAL_CLOSED && n.notice.tag.as_deref() == Some("approve-r2")));
    let e = answer_pc_approval(&phone, &src.id, &req2, true).unwrap_err().to_string();
    assert!(e.contains(Refusal::NotPending.message()), "{e}");

    let log: Vec<String> = share.approvals_audit(20).into_iter().map(|e| format!("{}:{}", e.by, e.outcome)).collect();
    assert!(log.contains(&"phone:accepted".to_string()) && log.contains(&"phone:installed".to_string()) && log.contains(&"phone:refused:mismatch".to_string()) && log.contains(&"pc:installed".to_string()), "{log:?}");
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_phone_declines_and_a_revoked_or_switched_off_phone_is_refused() {
    let root = std::env::temp_dir().join(format!("bos-rapprove-no-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone, phone2) = (side(&root, "pc"), side(&root, "phone"), side(&root, "phone2"));
    let a = armory(&pc);
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    share.set_sharing(true, false).unwrap();
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let src2 = armory(&phone2).pc_pair(&share.pair().unwrap().payload, "Tablet").unwrap();
    share.set_device_approve(&src.id, true).unwrap();
    share.set_device_approve(&src2.id, true).unwrap();

    // Decline from the phone: nothing is installed; the other phone's notice is dismissed (first come).
    let o = ask(&pc, &a, "d1", &built(&root, "notes-me", "1.0.0", &[]));
    assert_eq!(share.offer_approval(o.approval_request(now())).unwrap(), 2);
    let req = fetch_pc_approvals(&phone).requests[0].request.clone();
    assert!(!answer_pc_approval(&phone, &src.id, &req, false).unwrap());
    let done = share.apply_remote_answers(&a);
    assert_eq!(done[0].1.as_ref().unwrap().state, "declined");
    assert_eq!(version(&pc, "notes-me"), None);
    assert!(fetch_pc_notices(&phone2).iter().any(|n| n.notice.kind == KIND_APPROVAL_CLOSED));
    let late = answer_pc_approval(&phone2, &src2.id, &req, true).unwrap_err().to_string();
    assert!(late.contains(Refusal::NotPending.message()), "{late}");

    // Switch off: the phone sees nothing and its answer is refused.
    let o = ask(&pc, &a, "d2", &built(&root, "notes-me", "1.0.0", &[]));
    share.offer_approval(o.approval_request(now())).unwrap();
    let req = fetch_pc_approvals(&phone).requests[0].request.clone();
    share.set_device_approve(&src.id, false).unwrap();
    assert!(fetch_pc_approvals(&phone).requests.is_empty());
    let e = answer_pc_approval(&phone, &src.id, &req, true).unwrap_err().to_string();
    assert!(e.contains(Refusal::NotAllowed.message()), "{e}");
    // Accepted, then the phone is revoked before the host acts: the answer is dropped, nothing installed.
    assert!(answer_pc_approval(&phone2, &src2.id, &req, true).unwrap());
    share.revoke(&src2.id).unwrap();
    assert!(share.apply_remote_answers(&a).is_empty());
    assert_eq!(version(&pc, "notes-me"), None);
    assert!(answer_pc_approval(&phone2, &src2.id, &req, true).is_err(), "revoked");
    let log: Vec<String> = share.approvals_audit(20).into_iter().map(|e| e.outcome).collect();
    assert!(log.contains(&"declined".to_string()) && log.contains(&"refused:not-allowed".to_string()) && log.contains(&"dropped:revoked".to_string()), "{log:?}");
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}
