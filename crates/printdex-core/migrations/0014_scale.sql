-- Speed at scale (hardening pass 5).

-- The blank search (and a broad prefix listed by name) orders present
-- models by name; without this it sorted every row on each keystroke.
CREATE INDEX models_name_nocase ON models(name COLLATE NOCASE, rel_path) WHERE missing_since IS NULL;
