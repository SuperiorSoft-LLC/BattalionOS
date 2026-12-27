// SPDX-License-Identifier: MPL-2.0
//! OS-APPROVE-REMOTE-1: an agent's app action (Calendar `events.add`, a Services plan) reaches the paired phone through the
//! same queue, signing, expiry and audit as REMOTE-APPROVE-1's installs, end to end with no mock: the PC's real share server
//! (loopback, port 0), the phone half fetching over the pinned TLS and signing with its own OS device key, the PC verifying
//! and acting exactly as its own Allow does. Temp homes only.

use battalion_app_api::Manifest;
use battalion_host::armory::pcrepo::approvals::{Refusal, KIND_ACTION, KIND_APPROVAL, KIND_APPROVAL_CLOSED};
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::pcsource::{answer_pc_approval, fetch_pc_approvals, fetch_pc_notices};
use battalion_host::armory::personal::InboxEvent;
use battalion_host::armory::{ActionOffer, Armory, DefaultFetcher, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
use serde_json::json;
use std::path::Path;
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

fn manifest() -> Manifest {
    let m = json!({"manifest":1,"id":"calendar","name":"Calendar","version":"1.0.0","contract":{"min":1,"max":1},"ui":{"entry":"ui/index.html"},
        "actions":{"events.add":{"title":"Add events","write":true},"plan.apply":{"title":"Apply the plan","write":true,"preview":"plan.show"},"plan.show":{"title":"Show the plan"}}});
    Manifest::parse(&m.to_string(), "windows-x86_64", 1).unwrap()
}

/// The agent's app-action tool call, read by the PC (as the desktop host does: the manifest decides): the prompt it shows.
fn ask(pc: &Paths, a: &Armory, rid: &str, action: &str, args: serde_json::Value) -> ActionOffer {
    let inbox = battalion_host::armory::personal::inbox_dir(pc);
    std::fs::create_dir_all(&inbox).unwrap();
    std::fs::write(inbox.join(format!("{rid}.json")), json!({"schema":1,"op":"action","id":"calendar","action":action,"args":args,"agent":"pm"}).to_string()).unwrap();
    let ev: Vec<InboxEvent> = a.process_inbox().into_iter().map(|ev| match ev { InboxEvent::ActionAsked(req) => a.action_request(&req, Ok(manifest()), None), other => other }).collect();
    match ev.into_iter().next() {
        Some(e @ InboxEvent::ActionOffer(_)) => {
            assert!(e.approval_request(now()).is_some(), "an action prompt is an approval");
            let InboxEvent::ActionOffer(o) = e else { unreachable!() };
            o
        }
        other => panic!("expected an action prompt, got {other:?}"),
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn shifts() -> serde_json::Value {
    json!({"events": [{"title": "Shift", "start": "2026-12-09T08:00", "end": "2026-12-09T16:00"}, {"title": "Shift", "start": "2026-12-10T08:00", "end": "2026-12-10T16:00"}]})
}

fn pc_share(pc: &Paths, s: PcSettings) -> PcRepo {
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..s });
    share.set_sharing(true, false).unwrap();
    share
}

#[test]
fn the_already_paired_phone_allows_an_app_action_and_the_pc_hands_it_to_the_app() {
    let _guard_root = tempfile::Builder::new().prefix("bos-oar1-ok-").tempdir().unwrap();
        let root = _guard_root.path().to_path_buf();
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone, phone2) = (side(&root, "pc"), side(&root, "phone"), side(&root, "phone2"));
    let a = armory(&pc);
    let share = pc_share(&pc, PcSettings::default());
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let src2 = armory(&phone2).pc_pair(&share.pair().unwrap().payload, "Tablet").unwrap();
    let dev = share.devices();
    assert!(dev.iter().all(|d| d.approve_requests && d.approve_installs && d.has_key), "every approval kind is on by default (no re-pairing)");

    // The agent's Calendar events.add: the same prompt reaches both phones, with the exact arguments.
    let o = ask(&pc, &a, "c1", "events.add", shifts());
    assert_eq!(share.offer_approval(o.approval_request(now())).unwrap(), 2);
    let n = fetch_pc_notices(&phone).into_iter().find(|n| n.notice.kind == KIND_APPROVAL).expect("the approval notice");
    assert_eq!(n.notice.route.as_deref(), Some("approve:c1"));
    assert_eq!(n.notice.title, "Allow: Add events in Calendar?");
    assert!(n.notice.text.contains("pm asks Calendar to: Add events.") && n.notice.text.contains("2026-12-09T08:00"), "{}", n.notice.text);
    let got = fetch_pc_approvals(&phone);
    assert_eq!(got.enabled, vec![src.id.clone()]);
    let req = got.requests[0].request.clone();
    assert_eq!((req.kind.as_str(), req.app_id.as_str(), req.version.as_str(), req.title.as_str()), (KIND_ACTION, "calendar", "events.add", "Add events"));
    assert_eq!(req.args.as_ref(), Some(&shifts()), "the exact arguments, as the PC prompt shows them");
    assert!(req.shows_what_it_hashes() && req.expires_at > now());

    // Allow on the phone: signed with its key, verified by the PC, first answer wins.
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap());
    assert!(share.pending_approvals().is_empty(), "first come: off the pending list at once");
    assert!(fetch_pc_notices(&phone2).iter().any(|n| n.notice.kind == KIND_APPROVAL_CLOSED && n.notice.tag.as_deref() == Some("approve-c1")), "the other phone's prompt closes live");
    let late = answer_pc_approval(&phone2, &src2.id, &req, true).unwrap_err().to_string();
    assert!(late.contains(Refusal::NotPending.message()), "{late}");
    let done = share.apply_remote_answers_with(&a, |_| Err("no grant here".into()));
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].answer.device_name.as_str(), done[0].answer.kind.as_str()), ("Pixel", KIND_ACTION));
    let handed = done[0].handed.as_ref().expect("approved: the call is handed to the app");
    assert_eq!((handed.id.as_str(), handed.action.as_str()), ("calendar", "events.add"));
    assert_eq!(a.action_handed("calendar").len(), 1, "the app's page takes the call now");
    assert!(a.action_answer("c1", false).is_err(), "the PC's own click finds it answered");

    // Decline from the phone: the app is never asked.
    let o = ask(&pc, &a, "c2", "events.add", json!({"events": []}));
    share.offer_approval(o.approval_request(now())).unwrap();
    let req = fetch_pc_approvals(&phone).requests.into_iter().find(|r| r.request.rid == "c2").unwrap().request;
    assert!(!answer_pc_approval(&phone, &src.id, &req, false).unwrap());
    let done = share.apply_remote_answers_with(&a, |_| Err("no grant here".into()));
    assert_eq!(done[0].result.as_ref().unwrap().state, "declined");
    assert!(done[0].handed.is_none());
    assert_eq!(a.inbox_result("c2").unwrap().state, "declined");

    // Allowed on the PC first: the phones' requests close, the phone's late answer is refused, and the PC records who.
    let o = ask(&pc, &a, "c3", "events.add", shifts());
    share.offer_approval(o.approval_request(now())).unwrap();
    let req = fetch_pc_approvals(&phone).requests.into_iter().find(|r| r.request.rid == "c3").unwrap().request;
    a.action_answer("c3", true).unwrap();
    share.answered_on_pc("c3", "calendar", true, "handed");
    assert!(fetch_pc_approvals(&phone).requests.is_empty());
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap_err().to_string().contains(Refusal::NotPending.message()));

    let log: Vec<String> = share.approvals_audit(30).into_iter().map(|e| format!("{}:{}:{}", e.by, e.outcome, e.device_name)).collect();
    for want in ["phone:accepted:Pixel", "phone:handed:Pixel", "phone:declined:Pixel", "pc:handed:", "phone:refused:not-pending:Tablet"] {
        assert!(log.iter().any(|l| l == want), "missing {want} in {log:?}");
    }
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_services_plan_is_offered_again_when_it_is_in_and_changed_arguments_or_a_plan_never_pass() {
    let _guard_root = tempfile::Builder::new().prefix("bos-oar1-plan-").tempdir().unwrap();
        let root = _guard_root.path().to_path_buf();
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone) = (side(&root, "pc"), side(&root, "phone"));
    let a = armory(&pc);
    let share = pc_share(&pc, PcSettings::default());
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();

    // A write with a preview: offered while the plan is asked; only Decline would pass.
    let o = ask(&pc, &a, "p1", "plan.apply", json!({"server": "web-1", "image": "nginx:1.27"}));
    assert!(o.previewing());
    share.offer_approval(o.approval_request(now())).unwrap();
    let early = fetch_pc_approvals(&phone).requests[0].request.clone();
    assert!(early.plan_pending);
    let e = answer_pc_approval(&phone, &src.id, &early, true).unwrap_err().to_string();
    assert!(e.contains(Refusal::Mismatch.message()), "{e}");
    // The app answers the plan: the request is offered again with it (a new hash).
    a.action_done("calendar", "p1", Ok(json!({"summary": "1 change", "changes": [{"text": "web-1: nginx 1.25 -> 1.27"}]}))).unwrap();
    share.offer_approval(a.action_approval_request("p1", now()).unwrap()).unwrap();
    let req = fetch_pc_approvals(&phone).requests[0].request.clone();
    assert!(!req.plan_pending && req.plan.is_some() && req.sha256 != early.sha256);
    // An answer signed for the request before the plan (the old hash) no longer matches.
    let e = answer_pc_approval(&phone, &src.id, &early, false).unwrap_err().to_string();
    assert!(e.contains(Refusal::Mismatch.message()), "{e}");
    // A phone shown other arguments than its hash covers never signs.
    let forged = battalion_host::armory::pcrepo::approvals::ApprovalRequest { args: Some(json!({"server": "db-1"})), ..req.clone() };
    assert!(answer_pc_approval(&phone, &src.id, &forged, true).unwrap_err().to_string().contains("do not match its hash"));
    // The real one passes and the plan's call is handed to the app.
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap());
    let done = share.apply_remote_answers_with(&a, |_| Err("no grant here".into()));
    assert_eq!(done[0].handed.as_ref().map(|o| o.action.as_str()), Some("plan.apply"));
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn requests_expire_the_switch_and_the_setting_turn_it_off_and_an_unpaired_device_is_refused() {
    let _guard_root = tempfile::Builder::new().prefix("bos-oar1-off-").tempdir().unwrap();
        let root = _guard_root.path().to_path_buf();
    let _ = std::fs::remove_dir_all(&root);
    let (pc, phone, stranger) = (side(&root, "pc"), side(&root, "phone"), side(&root, "stranger"));
    let a = armory(&pc);
    let share = pc_share(&pc, PcSettings { approval_request_ttl_ms: 1, ..PcSettings::default() });
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();

    // Expiry: a request with a 1 ms life is gone before the phone looks; its shown notice is dismissed; an answer is refused.
    let o = ask(&pc, &a, "e1", "events.add", shifts());
    share.offer_approval(o.approval_request(now())).unwrap();
    let req = share.pending_approvals()[0].clone();
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert!(fetch_pc_approvals(&phone).requests.is_empty(), "expired: not listed");
    let e = answer_pc_approval(&phone, &src.id, &req, true).unwrap_err().to_string();
    assert!(e.contains(Refusal::NotPending.message()) || e.contains(Refusal::Expired.message()), "{e}");
    assert!(fetch_pc_notices(&phone).iter().any(|n| n.notice.kind == KIND_APPROVAL_CLOSED && n.notice.tag.as_deref() == Some("approve-e1")));
    assert!(share.approvals_audit(10).iter().any(|e| e.rid == "e1" && e.outcome == "expired"));
    assert_eq!(a.inbox_result("e1").unwrap().state, "waiting", "the PC's own prompt still waits");
    share.stop();

    // The per-device switch off: the phone is offered nothing and its answer is refused. (A restarted test server listens on a
    // new port: the phone pairs again.)
    let share = pc_share(&pc, PcSettings::default());
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let o = ask(&pc, &a, "e2", "events.add", shifts());
    share.offer_approval(o.approval_request(now())).unwrap();
    let req = fetch_pc_approvals(&phone).requests[0].request.clone();
    assert!(share.set_device_gate(&src.id, battalion_host::armory::pcrepo::approvals::Gate::Requests, false).unwrap());
    assert!(fetch_pc_approvals(&phone).requests.is_empty());
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap_err().to_string().contains(Refusal::NotAllowed.message()));
    share.set_device_gate(&src.id, battalion_host::armory::pcrepo::approvals::Gate::Requests, true).unwrap();

    // An unpaired device: its bearer is refused before any approval code runs.
    assert!(fetch_pc_approvals(&stranger).requests.is_empty(), "a device that never paired sees nothing");
    // A revoked phone: refused too.
    share.revoke(&src.id).unwrap();
    assert!(answer_pc_approval(&phone, &src.id, &req, true).is_err(), "revoked: refused");
    share.stop();

    // pcRepo.remoteApprovals off: no phone is offered anything.
    let share = pc_share(&pc, PcSettings { remote_approvals: false, ..PcSettings::default() });
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();
    let o = ask(&pc, &a, "e3", "events.add", shifts());
    assert_eq!(share.offer_approval(o.approval_request(now())).unwrap(), 0);
    assert!(fetch_pc_approvals(&phone).requests.is_empty());
    let _ = src;
    share.stop();
    let _ = std::fs::remove_dir_all(&root);
}
