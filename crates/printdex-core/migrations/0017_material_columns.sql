-- Material filter chips at scale (#222). A chip read the recipe, the
-- latest print and every part per model through subqueries: a rare
-- material at 250k models took 840 ms. Both answers now live on the model
-- row, kept by triggers like 0014's part counts, so a chip is one pass
-- over `models` with no lookups.

-- own_material: the recipe's material, else the latest print's that names
-- one (what `material_sql` computed per row).
ALTER TABLE models ADD COLUMN own_material TEXT;
-- part_materials: the materials of present parts (3MF slicer setting,
-- else a word in the path) as bits: pla 1, petg 2, abs 4, asa 8, tpu 16,
-- pa 32, pc 64, anything else 128 (the chip then checks the parts).
ALTER TABLE models ADD COLUMN part_materials INTEGER NOT NULL DEFAULT 0;

UPDATE models SET own_material = coalesce(
  (SELECT r.material FROM recipes r WHERE r.model_id = models.id),
  (SELECT a.material FROM attempts a WHERE a.model_id = models.id AND a.material IS NOT NULL
   ORDER BY a.printed_at DESC, a.id DESC LIMIT 1));

-- One lookup finds whether another present part of a model has a material.
CREATE INDEX parts_present_material
  ON parts(model_id, coalesce(file_material, nullif(path_material, '')))
  WHERE missing_since IS NULL;

UPDATE models SET part_materials = coalesce((
  SELECT sum(DISTINCT CASE coalesce(p.file_material, nullif(p.path_material, ''))
      WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
      WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END)
  FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL
    AND coalesce(p.file_material, nullif(p.path_material, '')) IS NOT NULL), 0);

-- Parts: O(1) per part, as 0014. A part arriving sets its bit; one leaving
-- clears it unless another present part of the model has that material.
CREATE TRIGGER parts_material_ai AFTER INSERT ON parts
  WHEN new.missing_since IS NULL
    AND coalesce(new.file_material, nullif(new.path_material, '')) IS NOT NULL BEGIN
  UPDATE models SET part_materials = part_materials |
    CASE coalesce(new.file_material, nullif(new.path_material, ''))
      WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
      WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END
  WHERE id = new.model_id; END;
CREATE TRIGGER parts_material_ad AFTER DELETE ON parts
  WHEN old.missing_since IS NULL
    AND coalesce(old.file_material, nullif(old.path_material, '')) IS NOT NULL BEGIN
  UPDATE models SET part_materials = part_materials & ~(
    CASE coalesce(old.file_material, nullif(old.path_material, ''))
      WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
      WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END)
    | CASE WHEN EXISTS (SELECT 1 FROM parts p WHERE p.model_id = old.model_id
          AND p.missing_since IS NULL
          AND coalesce(p.file_material, nullif(p.path_material, ''))
              = coalesce(old.file_material, nullif(old.path_material, '')))
      THEN CASE coalesce(old.file_material, nullif(old.path_material, ''))
        WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
        WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END
      ELSE 0 END
  WHERE id = old.model_id; END;
CREATE TRIGGER parts_material_leave
  AFTER UPDATE OF model_id, file_material, path_material, missing_since ON parts
  WHEN old.missing_since IS NULL
    AND coalesce(old.file_material, nullif(old.path_material, '')) IS NOT NULL
    AND (new.missing_since IS NOT NULL OR old.model_id IS NOT new.model_id
         OR coalesce(old.file_material, nullif(old.path_material, ''))
            IS NOT coalesce(new.file_material, nullif(new.path_material, ''))) BEGIN
  UPDATE models SET part_materials = part_materials & ~(
    CASE coalesce(old.file_material, nullif(old.path_material, ''))
      WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
      WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END)
    | CASE WHEN EXISTS (SELECT 1 FROM parts p WHERE p.model_id = old.model_id
          AND p.missing_since IS NULL
          AND coalesce(p.file_material, nullif(p.path_material, ''))
              = coalesce(old.file_material, nullif(old.path_material, '')))
      THEN CASE coalesce(old.file_material, nullif(old.path_material, ''))
        WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
        WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END
      ELSE 0 END
  WHERE id = old.model_id; END;
CREATE TRIGGER parts_material_arrive
  AFTER UPDATE OF model_id, file_material, path_material, missing_since ON parts
  WHEN new.missing_since IS NULL
    AND coalesce(new.file_material, nullif(new.path_material, '')) IS NOT NULL
    AND (old.missing_since IS NOT NULL OR old.model_id IS NOT new.model_id
         OR coalesce(old.file_material, nullif(old.path_material, ''))
            IS NOT coalesce(new.file_material, nullif(new.path_material, ''))) BEGIN
  UPDATE models SET part_materials = part_materials |
    CASE coalesce(new.file_material, nullif(new.path_material, ''))
      WHEN 'pla' THEN 1 WHEN 'petg' THEN 2 WHEN 'abs' THEN 4 WHEN 'asa' THEN 8
      WHEN 'tpu' THEN 16 WHEN 'pa' THEN 32 WHEN 'pc' THEN 64 ELSE 128 END
  WHERE id = new.model_id; END;

-- Recipes and prints: few rows per model, so the model's own material is
-- worked out again on each change.
CREATE TRIGGER recipes_material_ai AFTER INSERT ON recipes BEGIN
  UPDATE models SET own_material = coalesce(new.material,
    (SELECT a.material FROM attempts a WHERE a.model_id = new.model_id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
  WHERE id = new.model_id; END;
CREATE TRIGGER recipes_material_au AFTER UPDATE OF material, model_id ON recipes BEGIN
  UPDATE models SET own_material = coalesce(
    (SELECT r.material FROM recipes r WHERE r.model_id = models.id),
    (SELECT a.material FROM attempts a WHERE a.model_id = models.id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
  WHERE id IN (old.model_id, new.model_id); END;
CREATE TRIGGER recipes_material_ad AFTER DELETE ON recipes BEGIN
  UPDATE models SET own_material =
    (SELECT a.material FROM attempts a WHERE a.model_id = old.model_id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1)
  WHERE id = old.model_id; END;
CREATE TRIGGER attempts_material_ai AFTER INSERT ON attempts
  WHEN new.material IS NOT NULL BEGIN
  UPDATE models SET own_material = coalesce(
    (SELECT r.material FROM recipes r WHERE r.model_id = models.id),
    (SELECT a.material FROM attempts a WHERE a.model_id = models.id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
  WHERE id = new.model_id; END;
CREATE TRIGGER attempts_material_au AFTER UPDATE OF material, printed_at, model_id ON attempts BEGIN
  UPDATE models SET own_material = coalesce(
    (SELECT r.material FROM recipes r WHERE r.model_id = models.id),
    (SELECT a.material FROM attempts a WHERE a.model_id = models.id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
  WHERE id IN (old.model_id, new.model_id); END;
CREATE TRIGGER attempts_material_ad AFTER DELETE ON attempts
  WHEN old.material IS NOT NULL BEGIN
  UPDATE models SET own_material = coalesce(
    (SELECT r.material FROM recipes r WHERE r.model_id = models.id),
    (SELECT a.material FROM attempts a WHERE a.model_id = models.id AND a.material IS NOT NULL
     ORDER BY a.printed_at DESC, a.id DESC LIMIT 1))
  WHERE id = old.model_id; END;
