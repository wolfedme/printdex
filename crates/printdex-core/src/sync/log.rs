//! Change records, the hybrid logical clock that orders them, and the
//! batch files they travel in (design §6).
//!
//! A batch file is `PDXS`, a version byte, a flags byte (bit 0: sealed),
//! then zstd-compressed JSON lines: a header, one record per line and a
//! trailer with the record count. A file without its trailer was cut
//! short and is never applied.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::crypto::{self, SpaceKey};
use crate::error::SyncError;

/// Format of batches, snapshots and `space.toml` this build writes.
pub const FORMAT: u32 = 1;
const MAGIC: &[u8; 4] = b"PDXS";
const FLAG_SEALED: u8 = 1;

/// When a change was made, totally ordered across installs: wall clock,
/// then a counter for changes in the same millisecond, then the install.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stamp {
    #[serde(rename = "w")]
    pub wall_ms: i64,
    #[serde(rename = "c")]
    pub counter: u32,
    #[serde(rename = "i")]
    pub install: Uuid,
}

/// How far ahead of this install's clock another install's stamps may be.
pub const MAX_CLOCK_LEAD_MS: i64 = 24 * 60 * 60 * 1000;

impl Stamp {
    /// This stamp, its wall time held to at most `limit_ms`.
    #[must_use]
    pub fn clamped(self, limit_ms: i64) -> Stamp {
        if self.wall_ms > limit_ms {
            Stamp {
                wall_ms: limit_ms,
                counter: 0,
                ..self
            }
        } else {
            self
        }
    }
}

/// A hybrid logical clock: never goes back, even when the wall clock does,
/// and moves past every stamp it has seen.
#[derive(Clone, Debug)]
pub struct Hlc {
    last: Stamp,
}

impl Hlc {
    pub fn new(install: Uuid, last: Option<Stamp>) -> Hlc {
        Hlc {
            last: Stamp {
                install,
                ..last.unwrap_or(Stamp {
                    wall_ms: 0,
                    counter: 0,
                    install,
                })
            },
        }
    }

    /// A stamp for a change made now.
    pub fn tick(&mut self, now_ms: i64) -> Stamp {
        if now_ms > self.last.wall_ms {
            self.last.wall_ms = now_ms;
            self.last.counter = 0;
        } else {
            self.last.counter = self.last.counter.saturating_add(1);
        }
        self.last
    }

    /// Moves the clock past a stamp from another install.
    pub fn observe(&mut self, remote: Stamp) {
        if (remote.wall_ms, remote.counter) > (self.last.wall_ms, self.last.counter) {
            self.last.wall_ms = remote.wall_ms;
            self.last.counter = remote.counter;
        }
    }

    /// The last stamp handed out or observed (saved between sessions).
    pub fn last(&self) -> Stamp {
        self.last
    }
}

