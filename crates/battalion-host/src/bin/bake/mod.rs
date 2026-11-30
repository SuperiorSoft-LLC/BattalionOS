// SPDX-License-Identifier: MPL-2.0
//! CRUD-6: `bos-pack bake <definition.json> <out-dir> [--views manage,table] [--id <app-id>] [--force]`.
//!
//! A thin generator on top of a collection definition (docs/crud/DESIGN.md, "bake is a thin generator"): it checks the
//! definition with the rule set of `packages/crud/collection.schema.json` (the same file the TS side is tested against,
//! so the rules are never forked) and writes a plain no-build app that mounts the core views for that collection.
//! Every file it writes is recorded in `bake.lock.json` with its sha256; a re-run replaces a file only when it is still
//! what bake wrote, so a file the user edited is kept unless `--force`.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

/// The rule set, shared with packages/crud (test/collection-schema.test.ts keeps it equal to parseCollection).
pub const SCHEMA: &str = include_str!("../../../../../packages/crud/collection.schema.json");
const FRAME_JS: &str = include_str!("../../../../../templates/plain-app/bos-frame.js");
/// CRUD-7: the crud library major a baked app loads (the OS serves it at `/_bos/sdk/crud/<major>/`; `--embed` copies it).
pub const CRUD_MAJOR: &str = "1";
const LOCK: &str = "bake.lock.json";
/// The views `mount()` of packages/crud draws. More than one are drawn one after another over the same records.
pub const VIEWS: &[&str] = &["page", "create", "read", "manage", "table"];
/// What a bake without `--views` mounts: the page with Edit and Delete, then the table.
pub const DEFAULT_VIEWS: &[&str] = &["manage", "table"];

#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}
impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.path.is_empty() { write!(f, "{}", self.message) } else { write!(f, "{}: {}", self.path, self.message) }
    }
}

struct Rules {
    root: Value,
}

impl Rules {
    fn load() -> Rules {
        Rules { root: serde_json::from_str(SCHEMA).expect("collection.schema.json is JSON") }
    }
    fn at(&self, ptr: &str) -> &Value {
        self.root.pointer(ptr).unwrap_or(&Value::Null)
    }
    /// Follow a local `$ref` (`#/$defs/x`).
    fn resolve<'a>(&'a self, node: &'a Value) -> &'a Value {
        match node.get("$ref").and_then(Value::as_str).and_then(|r| r.strip_prefix('#')) {
            Some(p) => self.at(p),
            None => node,
        }
    }
    /// The subset of JSON Schema this file uses: type, pattern, minimum, const, enum.
    fn fits(&self, v: &Value, node: &Value) -> bool {
        let node = self.resolve(node);
        if let Some(c) = node.get("const") {
            return v == c;
        }
        let ok_type = match node.get("type").and_then(Value::as_str) {
            Some("string") => v.is_string(),
            Some("boolean") => v.is_boolean(),
            Some("integer") => v.as_f64().is_some_and(|n| n.fract() == 0.0),
            Some("number") => v.is_number(),
            Some("object") => v.is_object(),
            Some("array") => v.is_array(),
            _ => true,
        };
        if !ok_type {
            return false;
        }
        if let (Some(p), Some(s)) = (node.get("pattern").and_then(Value::as_str), v.as_str()) {
            if !regex::Regex::new(p).expect("schema pattern").is_match(s) {
                return false;
            }
        }
        if let (Some(m), Some(n)) = (node.get("minimum").and_then(Value::as_f64), v.as_f64()) {
            if n < m {
                return false;
            }
        }
        if let (Some(m), Some(a)) = (node.get("minItems").and_then(Value::as_u64), v.as_array()) {
            if (a.len() as u64) < m {
                return false;
            }
        }
        // x-regex: the string is itself a pattern (a text field's `pattern`), so it must compile.
        if node.get("x-regex").is_some() && !v.as_str().is_some_and(|s| regex::Regex::new(s).is_ok()) {
            return false;
        }
        if node.get("x-day").is_some() && !v.as_str().is_some_and(is_day) {
            return false;
        }
        if let Some(Value::Array(e)) = node.get("enum") {
            if !e.contains(v) {
                return false;
            }
        }
        true
    }
    fn strs(&self, ptr: &str) -> Vec<String> {
        self.at(ptr).as_array().map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()).unwrap_or_default()
    }
}

