// SPDX-License-Identifier: MPL-2.0
//! REF-NET-1..3: the network pieces an app package and the OS package share: a capped, hashed download
//! (`fetch_to`), a small capped read (`fetch_small`), the version compare and the file-name sanitiser.

use super::*;
use std::io::Write;

/// How many bytes a download may have.
pub(crate) enum Size {
    /// Exactly this many (a feed's `size`): more or fewer is a `SizeMismatch`.
    Exact(u64),
    /// At most this many (`what` names the thing in the `TooLarge` error); the server's announced size is the total
    /// for progress, and a last `on_bytes(got, got)` reports the end.
    AtMost(u64, &'static str),
}

/// Stream `url` into `dest`, capped by `size`, hashing as it goes; `expected_sha` (hex, any case) is checked at the
/// end (`ShaMismatch`). Returns the sha256 (hex) of what was written. `on_bytes(got, total)` is paced; total is 0
/// while unknown. A failed download leaves `dest` for the caller to remove.
pub(crate) fn fetch_to(fetcher: &dyn Fetcher, url: &str, dest: &Path, size: Size, expected_sha: Option<&str>, on_bytes: &mut dyn FnMut(u64, u64)) -> Result<String> {
    let (mut rd, announced) = fetcher.open_sized(url).map_err(|e| ArmoryError::Fetch { url: url.to_string(), reason: e.to_string() })?;
    let total = match size {
        Size::Exact(n) => n,
        Size::AtMost(..) => announced,
    };
    let mut out = std::fs::File::create(dest)?;
    let mut sha = Sha256::new();
    let (mut buf, mut got) = (vec![0u8; 64 * 1024], 0u64);
    let mut pace = progress::Pace::new();
    loop {
        let n = rd.read(&mut buf).map_err(|e| ArmoryError::Fetch { url: url.to_string(), reason: format!("connection lost after {got} bytes: {e}") })?;
        if n == 0 {
            break;
        }
        got += n as u64;
        match size {
            Size::Exact(n) if got > n => return Err(ArmoryError::SizeMismatch { expected: n, got }),
            Size::AtMost(limit, what) if got > limit => return Err(ArmoryError::TooLarge { what, limit }),
            _ => {}
        }
        sha.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        if let Some(p) = pace.tick(got, total) {
            on_bytes(p.0, p.1);
        }
    }
    match size {
        Size::Exact(n) if got != n => return Err(ArmoryError::SizeMismatch { expected: n, got }),
        _ => {}
    }
    out.sync_all()?;
    if let Size::AtMost(..) = size {
        on_bytes(got, got);
    }
    let h = hex(&sha.finalize());
    if expected_sha.is_some_and(|e| !h.eq_ignore_ascii_case(e)) {
        return Err(ArmoryError::ShaMismatch);
    }
    Ok(h)
}

/// Read a small remote document through `fetcher`, capped at `max` bytes (`what` names it in `TooLarge`).
pub(crate) fn fetch_small(fetcher: &dyn Fetcher, url: &str, max: u64, what: &'static str) -> Result<Vec<u8>> {
    let rd = fetcher.open(url).map_err(|e| ArmoryError::Fetch { url: url.into(), reason: e.to_string() })?;
    let mut buf = Vec::new();
    rd.take(max + 1).read_to_end(&mut buf).map_err(|e| ArmoryError::Fetch { url: url.into(), reason: e.to_string() })?;
    if buf.len() as u64 > max {
        return Err(ArmoryError::TooLarge { what, limit: max });
    }
    Ok(buf)
}

/// SOURCES-LIVE-1: [`fetch_small`] with the validators of the copy the OS holds: `None` = the server says that copy is still
/// current. The validators to keep come back with a fresh body.
pub(crate) fn fetch_small_if(fetcher: &dyn Fetcher, url: &str, max: u64, what: &'static str, known: &Validator) -> Result<Option<(Vec<u8>, Validator)>> {
    let fetch_err = |e: io::Error| ArmoryError::Fetch { url: url.into(), reason: e.to_string() };
    match fetcher.open_if(url, known).map_err(fetch_err)? {
        Conditional::NotModified => Ok(None),
        Conditional::Fresh(rd, v) => {
            let mut buf = Vec::new();
            rd.take(max + 1).read_to_end(&mut buf).map_err(fetch_err)?;
            if buf.len() as u64 > max {
                return Err(ArmoryError::TooLarge { what, limit: max });
            }
            Ok(Some((buf, v)))
        }
    }
}

/// Is the OS feed's `latest` newer than the running `current`? Both must be major.minor.patch.
pub(crate) fn os_newer(latest: &str, current: &str) -> Result<bool> {
    match (Version::parse(latest), Version::parse(current)) {
        (Some(n), Some(o)) => Ok(n > o),
        _ => Err(ArmoryError::Feed(format!("OS feed version '{latest}' or own version '{current}' is not major.minor.patch"))),
    }
}

/// A version as part of a file name: ASCII letters, digits and dots kept, anything else `_`.
pub(crate) fn safe_name(version: &str) -> String {
    version.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect()
}

#[cfg(test)]
mod tests {
    use super::os_newer;

