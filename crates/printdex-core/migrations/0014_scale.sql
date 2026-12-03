-- Speed at scale (hardening pass 5).

-- The blank search (and a broad prefix listed by name) orders present
-- models by name; without this it sorted every row on each keystroke.
CREATE INDEX models_name_nocase ON models(name COLLATE NOCASE, rel_path) WHERE missing_since IS NULL;

-- Prefix indexes for 1-3 character prefixes: without them FTS5 merged the
-- doclist of every term starting with "s" on each one-letter search
-- (~180 ms at 333k models; ~1.5 ms with them). Same columns, tokenizer and
-- triggers as 0003; the rows (tags, notes and recipe text kept by the
-- engine) are copied over.
CREATE TABLE models_fts_copy AS
  SELECT rowid AS fts_rowid, name, rel_path, tags, notes, recipe FROM models_fts;
DROP TRIGGER models_ai;
DROP TRIGGER models_ad;
DROP TRIGGER models_au;
DROP TABLE models_fts;
CREATE VIRTUAL TABLE models_fts USING fts5(
  name, rel_path, tags, notes, recipe,
  tokenize = "unicode61 remove_diacritics 2",
  prefix = '1 2 3');
INSERT INTO models_fts(rowid, name, rel_path, tags, notes, recipe)
  SELECT fts_rowid, name, rel_path, tags, notes, recipe FROM models_fts_copy;
DROP TABLE models_fts_copy;
CREATE TRIGGER models_ai AFTER INSERT ON models BEGIN
  INSERT INTO models_fts(rowid, name, rel_path, tags, notes, recipe)
  VALUES (new.rowid, new.name, new.rel_path, '', new.notes, ''); END;
CREATE TRIGGER models_ad AFTER DELETE ON models BEGIN
  DELETE FROM models_fts WHERE rowid = old.rowid; END;
CREATE TRIGGER models_au AFTER UPDATE OF name, rel_path ON models BEGIN
  UPDATE models_fts SET name = new.name, rel_path = new.rel_path WHERE rowid = new.rowid; END;

-- Parts whose path material was not looked at yet: rows from before 0009
-- and files Printdex moved (a scan sets it as it writes the row). Without
-- it every round of `fill_path_materials` scanned the whole table.
CREATE INDEX parts_path_material_null ON parts(id) WHERE path_material IS NULL;

-- Folders the last full scan walked: the monitor checks it against the
-- inotify watch limit before watching (one watch per folder).
ALTER TABLE libraries ADD COLUMN folder_count INTEGER;

-- Present parts and their formats (bits: stl 1, 3mf 2, obj 4) on the model
-- row: the format and multi-part filter chips read these instead of a
-- subquery on `parts` per model. Kept by the triggers below on every
-- write to `parts` (scan, file actions, restore), so no code path can
-- forget them.
ALTER TABLE models ADD COLUMN part_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE models ADD COLUMN formats INTEGER NOT NULL DEFAULT 0;
UPDATE models SET
  part_count = (SELECT count(*) FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  formats = (SELECT coalesce(max(p.format = 'stl'), 0) | coalesce(max(p.format = '3mf'), 0) * 2
                  | coalesce(max(p.format = 'obj'), 0) * 4
             FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL);
-- A present part added: count it (one row lookup; a first scan adds them
-- by the hundred thousand).
CREATE TRIGGER parts_counts_ai AFTER INSERT ON parts WHEN new.missing_since IS NULL BEGIN
  UPDATE models SET part_count = part_count + 1,
    formats = formats | CASE new.format WHEN 'stl' THEN 1 WHEN '3mf' THEN 2 WHEN 'obj' THEN 4 ELSE 0 END
  WHERE id = new.model_id; END;
-- Removed, or changed in a way that counts: recount the model(s) from
-- their parts. A rescan rewrites unchanged rows without firing this.
CREATE TRIGGER parts_counts_ad AFTER DELETE ON parts WHEN old.missing_since IS NULL BEGIN
  UPDATE models SET
    part_count = (SELECT count(*) FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
    formats = (SELECT coalesce(max(p.format = 'stl'), 0) | coalesce(max(p.format = '3mf'), 0) * 2
                    | coalesce(max(p.format = 'obj'), 0) * 4
               FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL)
  WHERE id = old.model_id; END;
CREATE TRIGGER parts_counts_au AFTER UPDATE OF model_id, format, missing_since ON parts
  WHEN old.model_id IS NOT new.model_id OR old.format IS NOT new.format
    OR (old.missing_since IS NULL) <> (new.missing_since IS NULL) BEGIN
  UPDATE models SET
    part_count = (SELECT count(*) FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
    formats = (SELECT coalesce(max(p.format = 'stl'), 0) | coalesce(max(p.format = '3mf'), 0) * 2
                    | coalesce(max(p.format = 'obj'), 0) * 4
               FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL)
  WHERE id IN (old.model_id, new.model_id); END;
