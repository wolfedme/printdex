//! Preset file contents, stored once per distinct content as
//! `<data>/presets/blobs/<xxh3-128 hex>`.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

/// The folder in the data folder that holds preset history.
pub const PRESETS_DIR: &str = "presets";
const BLOBS: &str = "blobs";

/// The content hash a blob is stored under.
pub fn hash(bytes: &[u8]) -> String {
    format!("{:032x}", xxhash_rust::xxh3::xxh3_128(bytes))
}

/// Content-addressed preset file contents.
#[derive(Clone, Debug)]
pub struct BlobStore {
    dir: PathBuf,
}

impl BlobStore {
    /// The store in `data_dir`.
    pub fn new(data_dir: &Path) -> BlobStore {
        BlobStore {
            dir: data_dir.join(PRESETS_DIR).join(BLOBS),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, hash: &str) -> PathBuf {
        self.dir.join(hash)
    }

    /// Stores `bytes` (once) and returns their hash.
    pub fn put(&self, bytes: &[u8]) -> io::Result<String> {
        let h = hash(bytes);
        let path = self.path(&h);
        if path.is_file() {
            return Ok(h);
        }
        std::fs::create_dir_all(&self.dir)?;
        let tmp = self.dir.join(format!(".{h}.tmp"));
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)?;
        Ok(h)
    }

    pub fn get(&self, hash: &str) -> io::Result<Vec<u8>> {
        if hash.len() != 32 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "bad blob hash"));
        }
        std::fs::read(self.path(hash))
    }

    /// Removes blobs not in `keep` (and leftover temp files). Returns how
    /// many were removed.
    pub fn gc(&self, keep: &HashSet<String>) -> io::Result<usize> {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };
        let mut removed = 0;
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !keep.contains(&name) {
                // Safe because blobs no version points to are unreachable history.
                std::fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Total bytes stored.
    pub fn size(&self) -> u64 {
        std::fs::read_dir(&self.dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok()?.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn put_get_gc() {
        let dir = tempfile::tempdir().unwrap();
        let store = BlobStore::new(dir.path());
        let a = store.put(b"a").unwrap();
        assert_eq!(store.put(b"a").unwrap(), a);
        let b = store.put(b"b").unwrap();
        assert_eq!(store.get(&a).unwrap(), b"a");
        assert!(store.get("../x").is_err());
        assert_eq!(store.gc(&HashSet::from([a.clone()])).unwrap(), 1);
        assert!(store.get(&b).is_err());
        assert_eq!(store.size(), 1);
    }
}
