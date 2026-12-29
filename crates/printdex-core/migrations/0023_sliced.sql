ALTER TABLE assets ADD COLUMN kind TEXT NOT NULL DEFAULT 'file';
CREATE TABLE sliced_cache (library_id BLOB NOT NULL REFERENCES libraries(id) ON DELETE CASCADE,
  rel_path TEXT NOT NULL, size INTEGER NOT NULL, mtime_ns INTEGER NOT NULL,
  read_at INTEGER NOT NULL, settings TEXT NOT NULL, PRIMARY KEY (library_id, rel_path));
ALTER TABLE attempts ADD COLUMN sliced_from TEXT; -- JSON SlicedRef, NULL = none
ALTER TABLE libraries ADD COLUMN sliced_merge_done INTEGER NOT NULL DEFAULT 0;
-- 1 = the one-time sliced merge folded this id's model into its alias's winner.
ALTER TABLE sync_models ADD COLUMN merged INTEGER NOT NULL DEFAULT 0;