/// `YYYY-MM-DD` that is a real calendar day (packages/crud kinds.ts `isDay`).
fn is_day(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' || !s.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit()) {
        return false;
    }
    let (y, m, d): (u32, u32, u32) = (s[0..4].parse().unwrap(), s[5..7].parse().unwrap(), s[8..10].parse().unwrap());
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days).contains(&d)
}

/// The choices of a select field: each a non-empty string or `{value, label?}`, values unique (kinds.ts `select`).
fn check_choices(opts: &[Value], base: &str, probs: &mut Vec<Problem>) {
    let mut seen = std::collections::HashSet::new();
    for (i, x) in opts.iter().enumerate() {
        let at = format!("{base}.options[{i}]");
        let v = x.as_str().or_else(|| x.get("value").and_then(Value::as_str));
        match v {
            Some(v) if !v.is_empty() => {
                if !seen.insert(v.to_string()) {
                    probs.push(Problem { path: at.clone(), message: format!("\"{v}\" is an earlier choice") });
                }
            }
            _ => probs.push(Problem { path: at.clone(), message: "a choice is a non-empty string or {value, label}".into() }),
        }
        if x.get("label").is_some_and(|l| !l.is_string()) {
            probs.push(Problem { path: format!("{at}.label"), message: "label must be a string".into() });
        }
    }
}

