-- Fit size: a part's per-object sorted size (largest first), what the
-- "Fits my printer" rule compares to a printer's sorted build volume.
ALTER TABLE parts ADD COLUMN fit_a REAL;
ALTER TABLE parts ADD COLUMN fit_b REAL;
ALTER TABLE parts ADD COLUMN fit_c REAL;
-- Fingerprint hash of the file whose measuring failed; NULL = none.
ALTER TABLE parts ADD COLUMN measure_failed_fp INTEGER;
ALTER TABLE printers ADD COLUMN build_x INTEGER;
ALTER TABLE printers ADD COLUMN build_y INTEGER;
ALTER TABLE printers ADD COLUMN build_z INTEGER;
-- Non-3MF parts are one object, so their bounds sorted descending are
-- their fit size. 3MF parts stay NULL until measured (objects differ).
UPDATE parts SET
  fit_a = max(dim_x, dim_y, dim_z),
  fit_b = dim_x + dim_y + dim_z - max(dim_x, dim_y, dim_z) - min(dim_x, dim_y, dim_z),
  fit_c = min(dim_x, dim_y, dim_z)
WHERE format <> '3mf' AND dim_x IS NOT NULL AND dim_y IS NOT NULL AND dim_z IS NOT NULL;
-- Feeds the idle measuring lane with parts that have no fit size yet.
CREATE INDEX parts_unfit ON parts(fit_a) WHERE fit_a IS NULL AND missing_since IS NULL;
-- Lets the "Fits on" filter answer from the index, without reading parts.
CREATE INDEX parts_fit ON parts(model_id, fit_a, fit_b, fit_c, measured_fp, fp_hash)
  WHERE missing_since IS NULL AND fit_a IS NOT NULL;
