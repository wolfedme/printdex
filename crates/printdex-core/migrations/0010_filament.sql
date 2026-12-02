-- Filament drawer (filament spools design §5, §10). Install-wide, not per
-- library. Ids are UUID BLOBs, times unix ms, weights whole grams.

-- A product you can buy again.
CREATE TABLE filaments (
  id BLOB PRIMARY KEY,
  brand TEXT NOT NULL DEFAULT '',
  name TEXT NOT NULL DEFAULT '',
  material TEXT NOT NULL,
  color TEXT,                                  -- '#rrggbb' or NULL
  diameter_mm REAL NOT NULL DEFAULT 1.75,
  net_g INTEGER NOT NULL DEFAULT 1000,
  tare_g INTEGER,
  notes TEXT NOT NULL DEFAULT '',
  rule_kind TEXT,                              -- grams | spares | NULL (no warning)
  rule_value INTEGER,
  archived INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

-- One physical spool. `number` (#12) is handed out in order, never reused.
CREATE TABLE spools (
  id BLOB PRIMARY KEY,
  filament_id BLOB NOT NULL REFERENCES filaments(id) ON DELETE CASCADE,
  number INTEGER NOT NULL UNIQUE,
  net_g INTEGER NOT NULL,
  tare_g INTEGER,
  location TEXT NOT NULL DEFAULT '',
  added_at INTEGER NOT NULL,
  opened INTEGER NOT NULL DEFAULT 0,
  last_dried INTEGER,
  used_up_at INTEGER,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX spools_filament ON spools(filament_id);

-- What happened to a spool. kind: weigh_in (grams = remaining), used
-- (grams used by attempt_id), adjust (grams used, negative gives back),
-- dried. Remaining is derived from these, never stored.
CREATE TABLE spool_events (
  id BLOB PRIMARY KEY,
  spool_id BLOB NOT NULL REFERENCES spools(id) ON DELETE CASCADE,
  at INTEGER NOT NULL,
  kind TEXT NOT NULL,
  grams INTEGER NOT NULL DEFAULT 0,
  attempt_id BLOB REFERENCES attempts(id) ON DELETE CASCADE,
  note TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX spool_events_spool ON spool_events(spool_id, at);
CREATE UNIQUE INDEX spool_events_use ON spool_events(attempt_id, spool_id)
  WHERE attempt_id IS NOT NULL;

-- Next spool number; keeps counting when spools are deleted.
INSERT INTO meta (key, value) VALUES ('next_spool_number', '1');

-- A recipe may name the filament it is printed with.
ALTER TABLE recipes ADD COLUMN filament_id BLOB REFERENCES filaments(id) ON DELETE SET NULL;

-- Drawer rows deleted on this install, so sync publishes the deletion
-- (and never mistakes a row it hasn't applied yet for a deleted one).
CREATE TABLE drawer_tombstones (id BLOB PRIMARY KEY, at INTEGER NOT NULL);
CREATE TRIGGER filaments_ad AFTER DELETE ON filaments BEGIN
  INSERT OR REPLACE INTO drawer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER spools_ad AFTER DELETE ON spools BEGIN
  INSERT OR REPLACE INTO drawer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER spool_events_ad AFTER DELETE ON spool_events BEGIN
  INSERT OR REPLACE INTO drawer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER filaments_ai AFTER INSERT ON filaments BEGIN
  DELETE FROM drawer_tombstones WHERE id = new.id;
END;
CREATE TRIGGER spools_ai AFTER INSERT ON spools BEGIN
  DELETE FROM drawer_tombstones WHERE id = new.id;
END;
CREATE TRIGGER spool_events_ai AFTER INSERT ON spool_events BEGIN
  DELETE FROM drawer_tombstones WHERE id = new.id;
END;
