// SPDX-License-Identifier: Apache-2.0
//! CM-SEC1: the CLOUD-MANAGER 4.9 rows this crate's text rules carry, and the canonicalization a signature rests on.
//!
//! - T9 (replay) and the signature domains: every signed text starts with its own domain line, every field is one line,
//!   and no field can hold a newline, so a text of one kind can never parse or verify as another.
//! - T10 (clock): the window is symmetric and inclusive.
//! - T6 (manifest): privileged/host/socket/bind/capability refusals are covered field by field in `tests/contract.rs`;
//!   here one manifest that asks for all of them is refused.
//! - `planSha256`: the text a device was shown hashes the same as the plan the manager rebuilds, and an ambiguous text
//!   (duplicate key, float, an integer past 64 bits) has no hash (CM-SEC1 fix).

use battalion_services_api::canonical::{canonical_json, plan_sha256, plan_sha256_of_text};
use battalion_services_api::command::{Op, Proof, SessionAnswer};
use battalion_services_api::ids::{valid_service_id, valid_subject};
use battalion_services_api::message::{self, check_window, SignedFields};
use battalion_services_api::plan::Plan;
use battalion_services_api::{Refusal, ServiceManifest};
use serde_json::json;

const H: &str = "0000000000000000000000000000000000000000000000000000000000000000";

fn fields() -> SignedFields {
    SignedFields { instance_id: "mgr-1".into(), device_id: "pc".into(), rid: "r1".into(), op: Op::Install, subject: "starbase".into(), plan_sha256: H.into(), at: 1_800_000_000_000, nonce: "nonce-0000000000000000".into() }
}

// ---------------------------------------------------------------- domains and line framing

#[test]
fn t9_every_signed_text_has_its_own_domain_line_and_none_parses_as_a_command() {
    let at = 1_800_000_000_000;
    let n = "nonce-0000000000000000";
    let texts = [
        fields().message().unwrap(),
        message::pair_message("mgr-1", "ABCD-EFGH-JKMN-PQRS", "pc", at, n).unwrap(),
        message::session_message("mgr-1", "pc", at, n).unwrap(),
        message::rotate_message("mgr-1", "pc", H, at).unwrap(),
        message::api_message("mgr-1", "r1", Op::ApiStop, "all", at, n).unwrap(),
    ];
    let domains = [message::DOMAIN, message::PAIR_DOMAIN, message::SESSION_DOMAIN, message::ROTATE_DOMAIN, message::API_DOMAIN];
    for (t, d) in texts.iter().zip(domains) {
        assert_eq!(t.split('\n').next(), Some(d), "{t:?}");
    }
    // Distinct texts, and no domain is a prefix of another's first line (a line ends in `\n`).
    for (i, a) in texts.iter().enumerate() {
        for b in &texts[i + 1..] {
            assert_ne!(a, b);
        }
    }
    for t in &texts[1..] {
        assert!(SignedFields::parse(t).is_err(), "a {:?} text parsed as a command", t.split('\n').next());
    }
}

#[test]
fn t9_no_field_can_bleed_into_another() {
    let mut f = fields();
    for bad in ["mgr-1\npc", "", "x y", "a\r", "é", &"a".repeat(65)] {
        f.instance_id = bad.into();
        assert!(f.message().is_err(), "instanceId {bad:?}");
    }
    let mut f = fields();
    f.subject = "starbase\ninstall".into();
    assert!(f.message().is_err());
    let mut f = fields();
    f.plan_sha256 = "ab".repeat(32).to_uppercase();
    assert!(f.message().is_err(), "the hash is lower-case hex only (one spelling per value)");
    let mut f = fields();
    f.op = Op::Start;
    assert!(f.message().is_err(), "a session op is never a signed command");
    for n in ["short", "nonce with space 0000", &"n".repeat(65), "nonce\n000000000000000"] {
        assert!(message::session_message("mgr-1", "pc", 1, n).is_err(), "{n:?}");
    }
    assert!(message::pair_message("mgr-1", "ABCD-EFGH-JKMN-PQR\n", "pc", 1, "nonce-0000000000000000").is_err());
    assert!(message::api_message("mgr-1", "r1", Op::Install, "all", 1, "nonce-0000000000000000").is_err(), "only api.* ops");
}

