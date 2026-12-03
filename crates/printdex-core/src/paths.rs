//! Comparison keys for relative paths that came from somewhere else.
//!
//! macOS hands out file names decomposed (NFD), Windows and Linux hand
//! them out as typed (usually NFC). The same folder is therefore spelled
//! two ways by two installs, or by a backup made on another system. Paths
//! stay as the OS returned them, on disk and in the database; only the
//! keys used to compare them are normalized.

use std::borrow::Cow;

use unicode_normalization::{IsNormalized, UnicodeNormalization, is_nfc_quick};

/// The NFC form of `rel`, borrowed when it already is NFC.
pub fn path_key(rel: &str) -> Cow<'_, str> {
    match is_nfc_quick(rel.chars()) {
        IsNormalized::Yes => Cow::Borrowed(rel),
        // "Maybe" needs the full check: normalize and see if it changed.
        _ => {
            let nfc: String = rel.nfc().collect();
            if nfc == rel {
                Cow::Borrowed(rel)
            } else {
                Cow::Owned(nfc)
            }
        }
    }
}

/// A key under which two spellings of one name compare equal on a file
/// system that ignores case and normalization (APFS, NTFS): [`path_key`],
/// lowercased.
pub fn fold_key(name: &str) -> String {
    path_key(name).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nfd_becomes_nfc_and_nfc_is_borrowed() {
        let nfd = "Bu\u{0308}cher";
        let nfc = "B\u{fc}cher";
        assert_eq!(path_key(nfd), nfc);
        assert!(matches!(path_key(nfc), Cow::Borrowed(_)));
        assert!(matches!(path_key("plain/ascii"), Cow::Borrowed(_)));
        assert_eq!(fold_key("Bu\u{0308}CHER"), fold_key("b\u{fc}cher"));
    }
}
