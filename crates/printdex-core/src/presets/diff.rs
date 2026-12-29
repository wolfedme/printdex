//! What changed between two versions of a preset.

/// One top-level key that differs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub key: String,
    /// `None` when the key was added.
    pub old: Option<String>,
    /// `None` when the key was removed.
    pub new: Option<String>,
}

/// The keys that differ between `old` and `new` (preset JSON objects),
/// sorted by key, at most `cap` of them, and how many differ in all.
/// Values show as text: strings bare, arrays joined with ", ", the rest as
/// compact JSON. Unreadable input counts as an empty object.
pub fn change_list(old: &[u8], new: &[u8], cap: usize) -> (Vec<Change>, usize) {
    use std::collections::BTreeSet;

    use serde_json::{Map, Value};

    fn object(bytes: &[u8]) -> Map<String, Value> {
        match serde_json::from_slice(bytes) {
            Ok(Value::Object(map)) => map,
            _ => Map::new(),
        }
    }
    fn text(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Array(items) => items.iter().map(text).collect::<Vec<_>>().join(", "),
            other => other.to_string(),
        }
    }
    let (old, new) = (object(old), object(new));
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut changes = Vec::new();
    let mut total = 0;
    for key in keys {
        let (a, b) = (old.get(key), new.get(key));
        if a == b {
            continue;
        }
        total += 1;
        if changes.len() < cap {
            changes.push(Change {
                key: key.clone(),
                old: a.map(text),
                new: b.map(text),
            });
        }
    }
    (changes, total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn change_list_reports_changed_added_removed_and_caps() {
        let old = br#"{"a":"1","b":["0.2"],"c":"x"}"#;
        let new = br#"{"a":"2","b":["0.2"],"d":["y","z"]}"#;
        let (changes, total) = change_list(old, new, 20);
        assert_eq!(total, 3);
        assert_eq!(
            changes,
            vec![
                Change {
                    key: "a".into(),
                    old: Some("1".into()),
                    new: Some("2".into())
                },
                Change {
                    key: "c".into(),
                    old: Some("x".into()),
                    new: None
                },
                Change {
                    key: "d".into(),
                    old: None,
                    new: Some("y, z".into())
                },
            ]
        );
        let (changes, total) = change_list(old, new, 1);
        assert_eq!((changes.len(), total), (1, 3));
    }

    #[test]
    fn first_version_lists_every_key() {
        let (changes, total) = change_list(b"", br#"{"n":1}"#, 20);
        assert_eq!(total, 1);
        assert_eq!(changes[0].new.as_deref(), Some("1"));
    }
}