/// Fields of a model's own data.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelField {
    Notes,
    Source,
    Number,
    /// Starred: `true` or `false`.
    Favourite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionField {
    Name,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipeField {
    Settings,
    Required,
    Notes,
    Parts,
    FromAttempt,
    /// The drawer filament it is printed with.
    Filament,
    /// `true` when the model has no recipe.
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptField {
    PrintedAt,
    Result,
    Settings,
    DurationMin,
    Notes,
    Parts,
    Deleted,
    /// The sliced file the settings came from (`SlicedRef`, or null).
    SlicedFrom,
}

/// Fields of a model's print queue entry (one per model).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueField {
    Wanted,
    /// The global sort key; ties by model.
    Position,
    Parts,
    Note,
    AddedAt,
    /// `null` while active.
    DoneAt,
    /// `true` when the model isn't queued.
    Deleted,
}

/// Fields of a drawer filament.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilamentField {
    Brand,
    Name,
    Material,
    Color,
    DiameterMm,
    NetG,
    TareG,
    Notes,
    /// `{"kind", "value"}` or `null`.
    Rule,
    Archived,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpoolField {
    Filament,
    Number,
    NetG,
    TareG,
    Location,
    AddedAt,
    Opened,
    LastDried,
    UsedUpAt,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpoolEventField {
    Spool,
    At,
    Kind,
    Grams,
    Attempt,
    Note,
    Deleted,
}

/// Which printer-maintenance row a [`Key::Device`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind {
    Printer,
    Job,
    Done,
    Reading,
}

/// What a record changes. Model keys carry the library's and the model's
/// sync ids.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    /// Where the model is and what it holds: `{"path", "fps"}`.
    Identity {
        lib: Uuid,
        model: Uuid,
    },
    Model {
        lib: Uuid,
        model: Uuid,
        field: ModelField,
    },
    /// Value: the tag as typed, or `null` once removed.
    Tag {
        lib: Uuid,
        model: Uuid,
        tag: String,
    },
    /// A collection (all libraries share them).
    Collection {
        id: Uuid,
        field: CollectionField,
    },
    /// Value: `true`, or `null` once removed.
    Member {
        id: Uuid,
        lib: Uuid,
        model: Uuid,
    },
    Recipe {
        lib: Uuid,
        model: Uuid,
        field: RecipeField,
    },
    Attempt {
        lib: Uuid,
        model: Uuid,
        attempt: Uuid,
        field: AttemptField,
    },
    /// Value: `{"hash", "ext", "name"}`, or `null` once removed.
    Photo {
        lib: Uuid,
        model: Uuid,
        attempt: Uuid,
        photo: Uuid,
    },
    /// The model's print queue entry.
    Queue {
        lib: Uuid,
        model: Uuid,
        field: QueueField,
    },
    /// An attempt that took one off the model's entry. Value: `true`, or
    /// `null` once it no longer counts.
    QueueCount {
        lib: Uuid,
        model: Uuid,
        attempt: Uuid,
    },
    /// The filament drawer (install-wide, in every space).
    Filament {
        id: Uuid,
        field: FilamentField,
    },
    Spool {
        id: Uuid,
        field: SpoolField,
    },
    SpoolEvent {
        id: Uuid,
        field: SpoolEventField,
    },
    /// A printer, maintenance job, done record or counter reading
    /// (install-wide, in every space). Value: the whole row, or `null`
    /// once deleted; the last writer wins per row.
    Device {
        kind: DeviceKind,
        id: Uuid,
    },
}

impl Key {
    /// The canonical text stored in `sync_fields.key`.
    #[expect(
        clippy::expect_used,
        reason = "plain structs with String keys always serialize"
    )]
    pub fn text(&self) -> String {
        serde_json::to_string(self).expect("keys serialize")
    }

    pub fn parse(text: &str) -> Option<Key> {
        serde_json::from_str(text).ok()
    }

    /// The model the key belongs to, if any.
    pub fn model(&self) -> Option<(Uuid, Uuid)> {
        match *self {
            Key::Identity { lib, model }
            | Key::Model { lib, model, .. }
            | Key::Tag { lib, model, .. }
            | Key::Member { lib, model, .. }
            | Key::Recipe { lib, model, .. }
            | Key::Attempt { lib, model, .. }
            | Key::Photo { lib, model, .. }
            | Key::Queue { lib, model, .. }
            | Key::QueueCount { lib, model, .. } => Some((lib, model)),
            Key::Collection { .. }
            | Key::Filament { .. }
            | Key::Spool { .. }
            | Key::SpoolEvent { .. }
            | Key::Device { .. } => None,
        }
    }

    /// The same key for another model sync id (after two ids merged).
    pub fn with_model(&self, to: Uuid) -> Key {
        let mut k = self.clone();
        match &mut k {
            Key::Identity { model, .. }
            | Key::Model { model, .. }
            | Key::Tag { model, .. }
            | Key::Member { model, .. }
            | Key::Recipe { model, .. }
            | Key::Attempt { model, .. }
            | Key::Photo { model, .. }
            | Key::Queue { model, .. }
            | Key::QueueCount { model, .. } => *model = to,
            Key::Collection { .. }
            | Key::Filament { .. }
            | Key::Spool { .. }
            | Key::SpoolEvent { .. }
            | Key::Device { .. } => {}
        }
        k
    }

    /// Text that two machines may have edited at once; the losing side is
    /// kept as "Edited elsewhere".
    pub fn is_text(&self) -> bool {
        matches!(
            self,
            Key::Model {
                field: ModelField::Notes,
                ..
            } | Key::Recipe {
                field: RecipeField::Notes,
                ..
            } | Key::Attempt {
                field: AttemptField::Notes,
                ..
            }
        )
    }

    /// A printer-maintenance row.
    pub fn is_device(&self) -> bool {
        matches!(self, Key::Device { .. })
    }

    /// Part of the filament drawer.
    pub fn is_drawer(&self) -> bool {
        matches!(
            self,
            Key::Filament { .. } | Key::Spool { .. } | Key::SpoolEvent { .. }
        )
    }
}

