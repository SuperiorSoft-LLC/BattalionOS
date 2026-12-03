// SPDX-License-Identifier: MPL-2.0
//! The C5 test client (feature `test-client`, built only into the `bos-test-c5-*` images): plays the device and the
//! release pipeline against a manager on loopback, so the crash test needs nothing on the host but Docker.
//!
//! ```text
//! client keygen   --out FILE                                   a throwaway minisign key; prints its public line
//! client manifest --version V --ref REPO --digest D --out FILE [--platform linux/amd64]
//! client sign     --key FILE --in FILE --out FILE              the .minisig of a release manifest
//! client update   --key FILE --device ID --manifest FILE --sig FILE [--addr IP:PORT] [--timeout-ms N]
//! ```

use crate::release::{manifest_json, UpdateArgs, MANAGER_ID};
use battalion_host::armory::devicekey::DeviceKey;
use battalion_services_api::command::{CommandRequest, Op, Proof};
use battalion_services_api::SignedFields;
use std::net::SocketAddr;
use std::process::ExitCode;
use std::time::Duration;

fn rand_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn key(path: &str) -> Result<DeviceKey, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    DeviceKey::parse_secret(&text, "test key").map_err(|e| format!("{path}: {e:?}"))
}

pub fn run(raw: &[String]) -> ExitCode {
    let Some((cmd, rest)) = raw.split_first() else { return crate::usage("client needs keygen, manifest, sign or update") };
    let args = match crate::Args::parse(rest, &["downgrade"]) {
        Ok(a) => a,
        Err(e) => return crate::usage(&e),
    };
    let need = |k: &str| args.get(k).map(str::to_string).ok_or_else(|| format!("--{k} is required"));
    let res: Result<(), String> = (|| match cmd.as_str() {
        "keygen" => {
            let k = DeviceKey::generate().map_err(|e| format!("{e:?}"))?;
            std::fs::write(need("out")?, k.secret_box("bos-test-c5 throwaway key")).map_err(|e| e.to_string())?;
            println!("{}", k.public_line());
            Ok(())
        }
        "manifest" => {
            let m = manifest_json(&need("version")?, &need("ref")?, &need("digest")?, args.get("platform").unwrap_or("linux/amd64"));
            std::fs::write(need("out")?, m).map_err(|e| e.to_string())
        }
        "sign" => {
            let k = key(&need("key")?)?;
            let data = std::fs::read(need("in")?).map_err(|e| e.to_string())?;
            std::fs::write(need("out")?, k.sign_with(&data, "bos-test-c5 manager release", "signature from minisign secret key")).map_err(|e| e.to_string())
        }
        "update" => {
            let k = key(&need("key")?)?;
            let device = need("device")?;
            let manifest = std::fs::read_to_string(need("manifest")?).map_err(|e| e.to_string())?;
            let minisig = std::fs::read_to_string(need("sig")?).map_err(|e| e.to_string())?;
            let addr: SocketAddr = args.get("addr").unwrap_or("127.0.0.1:18995").parse().map_err(|_| "--addr must be IP:PORT")?;
            let timeout = Duration::from_millis(args.num::<u64>("timeout-ms")?.unwrap_or(30_000));
            let hello: serde_json::Value = serde_json::from_str(&crate::http::probe_hello(addr, timeout)?).map_err(|e| e.to_string())?;
            let instance = hello["state"]["instanceId"].as_str().ok_or("hello has no instanceId")?.to_string();
            let ua = UpdateArgs { manifest, minisig, downgrade: args.flag("downgrade") };
            let (rid, nonce, at) = (format!("c5-{}", rand_hex(8)), rand_hex(16), crate::takeover::now_ms());
            let f = SignedFields { instance_id: instance, device_id: device.clone(), rid: rid.clone(), op: Op::ManagerUpdate, subject: MANAGER_ID.into(), plan_sha256: ua.plan_sha256(), at, nonce: nonce.clone() };
            let msg = f.message().map_err(|e| format!("{e:?}"))?;
            let signature = k.sign(msg.as_bytes(), "bos-test-c5 device");
            let req = CommandRequest {
                op: Op::ManagerUpdate.name().into(),
                subject: MANAGER_ID.into(),
                args: serde_json::to_value(&ua).map_err(|e| e.to_string())?,
                plan_sha256: Some(ua.plan_sha256()),
                proof: Proof::Signed { device_id: device, rid, at, nonce, signature },
            };
            let body = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
            let (status, answer) = crate::http::post_cmd(addr, &body, timeout)?;
            println!("{answer}");
            if status == 200 {
                Ok(())
            } else {
                Err(format!("manager.update answered {status}"))
            }
        }
        other => Err(format!("unknown client command: {other}")),
    })();
    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("client {cmd}: {e}");
            ExitCode::from(1)
        }
    }
}
