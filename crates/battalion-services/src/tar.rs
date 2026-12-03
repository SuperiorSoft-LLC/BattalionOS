// SPDX-License-Identifier: MPL-2.0
//! A minimal ustar writer: regular files only, for `put_archive` (secret files, the Caddyfile). No directories, no
//! links, names up to 100 bytes. That is all the engine ever puts into a container.

/// One regular file of an archive.
pub struct TarFile<'a> {
    /// A plain file name (no `/`), at most 100 bytes.
    pub name: &'a str,
    pub body: &'a [u8],
    /// Octal permission bits, e.g. `0o400`.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
}

/// The archive of `files`, or `None` when a name is empty, too long or holds a `/`.
pub fn archive(files: &[TarFile]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for f in files {
        if f.name.is_empty() || f.name.len() > 100 || f.name.contains('/') || f.name.contains('\0') {
            return None;
        }
        let mut h = [0u8; 512];
        h[..f.name.len()].copy_from_slice(f.name.as_bytes());
        octal(&mut h[100..108], f.mode as u64);
        octal(&mut h[108..116], f.uid as u64);
        octal(&mut h[116..124], f.gid as u64);
        octal(&mut h[124..136], f.body.len() as u64);
        octal(&mut h[136..148], 0); // mtime
        h[156] = b'0';
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        let s = format!("{sum:06o}\0 ");
        h[148..156].copy_from_slice(s.as_bytes());
        out.extend_from_slice(&h);
        out.extend_from_slice(f.body);
        out.resize(out.len().div_ceil(512) * 512, 0);
    }
    out.extend_from_slice(&[0u8; 1024]);
    Some(out)
}

/// A zero-padded octal field ending in NUL.
fn octal(field: &mut [u8], v: u64) {
    let w = field.len() - 1;
    let s = format!("{v:0w$o}");
    let s = &s[s.len().saturating_sub(w)..];
    field[..w].copy_from_slice(s.as_bytes());
    field[w] = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_file_archive_has_header_body_and_trailer() {
        let a = archive(&[TarFile { name: "pg_password", body: b"secret", mode: 0o400, uid: 70, gid: 70 }]).unwrap();
        assert_eq!(a.len(), 512 + 512 + 1024);
        assert_eq!(&a[..11], b"pg_password");
        assert_eq!(&a[100..107], b"0000400");
        assert_eq!(&a[108..115], b"0000106"); // 70
        assert_eq!(&a[124..135], b"00000000006");
        assert_eq!(&a[512..518], b"secret");
        // checksum: the header summed with the checksum field as spaces
        let mut h = a[..512].to_vec();
        h[148..156].copy_from_slice(b"        ");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        assert_eq!(std::str::from_utf8(&a[148..154]).unwrap(), format!("{sum:06o}"));
    }

    #[test]
    fn bad_names_are_refused() {
        for n in ["", "a/b", &"x".repeat(101)] {
            assert!(archive(&[TarFile { name: n, body: b"", mode: 0o400, uid: 0, gid: 0 }]).is_none(), "{n}");
        }
    }
}
