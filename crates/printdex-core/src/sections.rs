//! Folder sections of the library overview: which section a model falls
//! in, one level below the current scope, and the natural order sections
//! are shown in. The search query orders grouped results by the same key
//! (see `db::search`), so the app can split them without another query.

use std::cmp::Ordering;

use crate::{LibraryId, Scope};

/// The section a model is shown in.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SectionKey {
    pub library_id: LibraryId,
    /// The section's folder, relative to the library root. For a loose
    /// section: the scope root (`""` at a library's root).
    pub path: String,
    /// Models directly in the scope root, not in a folder below it.
    pub loose: bool,
}

/// The folder sections are counted from: `""` (a library root) except in
/// a folder scope.
pub fn scope_root(scope: &Scope) -> &str {
    match scope {
        Scope::Folder(_, path) => path,
        _ => "",
    }
}

/// The section of the model at `rel_path` in `library_id` when browsing
/// `scope`: the first folder below the scope root, or loose.
pub fn section_key(scope: &Scope, library_id: LibraryId, rel_path: &str) -> SectionKey {
    let root = scope_root(scope);
    let rest = if root.is_empty() {
        rel_path
    } else {
        rel_path
            .strip_prefix(root)
            .and_then(|r| r.strip_prefix('/'))
            .unwrap_or(rel_path)
    };
    match rest.split_once('/') {
        Some((first, _)) => SectionKey {
            library_id,
            path: if root.is_empty() {
                first.to_owned()
            } else {
                format!("{root}/{first}")
            },
            loose: false,
        },
        None => SectionKey {
            library_id,
            path: root.to_owned(),
            loose: true,
        },
    }
}

/// Natural, case-insensitive order: runs of digits compare by value, so
/// "Part 2" comes before "Part 10". A total order: ties fall back to
/// plain byte order. `""` sorts first.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    // Sorting a section's rows compares equal names most of the time.
    if a == b {
        return Ordering::Equal;
    }
    natural_key_cmp(a, b).then_with(|| a.cmp(b))
}

/// [`natural_cmp`] without the byte-order tie break.
fn natural_key_cmp(mut a: &str, mut b: &str) -> Ordering {
    loop {
        let (Some(&ba), Some(&bb)) = (a.as_bytes().first(), b.as_bytes().first()) else {
            return a.is_empty().cmp(&b.is_empty()).reverse();
        };
        if ba.is_ascii_digit() && bb.is_ascii_digit() {
            let (da, ra) = split_digits(a);
            let (db, rb) = split_digits(b);
            let (ta, tb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
            // Same length without leading zeros: compare digit by digit,
            // so numbers of any size work.
            let by_value = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
            if by_value != Ordering::Equal {
                return by_value;
            }
            (a, b) = (ra, rb);
        } else if ba.is_ascii() && bb.is_ascii() {
            let by_byte = ba.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if by_byte != Ordering::Equal {
                return by_byte;
            }
            (a, b) = (&a[1..], &b[1..]);
        } else {
            let (ca, cb) = (first_char(a), first_char(b));
            let by_char = ca.to_lowercase().cmp(cb.to_lowercase());
            if by_char != Ordering::Equal {
                return by_char;
            }
            (a, b) = (&a[ca.len_utf8()..], &b[cb.len_utf8()..]);
        }
    }
}

/// The first character of a non-empty `s`.
fn first_char(s: &str) -> char {
    s.chars().next().unwrap_or_default()
}

/// The leading run of ASCII digits of `s`, and the rest.
fn split_digits(s: &str) -> (&str, &str) {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    s.split_at(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digits_compare_by_value() {
        assert_eq!(natural_cmp("Part 2", "Part 10"), Ordering::Less);
        assert_eq!(natural_cmp("Part 10", "Part 2"), Ordering::Greater);
    }

    #[test]
    fn letters_ignore_case() {
        assert_eq!(natural_cmp("a", "B"), Ordering::Less);
        assert_eq!(natural_cmp("minis", "Minis-old"), Ordering::Less);
    }

    #[test]
    fn total_order() {
        assert_ne!(natural_cmp("a", "A"), Ordering::Equal);
        assert_ne!(natural_cmp("x007", "x7"), Ordering::Equal);
        assert_eq!(natural_cmp("x07", "x7").reverse(), natural_cmp("x7", "x07"));
        assert_eq!(natural_cmp("same", "same"), Ordering::Equal);
    }

    #[test]
    fn non_ascii_letters_ignore_case() {
        assert_eq!(
            natural_cmp("Ärger", "äpfel").reverse(),
            natural_cmp("äpfel", "Ärger")
        );
        assert_eq!(natural_cmp("Ölfass", "ölfass 2"), Ordering::Less);
        assert_eq!(natural_cmp("é", "z"), Ordering::Greater);
    }

    #[test]
    fn empty_first() {
        assert_eq!(natural_cmp("", "a"), Ordering::Less);
        assert_eq!(natural_cmp("", "0"), Ordering::Less);
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        assert_eq!(
            natural_cmp("v99999999999999999999999", "v100000000000000000000000"),
            Ordering::Less
        );
    }

    #[test]
    fn top_level_folder_at_all() {
        let lib = LibraryId::new();
        assert_eq!(
            section_key(&Scope::All, lib, "Minis/Dragons/Red.stl"),
            SectionKey {
                library_id: lib,
                path: "Minis".into(),
                loose: false
            }
        );
    }

    #[test]
    fn root_files_and_folder_models_are_loose() {
        let lib = LibraryId::new();
        let loose = SectionKey {
            library_id: lib,
            path: String::new(),
            loose: true,
        };
        assert_eq!(section_key(&Scope::All, lib, "Vase.stl"), loose);
        assert_eq!(section_key(&Scope::All, lib, "Dragon"), loose);
        assert_eq!(section_key(&Scope::Library(lib), lib, "Vase.stl"), loose);
    }

    #[test]
    fn folder_scope_sections_below_it() {
        let lib = LibraryId::new();
        let scope = Scope::Folder(lib, "Minis".into());
        assert_eq!(scope_root(&scope), "Minis");
        assert_eq!(scope_root(&Scope::All), "");
        assert_eq!(
            section_key(&scope, lib, "Minis/Dragons/Red.stl"),
            SectionKey {
                library_id: lib,
                path: "Minis/Dragons".into(),
                loose: false
            }
        );
        assert_eq!(
            section_key(&scope, lib, "Minis/Knight.stl"),
            SectionKey {
                library_id: lib,
                path: "Minis".into(),
                loose: true
            }
        );
    }
}
