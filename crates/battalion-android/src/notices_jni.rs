// SPDX-License-Identifier: MPL-2.0
//! PUSH-1: the native half of the background notice job (`PcNotices.kt`). WorkManager or the opt-in service runs it with no
//! Tauri app, no window and no shell, so it takes only the OS home (`<Context.dataDir>/os`, as `run()` sets it) and calls the
//! same phone code the Armory uses (`pcsource::fetch_pc_notices` / `ack_pc_notices`: pinned TLS 1.3, the device secret). A
//! panic never crosses into Java: it answers "nothing".

use battalion_host::armory::pcsource::{ack_pc_notices, fetch_pc_notices};
use battalion_host::Paths;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jstring};
use jni::JNIEnv;

fn text(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(String::from).unwrap_or_default()
}

/// `PcNotices.nativeFetch(home)`: the JSON array of the notices every paired PC holds for this phone.
#[no_mangle]
pub extern "system" fn Java_org_battalionos_os_PcNotices_nativeFetch(mut env: JNIEnv, _class: JClass, home: JString) -> jstring {
    let home = text(&mut env, &home);
    let out = std::panic::catch_unwind(|| serde_json::to_string(&fetch_pc_notices(&Paths::new(home))).unwrap_or_else(|_| "[]".into())).unwrap_or_else(|_| "[]".into());
    env.new_string(out).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}

/// `PcNotices.nativeAck(home, pc, ids)`: acks the notices `ids` (a JSON array of strings) on PC `pc`; how many it removed.
#[no_mangle]
pub extern "system" fn Java_org_battalionos_os_PcNotices_nativeAck(mut env: JNIEnv, _class: JClass, home: JString, pc: JString, ids: JString) -> jint {
    let (home, pc, ids) = (text(&mut env, &home), text(&mut env, &pc), text(&mut env, &ids));
    let ids: Vec<String> = serde_json::from_str(&ids).unwrap_or_default();
    std::panic::catch_unwind(|| ack_pc_notices(&Paths::new(home), &pc, &ids) as jint).unwrap_or(0)
}

/// COLL-SYNC-6 `PcNotices.nativeSync(home, notices)`: runs the collection rounds the fetched notices ask for (`pc.collection`);
/// answers `{"outcomes": [...], "ack": [{"pc", "id"}]}` (see `collsync_jni`). A panic answers an empty result.
#[no_mangle]
pub extern "system" fn Java_org_battalionos_os_PcNotices_nativeSync(mut env: JNIEnv, _class: JClass, home: JString, notices: JString) -> jstring {
    let (home, notices) = (text(&mut env, &home), text(&mut env, &notices));
    let out = crate::collsync_jni::sync_notices_text(&home, &notices);
    env.new_string(out).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
}
