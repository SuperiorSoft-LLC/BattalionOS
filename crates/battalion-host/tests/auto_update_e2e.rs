// SPDX-License-Identifier: MPL-2.0
//! AUTO-UPDATE-1: "Update PC now" from a paired phone, end to end through the one approval seam (OS-APPROVE-REMOTE-1): the PC's
//! real share server (loopback, port 0), the phone half signing with its own OS device key, the PC verifying and handing the
//! approved request to the host's handler. Temp homes only; nothing is installed.

use battalion_host::armory::autoupdate::{os_update_request, KIND_OS_UPDATE};
use battalion_host::armory::osupdate::OsUpdate;
use battalion_host::armory::pcrepo::{PcRepo, Settings as PcSettings};
use battalion_host::armory::pcsource::{answer_pc_approval, fetch_pc_approvals, fetch_pc_notices};
use battalion_host::armory::{Armory, DefaultFetcher, InboxResult, Settings};
use battalion_host::supervisor::Settings as SupSettings;
use battalion_host::Paths;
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
    Armory::with_parts(paths.clone(), sup, "0.2.20", Settings { http_timeout_ms: 10_000, ..Settings::default() }, Arc::new(DefaultFetcher { timeout_ms: 10_000, allow_loopback_http: false }))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

fn handler(a: &battalion_host::armory::pcrepo::approvals::RemoteAnswer) -> Result<InboxResult, String> {
    assert_eq!(a.kind, KIND_OS_UPDATE, "only the update request reaches the host's handler here");
    let state = if a.approve { "approved" } else { "declined" };
    Ok(InboxResult { schema: 1, rid: a.rid.clone(), state: state.into(), id: Some(a.app_id.clone()), version: Some(a.version.clone()), from: None, message: String::new(), result: None })
}

#[test]
fn a_phone_approves_update_pc_now_and_the_host_gets_the_build_it_saw() {
    let tmp = tempfile::Builder::new().prefix("bos-au1-").tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (pc, phone) = (side(&root, "pc"), side(&root, "phone"));
    let a = armory(&pc);
    let share = PcRepo::with_settings(pc.clone(), PcSettings { port: 0, notice_scan_ms: 3_600_000, ..PcSettings::default() });
    share.set_sharing(true, false).unwrap();
    let src = armory(&phone).pc_pair(&share.pair().unwrap().payload, "Pixel").unwrap();

    let offer = OsUpdate { version: "0.2.21".into(), signature: "sig-1".into(), ..Default::default() };
    assert_eq!(share.offer_approval(os_update_request(&offer, "0.2.20", now())).unwrap(), 1, "the paired phone gets the offer");
    let n = fetch_pc_notices(&phone).into_iter().find(|n| n.notice.route.as_deref() == Some("approve:osupdate-0.2.21")).expect("the phone's notice");
    assert!(n.notice.title.contains("Update PC to 0.2.21"), "{}", n.notice.title);

    let req = fetch_pc_approvals(&phone).requests.into_iter().next().expect("the phone lists it").request;
    assert_eq!((req.kind.as_str(), req.version.as_str(), req.title.as_str()), (KIND_OS_UPDATE, "0.2.21", "Update PC to 0.2.21"));
    assert!(req.shows_what_it_hashes());

    // The phone's signed approval reaches the host's handler once, as that build.
    assert!(answer_pc_approval(&phone, &src.id, &req, true).unwrap());
    let done = share.apply_remote_answers_with(&a, handler);
    assert_eq!(done.len(), 1);
    assert_eq!((done[0].answer.kind.as_str(), done[0].answer.version.as_str(), done[0].answer.device_name.as_str()), (KIND_OS_UPDATE, "0.2.21", "Pixel"));
    assert_eq!(done[0].result.as_ref().unwrap().state, "approved");
    assert!(share.apply_remote_answers_with(&a, handler).is_empty(), "an answer is acted on once");

    // A decline is recorded and the host is told no.
    let next = OsUpdate { version: "0.2.22".into(), signature: "sig-2".into(), ..Default::default() };
    share.offer_approval(os_update_request(&next, "0.2.21", now())).unwrap();
    let req = fetch_pc_approvals(&phone).requests.into_iter().find(|r| r.request.version == "0.2.22").unwrap().request;
    assert!(!answer_pc_approval(&phone, &src.id, &req, false).unwrap());
    let done = share.apply_remote_answers_with(&a, handler);
    assert_eq!(done[0].result.as_ref().unwrap().state, "declined");
}
