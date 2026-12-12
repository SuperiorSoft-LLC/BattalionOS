// SPDX-License-Identifier: MPL-2.0
fn main() {
    // UNIFY-3: one alias for "a phone or tablet" (android or ios); code says bos_mobile, not the android OS.
    println!("cargo:rustc-check-cfg=cfg(bos_mobile)");
    if matches!(std::env::var("CARGO_CFG_TARGET_OS").as_deref(), Ok("android" | "ios")) {
        println!("cargo:rustc-cfg=bos_mobile");
    }
}
