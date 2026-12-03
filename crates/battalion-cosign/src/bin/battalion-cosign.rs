// SPDX-License-Identifier: MPL-2.0
//! `battalion-cosign`: check an image's key-based cosign signature with this crate's verifier (CM-C1L), the same code
//! the engine runs before a pull. Run through `cargo run -p battalion-cosign --bin battalion-cosign`.
//!
//! ```text
//! battalion-cosign verify <registry host[:port]>/<repo>@sha256:<hex> --key <cosign.pub>
//! ```
//! Plain http only for a loopback registry (the local `bos-local-registry`). Exit 0 and `OK ...` when a signature
//! verifies; exit 1 and the reason otherwise.

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn run(args: &[String]) -> Result<String, String> {
    let usage = "usage: battalion-cosign verify <host[:port]>/<repo>@sha256:<hex> --key <cosign.pub>";
    if args.first().map(String::as_str) != Some("verify") {
        return Err(usage.into());
    }
    let image = args.get(1).ok_or(usage)?;
    let key_path = flag(args, "--key").ok_or("--key <cosign.pub> is required")?;
    let (name, digest) = image.split_once('@').ok_or("the image must be pinned: <host[:port]>/<repo>@sha256:<hex>")?;
    let (registry, repo) = name.split_once('/').ok_or("the image must name its registry: <host[:port]>/<repo>@...")?;
    let pem = std::fs::read_to_string(&key_path).map_err(|e| format!("{key_path}: {e}"))?;
    battalion_cosign::verify_image(registry, repo, digest, &pem).map_err(|e| format!("{image}: {e}"))?;
    Ok(format!("OK {image}: signed by {key_path}"))
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(m) => println!("{m}"),
        Err(e) => {
            eprintln!("battalion-cosign: {e}");
            std::process::exit(1);
        }
    }
}
