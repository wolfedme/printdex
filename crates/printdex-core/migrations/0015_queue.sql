-- Print queue (print queue design). Install-wide, not per library. One
-- entry per model; ids are UUID BLOBs, times unix ms.
CREATE TABLE queue_entries (
  model_id BLOB PRIMARY KEY REFERENCES models(id) ON DELETE CASCADE,
  wanted INTEGER NOT NULL,
  position REAL NOT NULL,                      -- global sort key, lowest is next up
  parts TEXT NOT NULL DEFAULT '[]',            -- JSON file names; '[]' = whole model
  note TEXT NOT NULL DEFAULT '',
  added_at INTEGER NOT NULL,
  done_at INTEGER,
  updated_at INTEGER NOT NULL
);

CREATE INDEX queue_entries_order ON queue_entries(done_at, position);

-- Attempts that took one off an entry.
CREATE TABLE queue_counted (
  model_id BLOB NOT NULL REFERENCES queue_entries(model_id) ON DELETE CASCADE,
  attempt_id BLOB NOT NULL REFERENCES attempts(id) ON DELETE CASCADE,
  PRIMARY KEY (model_id, attempt_id)
);

ALTER TABLE models ADD COLUMN favourite INTEGER NOT NULL DEFAULT 0;
