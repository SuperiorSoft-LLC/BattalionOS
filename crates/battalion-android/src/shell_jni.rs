// SPDX-License-Identifier: MPL-2.0
//! PHONE-CLOSE-X-1: the native half of `ShellTask.kt`. The shell's own task was swiped away in Android's Recents (MainActivity
//! finished) while the OS process lives on: every running app is stopped, as the OS's Exit does (`commands::shell_closed`). A
//! panic never crosses into Java.

use jni::objects::JClass;
use jni::sys::jint;
use jni::JNIEnv;

/// `ShellTask.nativeShellClosed()`: how many apps could not be stopped (-1 before setup or on a panic).
#[no_mangle]
pub extern "system" fn Java_org_battalionos_os_ShellTask_nativeShellClosed(_env: JNIEnv, _class: JClass) -> jint {
    std::panic::catch_unwind(battalion_desktop::commands::shell_closed).unwrap_or(-1)
}
