-- Places (backup & sync places design §6): where backups and sync data go,
-- entered once. `target` is the address as JSON without secrets (those live
-- in the OS credential store under the place's id). A `library` place is a
-- library's own `.printdex` folder, for sync only.
CREATE TABLE places (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  kind TEXT NOT NULL,                      -- target | library
  target TEXT,
  library_id BLOB REFERENCES libraries(id) ON DELETE CASCADE,
  encrypted INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL
);

-- A backup target has the id of its place, so secrets filed for a target
-- from before places are found under the same name.
INSERT INTO places (id, kind, target, encrypted, created_at)
  SELECT id, 'target', settings, encrypted, created_at FROM backup_targets;

-- The place of a space. `folder` is where its files are inside the place
-- ('' for spaces from before places), and `active` is the Sync switch.
ALTER TABLE sync_spaces ADD COLUMN place_id INTEGER REFERENCES places(id) ON DELETE CASCADE;
ALTER TABLE sync_spaces ADD COLUMN folder TEXT NOT NULL DEFAULT '';
ALTER TABLE sync_spaces ADD COLUMN active INTEGER NOT NULL DEFAULT 1;

INSERT INTO places (id, kind, target, library_id, encrypted, created_at)
  SELECT s.id + (SELECT COALESCE(MAX(id), 0) FROM backup_targets),
         s.kind, s.target, s.library_id, s.encrypted, s.created_at
  FROM sync_spaces s;
UPDATE sync_spaces SET place_id = id + (SELECT COALESCE(MAX(id), 0) FROM backup_targets);
