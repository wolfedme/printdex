-- Printer maintenance (printer maintenance design §5, §10). Install-wide,
-- not per library. Ids are UUID BLOBs, times unix ms.

-- A printer you own. Logged prints belong to it when their printer text
-- matches `name` (trimmed, ignoring case); there is no attempt column.
CREATE TABLE printers (
  id BLOB PRIMARY KEY,
  name TEXT NOT NULL,
  model TEXT,                                  -- preset key, NULL for none
  notes TEXT NOT NULL DEFAULT '',
  added_at INTEGER NOT NULL,
  preset_revision INTEGER,                     -- preset revision its jobs came from
  archived INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

-- A job on one printer, copied from a preset or typed by the user.
-- Due when any interval set is reached since it was last done (or since
-- `since` when never done). `as_needed` jobs have no schedule.
CREATE TABLE maintenance_jobs (
  id BLOB PRIMARY KEY,
  printer_id BLOB NOT NULL REFERENCES printers(id) ON DELETE CASCADE,
  title TEXT NOT NULL,
  how_to TEXT NOT NULL DEFAULT '',
  source_url TEXT,
  every_hours INTEGER,
  every_days INTEGER,
  every_grams INTEGER,
  as_needed INTEGER NOT NULL DEFAULT 0,
  position INTEGER NOT NULL DEFAULT 0,
  preset_job TEXT,                             -- the preset job it came from
  since INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX maintenance_jobs_printer ON maintenance_jobs(printer_id, position);

-- Each time a job was done.
CREATE TABLE maintenance_done (
  id BLOB PRIMARY KEY,
  job_id BLOB NOT NULL REFERENCES maintenance_jobs(id) ON DELETE CASCADE,
  at INTEGER NOT NULL,
  note TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX maintenance_done_job ON maintenance_done(job_id, at);

-- The printer's own print-hour counter, read by hand. Usage after a
-- reading counts from it.
CREATE TABLE printer_readings (
  id BLOB PRIMARY KEY,
  printer_id BLOB NOT NULL REFERENCES printers(id) ON DELETE CASCADE,
  at INTEGER NOT NULL,
  minutes INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE INDEX printer_readings_printer ON printer_readings(printer_id, at);

-- Which due period of a job this install already announced (local, not
-- synced): the start of the period (last done, or the job's `since`).
CREATE TABLE maintenance_notified (
  job_id BLOB PRIMARY KEY,
  period_start INTEGER NOT NULL
);

-- Rows deleted on this install, so sync publishes the deletion.
CREATE TABLE printer_tombstones (id BLOB PRIMARY KEY, at INTEGER NOT NULL);
CREATE TRIGGER printers_ad AFTER DELETE ON printers BEGIN
  INSERT OR REPLACE INTO printer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER maintenance_jobs_ad AFTER DELETE ON maintenance_jobs BEGIN
  INSERT OR REPLACE INTO printer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
  DELETE FROM maintenance_notified WHERE job_id = old.id;
END;
CREATE TRIGGER maintenance_done_ad AFTER DELETE ON maintenance_done BEGIN
  INSERT OR REPLACE INTO printer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER printer_readings_ad AFTER DELETE ON printer_readings BEGIN
  INSERT OR REPLACE INTO printer_tombstones (id, at) VALUES (old.id, CAST(unixepoch('subsec') * 1000 AS INTEGER));
END;
CREATE TRIGGER printers_ai AFTER INSERT ON printers BEGIN
  DELETE FROM printer_tombstones WHERE id = new.id;
END;
CREATE TRIGGER maintenance_jobs_ai AFTER INSERT ON maintenance_jobs BEGIN
  DELETE FROM printer_tombstones WHERE id = new.id;
END;
CREATE TRIGGER maintenance_done_ai AFTER INSERT ON maintenance_done BEGIN
  DELETE FROM printer_tombstones WHERE id = new.id;
END;
CREATE TRIGGER printer_readings_ai AFTER INSERT ON printer_readings BEGIN
  DELETE FROM printer_tombstones WHERE id = new.id;
END;
