-- "Fits my printer" fast path at scale. The filter ran a subquery on
-- `parts` per model (grouped grid +0.2-0.3 s at 112k models). Now the model
-- row carries, per sorted position, the largest fit size among its present
-- parts, so "every part fits" is three comparisons. NULL = some present
-- part is not measured (no fit size, or measured for an older version of
-- its file) or the model has no present parts; the filter then falls back
-- to the per-part check.
ALTER TABLE models ADD COLUMN fit_max_a REAL;
ALTER TABLE models ADD COLUMN fit_max_b REAL;
ALTER TABLE models ADD COLUMN fit_max_c REAL;

UPDATE models SET
  fit_max_a = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_a) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_b = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_b) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_c = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_c) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL);

-- The parts that keep a model's maxima NULL, found in one lookup.
CREATE INDEX parts_fit_pending ON parts(model_id)
  WHERE missing_since IS NULL AND (fit_a IS NULL OR measured_fp IS NOT fp_hash);

-- Kept by triggers on every write to `parts`, like 0014 and 0017, and O(1)
-- per part where a 20k-part model changes in one pass: an unmeasured part
-- sets NULL, a measured one arriving merges into the maxima, a part leaving
-- works them out again only when it was the unmeasured one that held NULL
-- or may have been the maximum. A measurement works out the maxima again
-- when no other unmeasured part is left.
CREATE TRIGGER parts_fit_ai AFTER INSERT ON parts WHEN new.missing_since IS NULL AND (new.fit_a IS NULL OR new.measured_fp IS NOT new.fp_hash) BEGIN
  UPDATE models SET fit_max_a = NULL, fit_max_b = NULL, fit_max_c = NULL
  WHERE id = new.model_id AND fit_max_a IS NOT NULL; END;
CREATE TRIGGER parts_fit_ai_measured AFTER INSERT ON parts WHEN new.missing_since IS NULL AND NOT (new.fit_a IS NULL OR new.measured_fp IS NOT new.fp_hash) BEGIN
UPDATE models SET
  fit_max_a = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_a, new.fit_a) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_a END,
  fit_max_b = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_b, new.fit_b) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_b END,
  fit_max_c = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_c, new.fit_c) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_c END
  WHERE id = new.model_id;
END;
-- A part arriving (present again, or moved here).
CREATE TRIGGER parts_fit_arrive AFTER UPDATE OF missing_since, model_id ON parts
  WHEN new.missing_since IS NULL AND (old.missing_since IS NOT NULL OR old.model_id IS NOT new.model_id)
    AND NOT (new.fit_a IS NULL OR new.measured_fp IS NOT new.fp_hash) BEGIN
UPDATE models SET
  fit_max_a = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_a, new.fit_a) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_a END,
  fit_max_b = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_b, new.fit_b) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_b END,
  fit_max_c = CASE WHEN fit_max_a IS NOT NULL THEN max(fit_max_c, new.fit_c) WHEN EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash)) THEN NULL ELSE new.fit_c END
  WHERE id = new.model_id;
END;
CREATE TRIGGER parts_fit_arrive_pending AFTER UPDATE OF missing_since, model_id ON parts
  WHEN new.missing_since IS NULL AND (old.missing_since IS NOT NULL OR old.model_id IS NOT new.model_id)
    AND (new.fit_a IS NULL OR new.measured_fp IS NOT new.fp_hash) BEGIN
  UPDATE models SET fit_max_a = NULL, fit_max_b = NULL, fit_max_c = NULL
  WHERE id = new.model_id AND fit_max_a IS NOT NULL; END;
-- A measurement or a changed file on a part that stays present.
CREATE TRIGGER parts_fit_change
  AFTER UPDATE OF fit_a, fit_b, fit_c, measured_fp, fp_hash ON parts
  WHEN new.missing_since IS NULL AND old.missing_since IS NULL AND old.model_id IS new.model_id
    AND (old.fit_a IS NOT new.fit_a OR old.fit_b IS NOT new.fit_b OR old.fit_c IS NOT new.fit_c
         OR old.measured_fp IS NOT new.measured_fp OR old.fp_hash IS NOT new.fp_hash) BEGIN
UPDATE models SET
  fit_max_a = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_a) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_b = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_b) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_c = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_c) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL)
  WHERE id = new.model_id AND NOT EXISTS (SELECT 1 FROM parts q WHERE q.model_id = new.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash));
  UPDATE models SET fit_max_a = NULL, fit_max_b = NULL, fit_max_c = NULL
  WHERE id = new.model_id AND fit_max_a IS NOT NULL AND (new.fit_a IS NULL OR new.measured_fp IS NOT new.fp_hash);
END;
-- A part leaving (missing or moved away).
CREATE TRIGGER parts_fit_leave AFTER UPDATE OF missing_since, model_id ON parts
  WHEN old.missing_since IS NULL AND (new.missing_since IS NOT NULL OR old.model_id IS NOT new.model_id) BEGIN
UPDATE models SET
  fit_max_a = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_a) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_b = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_b) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_c = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_c) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL)
  WHERE id = old.model_id AND ((fit_max_a IS NOT NULL AND (old.fit_a >= fit_max_a OR old.fit_b >= fit_max_b OR old.fit_c >= fit_max_c)) OR (fit_max_a IS NULL AND (old.fit_a IS NULL OR old.measured_fp IS NOT old.fp_hash) AND NOT EXISTS (SELECT 1 FROM parts q WHERE q.model_id = old.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash))));
END;
CREATE TRIGGER parts_fit_ad AFTER DELETE ON parts WHEN old.missing_since IS NULL BEGIN
UPDATE models SET
  fit_max_a = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_a) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_b = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_b) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL),
  fit_max_c = (SELECT CASE WHEN count(*) = 0
      OR sum(p.fit_a IS NULL OR p.measured_fp IS NOT p.fp_hash) > 0 THEN NULL ELSE max(p.fit_c) END
    FROM parts p WHERE p.model_id = models.id AND p.missing_since IS NULL)
  WHERE id = old.model_id AND ((fit_max_a IS NOT NULL AND (old.fit_a >= fit_max_a OR old.fit_b >= fit_max_b OR old.fit_c >= fit_max_c)) OR (fit_max_a IS NULL AND (old.fit_a IS NULL OR old.measured_fp IS NOT old.fp_hash) AND NOT EXISTS (SELECT 1 FROM parts q WHERE q.model_id = old.model_id AND q.missing_since IS NULL AND (q.fit_a IS NULL OR q.measured_fp IS NOT q.fp_hash))));
END;

-- Lets the per-part "Fits on" check answer from the index, without reading
-- `parts`.
CREATE INDEX parts_fit ON parts(model_id, fit_a, fit_b, fit_c, measured_fp, fp_hash)
  WHERE missing_since IS NULL AND fit_a IS NOT NULL;
