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

-- Version of the grouping and file-kind rules a library's models were last
-- written with (`grouping::RULES_VERSION`). An unchanged full rescan skips
-- regrouping only while it matches, so new rules regroup once.
ALTER TABLE libraries ADD COLUMN scan_rules INTEGER NOT NULL DEFAULT 0;
