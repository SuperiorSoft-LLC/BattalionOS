// SPDX-License-Identifier: MPL-2.0
//! `catalog-sign`: sign a services catalog (CM-C4). Run through `scripts/catalog-sign`.
//!
//! ```text
//! catalog-sign new-key <dir> [name]      a THROWAWAY key pair: <dir>/<name>.key and <dir>/<name>.pub
//! catalog-sign sign <catalog.json> --key <secret.key> [--out <file>]   writes catalog.json.minisig
//! catalog-sign verify <catalog.json> --pub <public key line or .pub file>
//! ```
//! It refuses any path inside the owner's real key folders. The real SuperiorSoft key is the owner's decision.

use battalion_services::catalogs::{new_key, public_of, refuse_real_key_path, sign_catalog, signature_key_id};
use std::path::PathBuf;

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn run(args: &[String]) -> Result<String, String> {
    let guard = |p: &PathBuf| refuse_real_key_path(p);
    match args.first().map(String::as_str) {
        Some("new-key") => {
            let dir = PathBuf::from(args.get(1).ok_or("usage: catalog-sign new-key <dir> [name]")?);
            guard(&dir)?;
            let name = args.get(2).cloned().unwrap_or_else(|| "catalog-throwaway".into());
            let (secret, public) = new_key("BattalionOS catalog THROWAWAY key (tests only)")?;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            std::fs::write(dir.join(format!("{name}.key")), secret).map_err(|e| e.to_string())?;
            std::fs::write(dir.join(format!("{name}.pub")), format!("{public}\n")).map_err(|e| e.to_string())?;
            Ok(format!("wrote {0}/{1}.key and {0}/{1}.pub (a throwaway: never use it for a real catalog)", dir.display(), name))
        }
        Some("sign") => {
            let file = PathBuf::from(args.get(1).ok_or("usage: catalog-sign sign <catalog.json> --key <secret.key>")?);
            let key = PathBuf::from(flag(args, "--key").ok_or("--key <secret key file> is required")?);
            guard(&file)?;
            guard(&key)?;
            let out = flag(args, "--out").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("{}.minisig", file.display())));
            guard(&out)?;
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let secret = std::fs::read_to_string(&key).map_err(|e| format!("{}: {e}", key.display()))?;
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let sig = sign_catalog(&secret, &bytes, &format!("file:{name}"))?;
            std::fs::write(&out, sig).map_err(|e| e.to_string())?;
            Ok(format!("signed {} -> {} (public key {})", file.display(), out.display(), public_of(&secret)?))
        }
        Some("verify") => {
            let file = PathBuf::from(args.get(1).ok_or("usage: catalog-sign verify <catalog.json> --pub <key>")?);
            let key = flag(args, "--pub").ok_or("--pub <public key line or .pub file> is required")?;
            let key = match std::fs::read_to_string(&key) {
                Ok(t) => t.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("untrusted comment")).unwrap_or("").to_string(),
                Err(_) => key,
            };
            let bytes = std::fs::read(&file).map_err(|e| format!("{}: {e}", file.display()))?;
            let sig = std::fs::read_to_string(format!("{}.minisig", file.display())).map_err(|e| format!("no signature: {e}"))?;
            battalion_services::catalogs::verify_one(&key, &bytes, &sig)?;
            Ok(format!("OK: signed by key {}", signature_key_id(&sig).unwrap_or_default()))
        }
        _ => Err("usage: catalog-sign new-key <dir> [name] | sign <catalog.json> --key <secret.key> [--out f] | verify <catalog.json> --pub <key>".into()),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(m) => println!("{m}"),
        Err(e) => {
            eprintln!("catalog-sign: {e}");
            std::process::exit(1);
        }
    }
}
