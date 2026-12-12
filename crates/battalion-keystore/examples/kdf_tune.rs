// SPDX-License-Identifier: MPL-2.0
//! CM-K1: measure the Argon2id cost of an unlock on this machine, to pick parameters near the 0.5 s target
//! (CLOUD-MANAGER 4.6). Run in release: `cargo run -j 2 --release -p battalion-keystore --example kdf_tune`.
//! Works in a temporary folder; it never opens a real BattalionOS keystore.

use battalion_keystore::{KdfParams, Keystore, Options};
use std::time::Instant;

fn main() {
    let pass = "kdf-tune-passphrase";
    for (m_mib, t) in [(64, 3), (128, 2), (128, 3), (192, 2), (256, 1), (256, 2), (256, 3), (384, 2)] {
        let dir = std::env::temp_dir().join(format!("bos-kdf-tune-{}-{m_mib}-{t}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let opts = Options { kdf: KdfParams { memory_kib: m_mib * 1024, iterations: t, parallelism: 1 }, reap_every: None, ..Default::default() };
        let ks = Keystore::open(&dir, opts);
        ks.create(pass).expect("create");
        let mut best = f64::MAX;
        for _ in 0..3 {
            let s = Instant::now();
            ks.verify_passphrase(pass).expect("verify");
            best = best.min(s.elapsed().as_secs_f64());
        }
        println!("m={m_mib:>3} MiB t={t} p=1: {:.3} s", best);
        drop(ks);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