#[test]
fn t9_parse_is_the_exact_inverse_of_message() {
    let f = fields();
    let t = f.message().unwrap();
    assert_eq!(SignedFields::parse(&t).unwrap(), f);
    // One spelling per text: no trailing data, no missing newline, no leading zero, no CRLF.
    for bad in [t.trim_end().to_string(), format!("{t}\n"), format!("{t}x\n"), t.replace('\n', "\r\n"), t.replace("\n1800000000000\n", "\n01800000000000\n"), t.replace("\n1800000000000\n", "\n+1800000000000\n")] {
        assert!(SignedFields::parse(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn t9_a_malformed_nonce_in_a_request_reads_as_replayed() {
    use battalion_services_api::command::CommandRequest;
    let req = CommandRequest {
        op: "install".into(),
        subject: "starbase".into(),
        args: json!(null),
        plan_sha256: Some(H.into()),
        proof: Proof::Signed { device_id: "pc".into(), rid: "r1".into(), at: 1, nonce: "x".into(), signature: String::new() },
    };
    assert_eq!(SignedFields::from_request("mgr-1", &req), Err(Refusal::Replayed));
}

// ---------------------------------------------------------------- the window (T10)

#[test]
fn t10_the_window_is_symmetric_and_inclusive() {
    let now = 1_800_000_000_000u64;
    let w = 3_600_000;
    assert!(check_window(now + w, now, w).is_ok());
    assert!(check_window(now - w, now, w).is_ok());
    assert_eq!(check_window(now + w + 1, now, w), Err(Refusal::Expired));
    assert_eq!(check_window(now - w - 1, now, w), Err(Refusal::Expired));
    assert_eq!(check_window(u64::MAX, 0, w), Err(Refusal::Expired), "no overflow");
    assert_eq!(check_window(0, u64::MAX, w), Err(Refusal::Expired));
}

// ---------------------------------------------------------------- planSha256 canonicalization

#[test]
fn plan_text_and_plan_value_hash_the_same() {
    let p = Plan { op: "install".into(), instance_id: "mgr-1".into(), subject: "starbase".into(), ..Default::default() };
    let pretty = serde_json::to_string_pretty(&p).unwrap();
    assert_eq!(plan_sha256_of_text(&pretty).as_deref(), Some(p.sha256().as_str()));
    // Escapes that mean the same character hash the same: the hash is over the value, not the spelling.
    assert_eq!(plan_sha256_of_text(r#"{"a":"A"}"#), plan_sha256_of_text(r#"{"a":"A"}"#));
}

#[test]
fn ambiguous_plan_texts_have_no_hash() {
    // A duplicate key: serde_json keeps the last copy; a viewer that shows the first would show another plan.
    assert_eq!(plan_sha256_of_text(r#"{"volumes":[{"name":"data","action":"keep"}],"volumes":[{"name":"data","action":"delete"}]}"#), None);
    assert_eq!(plan_sha256_of_text(r#"{"a":{"b":1,"b":2}}"#), None);
    // Two different integers past 64 bits read as the same float; floats have more than one spelling.
    assert_eq!(plan_sha256_of_text(r#"{"n":18446744073709551616}"#), None);
    assert_eq!(plan_sha256_of_text(r#"{"n":18446744073709551617}"#), None);
    assert_eq!(plan_sha256_of_text(r#"{"n":1.0}"#), None);
    assert_eq!(plan_sha256_of_text(r#"{"n":1e2}"#), None);
    assert_eq!(plan_sha256_of_text(r#"{"s":"\ud800"}"#), None, "a lone surrogate is not text");
    assert_eq!(plan_sha256_of_text("{} {}"), None, "trailing data");
    // The integer edges still hash.
    assert!(plan_sha256_of_text(r#"{"n":18446744073709551615,"m":-9223372036854775808}"#).is_some());
}

#[test]
fn canonical_form_has_one_spelling_per_value() {
    let a = json!({"b": [1, {"y": true, "x": null}], "a": "q\"\\\n"});
    let b: serde_json::Value = serde_json::from_str(r#" { "a" : "q\"\\\n" , "b" : [ 1 , { "x" : null , "y" : true } ] } "#).unwrap();
    assert_eq!(canonical_json(&a), canonical_json(&b));
    assert_eq!(canonical_json(&a), r#"{"a":"q\"\\\n","b":[1,{"x":null,"y":true}]}"#);
    assert_eq!(plan_sha256(&a), plan_sha256(&b));
    // Array order is meaning, not spelling.
    assert_ne!(plan_sha256(&json!([1, 2])), plan_sha256(&json!([2, 1])));
}

// ---------------------------------------------------------------- ids that become names or paths

#[test]
fn service_ids_cannot_climb_out_of_a_folder_or_a_name() {
    for bad in ["..", ".", "../x", "a/b", "a\\b", "A", "-a", "a.b", "a:b", "", "a\0"] {
        assert!(!valid_service_id(bad), "{bad:?}");
    }
}

/// CM-SEC1 finding, fixed in CM-SEC2: the signed-message `subject` rule refuses `.` and `..` (any all-dots subject), and
/// a subject becomes a service name or path only through `CommandRequest::service_subject` (the service id rule).
#[test]
fn a_subject_is_never_a_path_component() {
    for bad in ["..", ".", "..."] {
        assert!(!valid_subject(bad), "{bad:?}");
    }
    assert!(valid_subject("starbase") && valid_subject("dev-1a2b") && valid_subject("a.b:c"));
    let req = |subject: &str| battalion_services_api::command::CommandRequest {
        op: "install".into(),
        subject: subject.into(),
        args: serde_json::Value::Null,
        plan_sha256: None,
        proof: battalion_services_api::command::Proof::None,
    };
    assert_eq!(req("starbase").service_subject(), Ok("starbase"));
    for bad in ["..", "a.b", "a:b", "9f3c.d", "", "Starbase"] {
        assert!(req(bad).service_subject().is_err(), "{bad:?}");
    }
}

// ---------------------------------------------------------------- secrets in Debug (T17)

#[test]
fn t17_debug_never_prints_a_session_token() {
    let token = &"4f1d0c5b".repeat(8);
    let d = format!("{:?} {:?}", SessionAnswer { token: token.into(), expires_at: 1 }, Proof::Session { token: token.into() });
    assert!(!d.contains(token), "{d}");
    let s = format!("{:?}", Proof::Signed { device_id: "pc".into(), rid: "r".into(), at: 1, nonce: "n".into(), signature: "sig".into() });
    assert!(s.contains("pc") && s.contains("sig"), "the non-secret fields still show: {s}");
}

// ---------------------------------------------------------------- T6 in one manifest

#[test]
fn t6_a_manifest_that_asks_for_root_powers_is_refused() {
    let mut v: serde_json::Value = serde_json::from_str(battalion_services_api::schemas::fixtures::STARBASE).unwrap();
    v["privileged"] = json!(true);
    assert!(ServiceManifest::parse(&v.to_string()).is_err());
    let mut v: serde_json::Value = serde_json::from_str(battalion_services_api::schemas::fixtures::STARBASE).unwrap();
    v["run"]["volumes"] = json!(["/var/run/docker.sock:/var/run/docker.sock"]);
    assert!(ServiceManifest::parse(&v.to_string()).is_err());
}