/// Check a definition (JSON text) as packages/crud `parseCollection` does, with the same messages and paths.
pub fn check(text: &str) -> Result<Value, Vec<Problem>> {
    let p = |path: &str, m: String| Problem { path: path.into(), message: m };
    let doc: Value = serde_json::from_str(text).map_err(|e| vec![p("", format!("not JSON: {e}"))])?;
    let Some(o) = doc.as_object() else { return Err(vec![p("", "a collection must be a JSON object".into())]) };
    let r = Rules::load();
    let mut probs = Vec::new();
    let format = r.at("/properties/format/const").clone();
    match o.get("format") {
        None => probs.push(p("format", format!("format is missing (this package reads {format})"))),
        Some(f) if f != &format => probs.push(p("format", format!("format {f} is not supported (this package reads {format})"))),
        _ => {}
    }
    if !o.get("slug").is_some_and(|s| r.fits(s, r.at("/properties/slug"))) {
        probs.push(p("slug", "slug must be 1 to 64 lowercase letters, digits or '-', starting with a letter".into()));
    }
    let non_empty = r.at("/$defs/nonEmpty").clone();
    let opt = |o: &Map<String, Value>, key: &str, node: &Value, base: &str, msg: &str, probs: &mut Vec<Problem>| {
        if let Some(v) = o.get(key) {
            if !r.fits(v, node) {
                let path = if base.is_empty() { key.to_string() } else { format!("{base}.{key}") };
                probs.push(p(&path, format!("{key} {msg}")));
            }
        }
    };
    for k in ["label", "labelSingular"] {
        opt(o, k, &non_empty, "", "must be a non-empty string", &mut probs);
    }
    let meta = r.strs("/$defs/field/properties/name/not/enum");
    let types = r.strs("/$defs/field/properties/type/enum");
    let field_names: Vec<&str> = o.get("fields").and_then(Value::as_array).map(|a| a.iter().filter_map(|f| f.get("name")?.as_str()).collect()).unwrap_or_default();
    match o.get("fields").and_then(Value::as_array) {
        Some(fields) if !fields.is_empty() => {
            let mut seen = std::collections::HashSet::new();
            for (i, f) in fields.iter().enumerate() {
                let base = format!("fields[{i}]");
                let Some(f) = f.as_object() else {
                    probs.push(p(&base, "a field must be an object".into()));
                    continue;
                };
                let name_ok = f.get("name").is_some_and(|n| n.is_string() && r.fits(n, &json!({"pattern": r.at("/$defs/field/properties/name/pattern")})));
                let name = f.get("name").and_then(Value::as_str).unwrap_or("");
                if !name_ok {
                    probs.push(p(&format!("{base}.name"), "name must be letters, digits or '_', starting with a letter (at most 64)".into()));
                } else if meta.iter().any(|m| m == name) {
                    probs.push(p(&format!("{base}.name"), format!("\"{name}\" is kept for the record itself ({})", meta.join(", "))));
                } else if !seen.insert(name.to_string()) {
                    probs.push(p(&format!("{base}.name"), format!("\"{name}\" is used by an earlier field")));
                }
                let ty = f.get("type").and_then(Value::as_str);
                match ty {
                    None => probs.push(p(&format!("{base}.type"), "type must be a string".into())),
                    Some(t) if !types.iter().any(|k| k == t) => {
                        probs.push(p(&format!("{base}.type"), format!("type \"{t}\" has no field component (known: {})", types.join(", "))))
                    }
                    _ => {}
                }
                opt(f, "label", &non_empty, &base, "must be a non-empty string", &mut probs);
                opt(f, "hint", &non_empty, &base, "must be a non-empty string", &mut probs);
                opt(f, "required", r.at("/$defs/field/properties/required"), &base, "must be true or false", &mut probs);
                if let Some(Value::Object(topts)) = ty.and_then(|t| r.root.get("x-typeOptions")?.get(t)) {
                    let before = probs.len();
                    for (key, node) in topts {
                        let n = r.resolve(node);
                        let msg = match (key.as_str(), n.get("type").and_then(Value::as_str)) {
                            ("options", _) => "must be a list of at least one choice",
                            ("collection", _) => "must be the slug of another collection",
                            ("format", _) => "must be \"email\"",
                            (_, _) if n.get("x-regex").is_some() => "must be a regular expression",
                            (_, _) if n.get("x-day").is_some() => "must be a date (YYYY-MM-DD)",
                            (_, Some("boolean")) => "must be true or false",
                            (_, Some("integer")) => "must be a whole number of 0 or more",
                            (_, Some("number")) => "must be a number",
                            _ => "must be a non-empty string",
                        };
                        if node.get("x-required").is_some() && !f.contains_key(key) {
                            probs.push(p(&format!("{base}.{key}"), format!("{key} {msg}")));
                        }
                        opt(f, key, n, &base, msg, &mut probs);
                    }
                    let num = |k: &str| f.get(k).and_then(Value::as_f64);
                    let order = |lo: &str, hi: &str, what: &str, probs: &mut Vec<Problem>| match (f.get(lo), f.get(hi)) {
                        (Some(Value::Number(a)), Some(Value::Number(b))) if a.as_f64() > b.as_f64() => probs.push(p(&format!("{base}.{lo}"), format!("{lo} is {what} {hi}"))),
                        (Some(Value::String(a)), Some(Value::String(b))) if is_day(a) && is_day(b) && a > b => probs.push(p(&format!("{base}.{lo}"), format!("{lo} is after {hi}"))),
                        _ => {}
                    };
                    order("minLength", "maxLength", "more than", &mut probs);
                    order("min", "max", "more than", &mut probs);
                    if probs.len() == before {
                        if num("step").is_some_and(|s| s <= 0.0) {
                            probs.push(p(&format!("{base}.step"), "step must be more than 0".into()));
                        }
                        if ty == Some("multiline") && num("rows") == Some(0.0) {
                            probs.push(p(&format!("{base}.rows"), "rows must be 1 or more".into()));
                        }
                        if let (Some("select"), Some(Value::Array(o))) = (ty, f.get("options")) {
                            check_choices(o, &base, &mut probs);
                        }
                    }
                }
            }
        }
        _ => probs.push(p("fields", "fields must be a list of at least one field".into())),
    }
    match o.get("titleField") {
        Some(Value::String(t)) if o.get("fields").is_some_and(Value::is_array) && !field_names.contains(&t.as_str()) => {
            probs.push(p("titleField", format!("titleField \"{t}\" is not one of the fields")))
        }
        Some(v) if !v.is_string() => probs.push(p("titleField", "titleField must be a field name".into())),
        _ => {}
    }
    if probs.is_empty() { Ok(doc) } else { Err(probs) }
}

pub struct BakeOptions {
    /// Which of [`VIEWS`]; empty = [`DEFAULT_VIEWS`].
    pub views: Vec<String>,
    /// The app id; default `crud-<slug>`.
    pub id: Option<String>,
    /// Replace files the user changed since the last bake.
    pub force: bool,
    /// CRUD-7: copy the crud library into the app (`lib/`) instead of loading the one the OS serves (the default).
    pub embed: bool,
}