    /// BOS-UPDATE-GATE-1: X.Y.Z against X.Y.Z-NNNNN, both ways, and numeric pre-release tags of different lengths.
    #[test]
    fn os_newer_orders_release_and_numbered_prerelease() {
        assert!(os_newer("0.2.5", "0.2.4").unwrap());
        assert!(!os_newer("0.2.4", "0.2.5").unwrap());
        assert!(!os_newer("0.2.5", "0.2.5").unwrap());
        assert!(os_newer("0.2.5", "0.2.5-12345").unwrap(), "the release is newer than its pre-release");
        assert!(!os_newer("0.2.5-12345", "0.2.5").unwrap(), "a pre-release is older than its release");
        assert!(os_newer("0.2.5-12345", "0.2.4").unwrap());
        assert!(os_newer("0.2.5-12346", "0.2.5-12345").unwrap());
        assert!(os_newer("0.2.5-10", "0.2.5-9").unwrap(), "numeric tags compare as numbers");
        assert!(!os_newer("0.2.5-9", "0.2.5-10").unwrap(), "numeric tags compare as numbers");
        assert!(os_newer("0.2.5-rc.2", "0.2.5-rc.1").unwrap());
        assert!(os_newer("0.2.5-rc.10", "0.2.5-rc.9").unwrap(), "numeric dot parts compare as numbers");
        assert!(os_newer("0.2.5", "0.2.x").is_err());
    }

    /// INTEG-13: local QA builds are <next release>-dev.<N> (docs/local-repo.md): dev builds come after the last release,
    /// in number order (dev.10 after dev.9), and the release itself comes after all of them.
    #[test]
    fn dev_builds_order_between_the_last_release_and_the_next() {
        assert!(os_newer("0.2.20-dev.1", "0.2.19").unwrap());
        assert!(os_newer("0.2.20-dev.2", "0.2.20-dev.1").unwrap());
        assert!(os_newer("0.2.20-dev.10", "0.2.20-dev.9").unwrap(), "numeric, not text, order");
        assert!(!os_newer("0.2.20-dev.1", "0.2.20-dev.2").unwrap());
        assert!(!os_newer("0.2.20-dev.1", "0.2.20-dev.1").unwrap());
        assert!(os_newer("0.2.20", "0.2.20-dev.98").unwrap());
        assert!(!os_newer("0.2.20-dev.5", "0.2.20").unwrap(), "a release is never offered its own dev build");
    }

    /// BOS-AND-UPD-OLDER-1: an installed build is never offered an equal or older version.
    #[test]
    fn an_equal_or_older_feed_is_never_offered() {
        assert!(!os_newer("0.1.14", "0.1.14").unwrap());
        assert!(!os_newer("0.1.14", "0.1.15").unwrap());
        assert!(!os_newer("0.1.9", "0.1.14").unwrap(), "numeric, not text, order");
        assert!(!os_newer("0.1.14", "0.2.0").unwrap());
    }
}