/// One field-level change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Record {
    #[serde(rename = "s")]
    pub stamp: Stamp,
    #[serde(rename = "k")]
    pub key: Key,
    #[serde(rename = "v")]
    pub value: serde_json::Value,
}

/// A numbered file of records from one install.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Batch {
    pub format: u32,
    pub install: Uuid,
    pub seq: u64,
    /// For each other install, the highest batch seq the writer had applied
    /// when it wrote this one.
    #[serde(default)]
    pub observed: BTreeMap<Uuid, u64>,
    #[serde(skip)]
    pub records: Vec<Record>,
}

#[derive(Serialize, Deserialize)]
struct Trailer {
    end: usize,
}

/// Writes a batch (or snapshot) file.
pub fn encode(batch: &Batch, key: Option<&SpaceKey>) -> Result<Vec<u8>, SyncError> {
    let mut lines = Vec::new();
    let mut push = |v: &dyn erased::Line| {
        lines.extend_from_slice(&v.json());
        lines.push(b'\n');
    };
    push(batch);
    for r in &batch.records {
        push(r);
    }
    push(&Trailer {
        end: batch.records.len(),
    });
    let packed = zstd::bulk::compress(&lines, 3)
        .map_err(|e| SyncError::Storage(format!("compressing a sync file failed: {e}")))?;
    let mut out = Vec::with_capacity(packed.len() + 48);
    out.extend_from_slice(MAGIC);
    out.push(u8::try_from(FORMAT).unwrap_or(u8::MAX));
    match key {
        Some(k) => {
            out.push(FLAG_SEALED);
            out.extend_from_slice(&crypto::seal(k, &packed)?);
        }
        None => {
            out.push(0);
            out.extend_from_slice(&packed);
        }
    }
    Ok(out)
}

mod erased {
    pub trait Line {
        fn json(&self) -> Vec<u8>;
    }
    impl<T: serde::Serialize> Line for T {
        #[expect(
            clippy::expect_used,
            reason = "plain structs with String keys always serialize"
        )]
        fn json(&self) -> Vec<u8> {
            serde_json::to_vec(self).expect("sync lines serialize")
        }
    }
}

/// Largest decompressed batch accepted (a snapshot of a very large library
/// stays far below).
const MAX_PLAIN: usize = 512 * 1024 * 1024;

/// Reads a batch (or snapshot) file.
pub fn decode(bytes: &[u8], key: Option<&SpaceKey>) -> Result<Batch, SyncError> {
    let Some((head, body)) = bytes.split_at_checked(6) else {
        return Err(SyncError::Truncated);
    };
    let [m0, m1, m2, m3, version, flags] = *head else {
        return Err(SyncError::Truncated);
    };
    if [m0, m1, m2, m3] != *MAGIC {
        return Err(SyncError::Corrupt);
    }
    let version = u32::from(version);
    if version > FORMAT {
        return Err(SyncError::NewerFormat(version));
    }
    let packed = if flags & FLAG_SEALED != 0 {
        let k = key.ok_or(SyncError::PassphraseNeeded)?;
        crypto::open(k, body)?
    } else {
        body.to_vec()
    };
    let plain = decompress(&packed)?;
    let mut lines = plain.split(|b| *b == b'\n').filter(|l| !l.is_empty());
    let mut batch: Batch = lines
        .next()
        .and_then(|l| serde_json::from_slice(l).ok())
        .ok_or(SyncError::Truncated)?;
    if batch.format > FORMAT {
        return Err(SyncError::NewerFormat(batch.format));
    }
    let mut ended = None;
    for line in lines {
        if ended.is_some() {
            return Err(SyncError::Corrupt);
        }
        if let Ok(r) = serde_json::from_slice::<Record>(line) {
            batch.records.push(r);
        } else if let Ok(t) = serde_json::from_slice::<Trailer>(line) {
            ended = Some(t.end);
        } else {
            // A record this build doesn't know (newer key kinds) is skipped.
            tracing::debug!("skipping an unknown sync record");
        }
    }
    match ended {
        None => Err(SyncError::Truncated),
        Some(_) => Ok(batch),
    }
}

