// SPDX-License-Identifier: MPL-2.0
//! WEB-2 guard: no hard-coded limit in the gateway. Every number of `crates/battalion-server/src` is a named `web.*` setting with
//! its default in `WebSettings::default` (between the `limits:begin` / `limits:end` markers); the HTTP status table (between
//! `status:begin` / `status:end`) is a protocol, not a limit, and so is a line marked `// not-a-limit: <reason>` (a radix). Any
//! other literal of two or more digits fails this test.

use regex::Regex;
use std::path::Path;

/// `text` without its test module, its marked regions, its string literals and its comments.
fn code_only(text: &str) -> String {
    let text = text.split("#[cfg(test)]").next().unwrap_or(text);
    let mut out = String::new();
    let mut skip = false;
    for line in text.lines() {
        let t = line.trim();
        if t == "// limits:begin" || t == "// status:begin" {
            skip = true;
            continue;
        }
        if t == "// limits:end" || t == "// status:end" {
            skip = false;
            continue;
        }
        if !skip && !line.contains("// not-a-limit:") {
            out.push_str(line);
            out.push('\n');
        }
    }
    let strings = Regex::new(r#""(?:[^"\\]|\\.)*""#).unwrap();
    let out = strings.replace_all(&out, "\"\"");
    let comments = Regex::new(r"//.*").unwrap();
    comments.replace_all(&out, "").into_owned()
}

#[test]
fn every_number_in_the_gateway_is_a_named_setting() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let number = Regex::new(r"\b\d[\d_]*\d\b").unwrap();
    let mut hits = Vec::new();
    let mut files = 0;
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("rs") {
            continue;
        }
        files += 1;
        let code = code_only(&std::fs::read_to_string(&p).unwrap());
        for (i, line) in code.lines().enumerate() {
            if let Some(m) = number.find(line) {
                hits.push(format!("{}:{}: {}", p.file_name().unwrap().to_string_lossy(), i + 1, m.as_str()));
            }
        }
    }
    assert!(files >= 5, "the guard found too few files: {files}");
    assert!(hits.is_empty(), "name these numbers as web.* settings (settings.rs): {hits:?}");
}

#[test]
fn the_guard_sees_a_bare_number() {
    assert!(Regex::new(r"\b\d[\d_]*\d\b").unwrap().is_match(&code_only("let n = 4096;\n")));
    assert!(!Regex::new(r"\b\d[\d_]*\d\b").unwrap().is_match(&code_only("// limits:begin\nlet n = 4096;\n// limits:end\nlet s = \"8080\"; // 30\n")));
}
