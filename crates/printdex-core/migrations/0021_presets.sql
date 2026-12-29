-- Slicer preset history (slicer presets design §6, §7). Install-wide and
-- never synced. Ids are UUID BLOBs, times unix ms. File contents live in
-- `presets/blobs/<hash>` in the data folder.

-- A slicer config folder (holding `user/<account>/<kind>/`).
CREATE TABLE preset_roots (
  id BLOB PRIMARY KEY,
  slicer TEXT NOT NULL,                        -- bambu_studio | orca_slicer
  path TEXT NOT NULL UNIQUE,
  added_by TEXT NOT NULL CHECK (added_by IN ('detected', 'user')),
  enabled INTEGER NOT NULL DEFAULT 1,
  gone_since INTEGER                           -- set while its user/ folder is missing
);

-- One user preset file, by where it lives.
CREATE TABLE presets (
  id BLOB PRIMARY KEY,
  root_id BLOB NOT NULL REFERENCES preset_roots(id) ON DELETE CASCADE,
  account TEXT NOT NULL,
  kind TEXT NOT NULL,                          -- machine | filament | process
  rel_path TEXT NOT NULL,                      -- inside the kind folder, no extension
  name TEXT NOT NULL,
  inherits TEXT,
  first_seen INTEGER NOT NULL,
  last_seen INTEGER NOT NULL,
  deleted_at INTEGER,
  file_size INTEGER NOT NULL DEFAULT 0,
  file_mtime INTEGER NOT NULL DEFAULT 0,
  UNIQUE (root_id, account, kind, rel_path)
);

-- Each distinct content a preset had.
CREATE TABLE preset_versions (
  id BLOB PRIMARY KEY,
  preset_id BLOB NOT NULL REFERENCES presets(id) ON DELETE CASCADE,
  seen_at INTEGER NOT NULL,
  json_hash TEXT NOT NULL,
  info_hash TEXT,
  json_size INTEGER NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('capture', 'restore'))
);
CREATE INDEX preset_versions_preset ON preset_versions(preset_id, seen_at);

-- Something about presets the user should look at, open until restored or
-- dismissed.
CREATE TABLE preset_alerts (
  id BLOB PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('deleted', 'left_behind', 'root_gone')),
  root_id BLOB NOT NULL REFERENCES preset_roots(id) ON DELETE CASCADE,
  from_account TEXT,
  to_account TEXT,
  presets TEXT NOT NULL DEFAULT '[]',          -- JSON array of preset ids
  raised_at INTEGER NOT NULL,
  closed_at INTEGER
);
