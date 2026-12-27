// SPDX-License-Identifier: MPL-2.0
//! MOD-OPENWITH-1: the pure logic of the `openwith.` module, ONE source for both runtimes. The compiled-in module
//! (`modules/openwith.rs`) and the wasm module (`modules/openwith/` at the repo root, which `#[path]`-includes this file) both
//! wrap it, so a swap between them changes nothing a caller sees. It needs serde_json only: no host calls, no file access.
//!
//! Calls (JSON in, JSON out):
//! - `openwith.decide {ext, appId?, apps: [{id, name, ui, fileTypes: [{label, extensions, mime}]}]}` ->
//!   `{open: id}` or `{choose: [{id, name, label}]}`; errors `bad_args`, `no_such_app`, `no_app`.
//! - `openwith.defaults {}` -> `{ext: appId}`.
//! - `openwith.set {ext, app?}` remembers `app` for `ext` (`app` absent or null forgets it) -> the defaults.
//!
//! State = the defaults, `{"v": 1, "defaults": {ext: appId}}`. The old `state/open-with.json` (`{"schema": 1, "defaults": ..}`)
//! is understood too, so the one-time import of it is just an `import`.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// A refused call: the stable code and a sentence (the host maps it to a `CapError`).
pub type Fail = (&'static str, String);

/// The MIME type of an extension, for the common kinds; `None` for the rest.
pub fn mime_of(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "txt" | "log" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => "application/json",
        "xml" => "application/xml",
        "yaml" | "yml" => "application/yaml",
        "toml" => "application/toml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

fn valid_extension(e: &str) -> bool {
    (1..=16).contains(&e.len()) && e.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b'+'))
}

fn valid_id(id: &str) -> bool {
    let b = id.as_bytes();
    (2..=63).contains(&b.len()) && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit()) && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

fn strings<'a>(v: &'a Value, key: &str) -> impl Iterator<Item = &'a str> {
    v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str)
}

/// Does the file type `t` cover a file with extension `ext`? By extension, or by MIME type (`text/plain`, or `text/*`).
fn type_matches(t: &Value, ext: &str) -> bool {
    if strings(t, "extensions").any(|e| e == ext) {
        return true;
    }
    let Some(mime) = mime_of(ext) else { return false };
    let major = mime.split('/').next().unwrap_or("");
    strings(t, "mime").any(|m| m == mime || m.strip_suffix("/*").is_some_and(|mj| mj == major))
}

/// The apps with a page that declare a type covering `ext`, in the order given: `[{id, name, label}]`.
fn candidates(apps: &Value, ext: &str) -> Vec<Value> {
    apps.as_array()
        .into_iter()
        .flatten()
        .filter(|a| a.get("ui").and_then(Value::as_bool).unwrap_or(false))
        .filter_map(|a| {
            let t = a.get("fileTypes").and_then(Value::as_array)?.iter().find(|t| type_matches(t, ext))?;
            Some(json!({ "id": a.get("id")?, "name": a.get("name").cloned().unwrap_or(Value::Null), "label": t.get("label").cloned().unwrap_or(Value::Null) }))
        })
        .collect()
}

/// The module's whole state.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Logic {
    pub defaults: BTreeMap<String, String>,
}

impl Logic {
    pub fn call(&mut self, cmd: &str, args: &Value) -> Result<Value, Fail> {
        match cmd {
            "openwith.decide" => self.decide(args),
            "openwith.defaults" => Ok(json!(self.defaults)),
            "openwith.set" => {
                let ext = args.get("ext").and_then(Value::as_str).unwrap_or("");
                if !valid_extension(ext) {
                    return Err(("bad_args", format!("'{ext}' is not an extension")));
                }
                match args.get("app") {
                    None | Some(Value::Null) => {
                        self.defaults.remove(ext);
                    }
                    Some(Value::String(a)) if valid_id(a) => {
                        self.defaults.insert(ext.to_string(), a.clone());
                    }
                    Some(a) => return Err(("bad_args", format!("{a} is not an app id"))),
                }
                Ok(json!(self.defaults))
            }
            _ => Err(("unknown", format!("'{cmd}' is not an openwith call"))),
        }
    }

    /// Pick the app for a file of extension `ext`: `appId` when given (it must be a candidate), else the remembered default
    /// (while it is still a candidate), else the chooser. The chooser is shown even for one candidate: the person decides.
    fn decide(&self, args: &Value) -> Result<Value, Fail> {
        let ext = args.get("ext").and_then(Value::as_str).filter(|e| valid_extension(e)).ok_or(("bad_args", "ext is required".to_string()))?;
        let cands = candidates(args.get("apps").unwrap_or(&Value::Null), ext);
        let has = |id: &str| cands.iter().any(|c| c["id"] == id);
        match args.get("appId") {
            None | Some(Value::Null) => {}
            Some(Value::String(id)) => return if has(id) { Ok(json!({ "open": id })) } else { Err(("no_such_app", format!("app '{id}' does not open this kind of file"))) },
            Some(_) => return Err(("bad_args", "appId must be an app id".into())),
        }
        if cands.is_empty() {
            return Err(("no_app", format!("no installed app opens '.{ext}' files")));
        }
        match self.defaults.get(ext).filter(|d| has(d)) {
            Some(d) => Ok(json!({ "open": d })),
            None => Ok(json!({ "choose": cands })),
        }
    }

    pub fn export(&self) -> Value {
        json!({ "v": 1, "defaults": self.defaults })
    }

    /// Take the state of this version or of the old defaults file (`{"schema": 1, "defaults": ..}`).
    pub fn import(&mut self, v: &Value) -> Result<(), String> {
        if v["v"] != 1 && v["schema"] != 1 {
            return Err(format!("state version {} is not understood", if v["v"].is_null() { &v["schema"] } else { &v["v"] }));
        }
        let m: &Map<String, Value> = v["defaults"].as_object().ok_or("defaults missing")?;
        self.defaults = m.iter().filter_map(|(k, a)| a.as_str().filter(|a| valid_extension(k) && valid_id(a)).map(|a| (k.clone(), a.to_string()))).collect();
        Ok(())
    }
}