fn decompress(packed: &[u8]) -> Result<Vec<u8>, SyncError> {
    use std::io::Read;
    let mut out = Vec::new();
    let dec = zstd::stream::read::Decoder::new(packed).map_err(|_| SyncError::Truncated)?;
    dec.take(MAX_PLAIN as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|_| SyncError::Truncated)?;
    if out.len() > MAX_PLAIN {
        return Err(SyncError::Corrupt);
    }
    Ok(out)
}

/// `installs/<install>/log/<seq>.chg`
pub fn batch_path(install: Uuid, seq: u64) -> String {
    format!("installs/{}/log/{seq:020}.chg", install.hyphenated())
}

/// `installs/<install>/snap/<seq>.snap`
pub fn snap_path(install: Uuid, seq: u64) -> String {
    format!("installs/{}/snap/{seq:020}.snap", install.hyphenated())
}

/// `installs/<install>/device.toml`
pub fn device_path(install: Uuid) -> String {
    format!("installs/{}/device.toml", install.hyphenated())
}

pub fn log_dir(install: Uuid) -> String {
    format!("installs/{}/log", install.hyphenated())
}

pub fn snap_dir(install: Uuid) -> String {
    format!("installs/{}/snap", install.hyphenated())
}

/// `photos/<hash>.<ext>`
pub fn photo_path(hash: &str, ext: &str) -> String {
    format!("photos/{hash}.{ext}")
}

