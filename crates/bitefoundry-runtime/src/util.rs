//! Small shared utilities used across BiteFoundry runtime modules.

use std::{
    borrow::Cow,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

/// Encodes `bytes` as lowercase hexadecimal without external crate dependencies.
pub fn hex_encode(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let input = bytes.as_ref();
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Constant-time equality comparison for fixed-length secrets such as IPC tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Strips the Windows extended-length verbatim path prefix (`\\?\` or `\\?\UNC\`)
/// when present, returning `Cow::Borrowed` if untouched.
pub fn strip_verbatim_prefix(path: &str) -> Cow<'_, str> {
    if let Some(unc_rest) = path.strip_prefix(r"\\?\UNC\") {
        return Cow::Owned(format!(r"\\{unc_rest}"));
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        return Cow::Borrowed(rest);
    }
    Cow::Borrowed(path)
}

/// Canonicalizes the deepest existing ancestor of `path` and re-appends any non-existent
/// trailing components. Useful for hashing a config/data directory consistently even before
/// it has been created on disk.
pub fn canonicalize_existing_ancestor(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut cur = abs.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for comp in tail.into_iter().rev() {
                out.push(comp);
            }
            return out;
        }
        match (cur.file_name(), cur.parent()) {
            (Some(name), Some(parent)) => {
                tail.push(name.to_os_string());
                cur = parent;
            }
            _ => return abs,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_encode_formats_lowercase() {
        assert_eq!(hex_encode([]), "");
        assert_eq!(hex_encode([0x00, 0x0a, 0xfe, 0x5c]), "000afe5c");
    }

    #[test]
    fn constant_time_eq_handles_equal_different_and_mismatched_lengths() {
        assert!(constant_time_eq(b"secret-token", b"secret-token"));
        assert!(!constant_time_eq(b"secret-token", b"secret-tokeN"));
        assert!(!constant_time_eq(b"short", b"longer"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn strip_verbatim_prefix_handles_local_and_unc() {
        assert_eq!(strip_verbatim_prefix(r"\\?\C:\Users\me"), r"C:\Users\me");
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\file.txt"),
            r"\\server\share\file.txt"
        );
        let plain = "/home/user/.config/app";
        let res = strip_verbatim_prefix(plain);
        assert!(matches!(res, Cow::Borrowed(_)));
        assert_eq!(res.as_ref(), plain);
    }

    #[test]
    fn canonicalize_existing_ancestor_handles_nonexistent_leaf() {
        let tmp = tempfile::tempdir().unwrap();
        let nested = tmp.path().join("does-not-exist").join("leaf");
        let resolved = canonicalize_existing_ancestor(&nested);
        let expected = fs::canonicalize(tmp.path())
            .unwrap()
            .join("does-not-exist")
            .join("leaf");
        assert_eq!(resolved, expected);
    }
}