#[derive(Debug, PartialEq)]
pub enum Action {
    Wrote,
    Replaced,
    Same,
    /// Changed by the user since bake wrote it (or not written by bake): left as it is.
    Kept,
}

fn sha(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// The files of the baked app, as (relative path, bytes).
pub fn files(def: &Value, o: &BakeOptions) -> Result<Vec<(String, Vec<u8>)>, String> {
    for v in &o.views {
        if !VIEWS.contains(&v.as_str()) {
            return Err(format!("unknown view \"{v}\" (known: {})", VIEWS.join(", ")));
        }
    }
    let view = match o.views.as_slice() {
        [] => Value::from(DEFAULT_VIEWS.to_vec()),
        [one] => Value::from(one.as_str()),
        many => Value::from(many.to_vec()),
    };
    let slug = def["slug"].as_str().unwrap_or_default();
    let label = def.get("label").and_then(Value::as_str).unwrap_or(slug);
    let id = o.id.clone().unwrap_or_else(|| format!("crud-{slug}"));
    // CRUD-7: by default the page loads the library the OS serves in every app origin; `--embed` ships a copy in `lib/`.
    let lib = |name: &str| battalion_host::sdk::file("crud", CRUD_MAJOR, name).expect("the OS table carries the crud bundle");
    let (js_lib, css_lib) = (lib("battalion-crud.js"), lib("battalion-crud.css"));
    let (js_url, css_url) = if o.embed {
        ("./lib/battalion-crud.js".to_string(), "lib/battalion-crud.css".to_string())
    } else {
        (js_lib.path(), css_lib.path())
    };
    let mut app = json!({
        "manifest": 1,
        "id": id,
        "name": label,
        "version": "0.1.0",
        "publisher": "You",
        "license": "Apache-2.0",
        "contract": { "min": 1, "max": 1 },
        "minOs": "0.1.0",
        "ui": { "entry": "index.html", "window": { "mode": "windowed", "width": 900, "height": 600, "minWidth": 560, "minHeight": 420 } },
        "state": { "schema": 1 },
        "permissions": ["files.read", "files.write"]
    });
    app["sdk"] = json!({ "crud": if o.embed { battalion_host::sdk::OWN } else { CRUD_MAJOR } });
    let html = format!(
        r#"<!doctype html>
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- Baked by bos-pack bake from collection.json. Yours to edit: a re-bake keeps a file you changed. -->
<html lang="en">
  <head>
    <meta charset="utf-8" />
    <meta name="viewport" content="width=device-width, initial-scale=1" />
    <title>{t}</title>
    <link rel="stylesheet" href="{css}" />
    <style>body {{ margin: 0; padding: 16px 20px; }}</style>
  </head>
  <body>
    <div id="app"><p class="bcrud-muted">Loading…</p></div>
    <script type="module" src="app.js"></script>
  </body>
</html>
"#,
        t = esc_html(label),
        css = esc_html(&css_url)
    );
    let js = format!(
        r#"// SPDX-License-Identifier: Apache-2.0
// Baked by bos-pack bake: the core CRUD views of packages/crud over collection.json (the source of truth), no build.
// Under the OS the records are JSON files in Collections/<slug>; in a plain browser they stay in memory.
import {{ frameTransport }} from "./bos-frame.js";
import {{ mount }} from {lib};

const el = document.getElementById("app");
const os = window.parent !== window ? frameTransport(window.parent, window, {{ timeoutMs: 10000 }}) : undefined;
try {{
  const collection = await (await fetch("./collection.json")).json();
  await mount(el, {{ collection, os: os && ((cmd, args) => os.send(cmd, args)), view: {view} }});
}} catch (e) {{
  if (!el.querySelector(".bcrud-banner")) el.textContent = "Could not start: " + (e instanceof Error ? e.message : String(e));
}}
"#,
        view = serde_json::to_string(&view).expect("json"),
        lib = Value::from(js_url)
    );
    let pretty = |v: &Value| format!("{}\n", serde_json::to_string_pretty(v).expect("json")).into_bytes();
    let mut out = vec![
        ("app.json".into(), pretty(&app)),
        ("collection.json".into(), pretty(def)),
        ("index.html".into(), html.into_bytes()),
        ("app.js".into(), js.into_bytes()),
        ("bos-frame.js".into(), FRAME_JS.as_bytes().to_vec()),
    ];
    if o.embed {
        out.push(("lib/battalion-crud.js".into(), js_lib.bytes.to_vec()));
        out.push(("lib/battalion-crud.css".into(), css_lib.bytes.to_vec()));
    }
    Ok(out)
}

/// Write the baked app into `out`. Returns what happened to each file.
pub fn bake(def: &Value, out: &Path, o: &BakeOptions) -> Result<Vec<(String, Action)>, String> {
    let list = files(def, o)?;
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    std::fs::create_dir_all(out).map_err(|e| io(out, e))?;
    let lock_path = out.join(LOCK);
    let lock: Value = std::fs::read_to_string(&lock_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(json!({}));
    let mut new_lock = Map::new();
    let mut done = Vec::new();
    for (rel, bytes) in list {
        let path = out.join(&rel);
        let wrote_hash = lock.get("files").and_then(|f| f.get(&rel)).and_then(Value::as_str).map(str::to_string);
        let action = match std::fs::read(&path) {
            Err(_) => Action::Wrote,
            Ok(cur) if cur == bytes => Action::Same,
            Ok(cur) if o.force || wrote_hash.as_deref() == Some(sha(&cur).as_str()) => Action::Replaced,
            Ok(_) => Action::Kept,
        };
        if matches!(action, Action::Wrote | Action::Replaced) {
            if let Some(d) = path.parent() {
                std::fs::create_dir_all(d).map_err(|e| io(d, e))?;
            }
            std::fs::write(&path, &bytes).map_err(|e| io(&path, e))?;
        }
        // A kept file keeps its old record, so it stays "edited" on the next run too.
        let rec = if action == Action::Kept { wrote_hash.map(Value::from) } else { Some(Value::from(sha(&bytes))) };
        if let Some(h) = rec {
            new_lock.insert(rel.clone(), h);
        }
        done.push((rel, action));
    }
    let lock_text = serde_json::to_string_pretty(&json!({ "generator": "bos-pack bake", "files": new_lock })).expect("json") + "\n";
    std::fs::write(&lock_path, lock_text).map_err(|e| io(&lock_path, e))?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use battalion_host::armory::devicekey::DeviceKey;
    use battalion_host::armory::pack::{pack, PackOptions};

    const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../packages/crud");
    fn opts() -> BakeOptions {
        BakeOptions { views: vec![], id: None, force: false, embed: false }
    }
    fn starter(n: &str) -> Value {
        check(&std::fs::read_to_string(format!("{ROOT}/starters/{n}.json")).unwrap()).unwrap()
    }

    #[test]
    fn shared_cases_match_parse_collection() {
        let cases: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(format!("{ROOT}/test/collection-cases.json")).unwrap()).unwrap();
        for c in cases {
            let got = check(&c["doc"].to_string());
            assert_eq!(got.is_ok(), c["ok"].as_bool().unwrap(), "case {}: {:?}", c["name"], got.err());
        }
    }

    #[test]
    fn problems_carry_paths() {
        let e = check(r#"{"format":1,"slug":"a","fields":[{"name":"t","type":"text"},{"name":"t","type":"money"}]}"#).unwrap_err();
        let s: Vec<String> = e.iter().map(ToString::to_string).collect();
        assert!(s.contains(&"fields[1].name: \"t\" is used by an earlier field".to_string()), "{s:?}");
        assert!(s.iter().any(|x| x.starts_with("fields[1].type: type \"money\"")), "{s:?}");
        assert_eq!(check("nope").unwrap_err()[0].path, "");
    }

    #[test]
    fn every_starter_passes() {
        for n in ["notes", "products", "users"] {
            starter(n);
        }
    }

    #[test]
    fn views_pick_the_mount_view() {
        let d = starter("notes");
        let js = |v: &[&str]| {
            let f = files(&d, &BakeOptions { views: v.iter().map(|s| s.to_string()).collect(), ..opts() }).unwrap();
            String::from_utf8(f.iter().find(|(n, _)| n == "app.js").unwrap().1.clone()).unwrap()
        };
        assert!(js(&[]).contains(r#"view: ["manage","table"]"#));
        assert!(js(&["create", "read"]).contains(r#"view: ["create","read"]"#));
        assert!(js(&["read"]).contains(r#"view: "read""#));
        assert!(js(&["table"]).contains(r#"view: "table""#));
        assert!(files(&d, &BakeOptions { views: vec!["edit".into()], ..opts() }).unwrap_err().contains("unknown view"));
    }

    #[test]
    fn rebake_keeps_user_edits_unless_force() {
        let t = tempfile::tempdir().unwrap();
        let d = starter("products");
        let first = bake(&d, t.path(), &opts()).unwrap();
        assert!(first.iter().all(|(_, a)| *a == Action::Wrote));
        assert!(bake(&d, t.path(), &opts()).unwrap().iter().all(|(_, a)| *a == Action::Same));
        std::fs::write(t.path().join("index.html"), "mine").unwrap();
        // A file bake wrote and the user did not touch is regenerated (here: a new label changes it).
        let mut d2 = d.clone();
        d2["label"] = "Shop".into();
        let r = bake(&d2, t.path(), &opts()).unwrap();
        let act = |r: &[(String, Action)], n: &str| r.iter().find(|(f, _)| f == n).map(|(_, a)| a).unwrap().clone_kind();
        assert_eq!(act(&r, "index.html"), "kept");
        assert_eq!(act(&r, "app.json"), "replaced");
        assert_eq!(std::fs::read_to_string(t.path().join("index.html")).unwrap(), "mine");
        assert_eq!(act(&bake(&d2, t.path(), &opts()).unwrap(), "index.html"), "kept");
        let f = bake(&d2, t.path(), &BakeOptions { force: true, ..opts() }).unwrap();
        assert_eq!(act(&f, "index.html"), "replaced");
        assert!(std::fs::read_to_string(t.path().join("index.html")).unwrap().contains("Shop"));
    }

    #[test]
    fn baked_app_passes_bos_pack() {
        for embed in [false, true] {
            for n in ["notes", "products", "users"] {
                let t = tempfile::tempdir().unwrap();
                let app = t.path().join("app");
                bake(&starter(n), &app, &BakeOptions { embed, ..opts() }).unwrap();
                let o = PackOptions::new(&app, t.path().join("out"));
                let p = pack(&o, &DeviceKey::generate().unwrap()).unwrap_or_else(|e| panic!("{n}: {e}"));
                assert_eq!(p.manifest.id, format!("crud-{n}"));
                assert_eq!(p.manifest.sdk.get("crud").map(String::as_str), Some(if embed { "own" } else { "1" }));
            }
        }
    }

    /// CRUD-7: the default bake loads the library the OS serves and ships no copy; `--embed` ships the copy and loads it.
    #[test]
    fn default_references_the_os_copy_and_embed_ships_its_own() {
        let d = starter("notes");
        let get = |f: &[(String, Vec<u8>)], n: &str| f.iter().find(|(x, _)| x == n).map(|(_, b)| String::from_utf8_lossy(b).to_string());
        let r = files(&d, &opts()).unwrap();
        assert!(get(&r, "lib/battalion-crud.js").is_none() && get(&r, "lib/battalion-crud.css").is_none(), "no copy");
        assert!(get(&r, "app.js").unwrap().contains(r#"import { mount } from "/_bos/sdk/crud/1/battalion-crud.js";"#));
        assert!(get(&r, "index.html").unwrap().contains(r#"href="/_bos/sdk/crud/1/battalion-crud.css""#));
        assert!(battalion_host::sdk::lookup("/_bos/sdk/crud/1/battalion-crud.js").is_some(), "the url bake writes is one the OS serves");
        let e = files(&d, &BakeOptions { embed: true, ..opts() }).unwrap();
        assert!(get(&e, "app.js").unwrap().contains(r#"import { mount } from "./lib/battalion-crud.js";"#));
        assert!(get(&e, "index.html").unwrap().contains(r#"href="lib/battalion-crud.css""#));
        let os = battalion_host::sdk::file("crud", CRUD_MAJOR, "battalion-crud.js").unwrap();
        assert_eq!(e.iter().find(|(x, _)| x == "lib/battalion-crud.js").unwrap().1, os.bytes, "the same bytes the OS serves");
    }

    impl Action {
        fn clone_kind(&self) -> &'static str {
            match self {
                Action::Wrote => "wrote",
                Action::Replaced => "replaced",
                Action::Same => "same",
                Action::Kept => "kept",
            }
        }
    }
}
