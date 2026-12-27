// SPDX-License-Identifier: MPL-2.0
//! WEB-FIX-4 guard: every shell event a body raises names the person it concerns (`emit_user*`; WEB-FIX-5 removed the caller-less `emit_signed_in`). A plain
//! `emit` / `emit_to` is machine-wide and must be on `MACHINE_WIDE` with its reason.

use std::path::Path;

/// (file under `src/shell`, event const, reason). Empty today: os-update, armory-progress, network and sources-changed are
/// raised by the host (desktop/android), outside `battalion_host::shell`.
const MACHINE_WIDE: [(&str, &str, &str); 0] = [];

#[test]
fn every_shell_emit_is_per_person_or_listed_machine_wide() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/shell");
    let mut bad = Vec::new();
    let mut seen = 0;
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.ends_with(".rs") {
            continue;
        }
        let text = std::fs::read_to_string(e.path()).unwrap();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") || t.contains("fn emit") {
                continue;
            }
            if t.contains("emit_user") {
                seen += 1;
            }
            if t.contains("emit_signed_in") {
                bad.push(format!("{name}:{}: a caller-less emit (WEB-FIX-5): name the person: {t}", i + 1));
            }
            let plain = [".emit(", ".emit_to("].iter().any(|p| t.contains(p)) || t.contains("self.emit(");
            if plain && !MACHINE_WIDE.iter().any(|(f, k, _)| *f == name && t.contains(k)) {
                bad.push(format!("{name}:{}: {t}", i + 1));
            }
        }
    }
    assert!(seen >= 15, "guard found too few per-person emits: {seen}");
    assert!(bad.is_empty(), "machine-wide shell emit not on MACHINE_WIDE:\n{}", bad.join("\n"));
}