/// The seq in a batch or snapshot file name (`<20 digits>.<ext>`); `None`
/// for anything else, such as a temporary file.
pub fn parse_seq(name: &str, ext: &str) -> Option<u64> {
    let digits = name.strip_suffix(ext)?.strip_suffix('.')?;
    if digits.len() != 20 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync::crypto::{KdfParams, derive};

    fn me() -> Uuid {
        Uuid::from_u128(1)
    }

    #[test]
    fn far_future_stamps_are_held_to_the_limit() {
        let far = Stamp {
            wall_ms: 9_000_000,
            counter: 7,
            install: me(),
        };
        let held = far.clamped(1_000);
        assert_eq!((held.wall_ms, held.counter, held.install), (1_000, 0, me()));
        let near = Stamp {
            wall_ms: 900,
            ..far
        };
        assert_eq!(near.clamped(1_000), near);
        let mut hlc = Hlc::new(Uuid::from_u128(2), None);
        hlc.observe(far.clamped(1_000));
        assert_eq!(
            hlc.tick(500).wall_ms,
            1_000,
            "the clock only moved to the limit"
        );
    }

    fn sample() -> Batch {
        let mut hlc = Hlc::new(me(), None);
        let lib = Uuid::from_u128(10);
        let model = Uuid::from_u128(20);
        Batch {
            format: FORMAT,
            install: me(),
            seq: 3,
            observed: BTreeMap::from([(Uuid::from_u128(2), 7)]),
            records: vec![
                Record {
                    stamp: hlc.tick(1000),
                    key: Key::Model {
                        lib,
                        model,
                        field: ModelField::Notes,
                    },
                    value: serde_json::json!("Print slow."),
                },
                Record {
                    stamp: hlc.tick(1000),
                    key: Key::Tag {
                        lib,
                        model,
                        tag: "dragon".into(),
                    },
                    value: serde_json::Value::Null,
                },
            ],
        }
    }

    #[test]
    fn hlc_ticks_monotonic() {
        let mut h = Hlc::new(me(), None);
        let a = h.tick(1000);
        let b = h.tick(1000);
        let c = h.tick(1000);
        assert_eq!((a.wall_ms, a.counter), (1000, 0));
        assert_eq!((b.counter, c.counter), (1, 2));
        assert!(a < b && b < c);
    }

    #[test]
    fn hlc_never_goes_back() {
        let mut h = Hlc::new(me(), None);
        let a = h.tick(1000);
        let b = h.tick(500);
        assert_eq!(b.wall_ms, 1000);
        assert!(b > a);
    }

    #[test]
    fn hlc_observe_jumps_ahead() {
        let mut h = Hlc::new(me(), None);
        let remote = Stamp {
            wall_ms: 5000,
            counter: 7,
            install: Uuid::from_u128(9),
        };
        h.observe(remote);
        let next = h.tick(1000);
        assert!(next > remote);
        assert_eq!(next.install, me());
    }

    #[test]
    fn batch_roundtrip_plain() {
        let b = sample();
        assert_eq!(decode(&encode(&b, None).unwrap(), None).unwrap(), b);
    }

    #[test]
    fn batch_roundtrip_encrypted() {
        let k = derive(
            "pw",
            &KdfParams {
                log_n: 4,
                ..KdfParams::generate()
            },
        )
        .unwrap();
        let b = sample();
        let bytes = encode(&b, Some(&k)).unwrap();
        assert_eq!(decode(&bytes, Some(&k)).unwrap(), b);
        assert_eq!(decode(&bytes, None), Err(SyncError::PassphraseNeeded));
    }

    #[test]
    fn wrong_key_fails() {
        let p = KdfParams {
            log_n: 4,
            ..KdfParams::generate()
        };
        let k = derive("pw", &p).unwrap();
        let other = derive("nope", &p).unwrap();
        let bytes = encode(&sample(), Some(&k)).unwrap();
        assert_eq!(
            decode(&bytes, Some(&other)),
            Err(SyncError::WrongPassphrase)
        );
    }

    #[test]
    fn truncated_batch_rejected() {
        let bytes = encode(&sample(), None).unwrap();
        assert_eq!(
            decode(&bytes[..bytes.len() - 10], None),
            Err(SyncError::Truncated)
        );
        // A complete zstd frame without the trailer line.
        let b = sample();
        let mut lines = serde_json::to_vec(&b).unwrap();
        lines.push(b'\n');
        lines.extend(serde_json::to_vec(&b.records[0]).unwrap());
        let mut f = MAGIC.to_vec();
        f.extend([1, 0]);
        f.extend(zstd::bulk::compress(&lines, 3).unwrap());
        assert_eq!(decode(&f, None), Err(SyncError::Truncated));
        assert_eq!(decode(b"PD", None), Err(SyncError::Truncated));
        assert_eq!(decode(b"NOPE00000", None), Err(SyncError::Corrupt));
    }

    #[test]
    fn newer_format_rejected() {
        let mut b = sample();
        b.format = 2;
        assert_eq!(
            decode(&encode(&b, None).unwrap(), None),
            Err(SyncError::NewerFormat(2))
        );
        let mut bytes = encode(&sample(), None).unwrap();
        bytes[4] = 9;
        assert_eq!(decode(&bytes, None), Err(SyncError::NewerFormat(9)));
    }

    #[test]
    fn parse_seq_ignores_tmp() {
        assert_eq!(parse_seq("00000000000000000003.chg", "chg"), Some(3));
        assert_eq!(parse_seq(".00000000000000000003.chg.tmp-x", "chg"), None);
        assert_eq!(parse_seq("3.chg", "chg"), None);
        assert_eq!(parse_seq("00000000000000000003.snap", "chg"), None);
        let id = Uuid::from_u128(5);
        assert!(batch_path(id, 3).ends_with("/log/00000000000000000003.chg"));
    }

    #[test]
    fn key_text_roundtrip() {
        let k = Key::Attempt {
            lib: Uuid::from_u128(1),
            model: Uuid::from_u128(2),
            attempt: Uuid::from_u128(3),
            field: AttemptField::Notes,
        };
        assert_eq!(Key::parse(&k.text()), Some(k.clone()));
        assert!(k.is_text());
        assert_eq!(
            k.with_model(Uuid::from_u128(9)).model().unwrap().1,
            Uuid::from_u128(9)
        );
        for k in [
            Key::Queue {
                lib: Uuid::from_u128(1),
                model: Uuid::from_u128(2),
                field: QueueField::Position,
            },
            Key::QueueCount {
                lib: Uuid::from_u128(1),
                model: Uuid::from_u128(2),
                attempt: Uuid::from_u128(3),
            },
        ] {
            assert_eq!(Key::parse(&k.text()), Some(k.clone()));
            assert!(!k.is_text());
            assert_eq!(
                k.with_model(Uuid::from_u128(9)).model(),
                Some((Uuid::from_u128(1), Uuid::from_u128(9)))
            );
        }
    }
}
