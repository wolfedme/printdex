-- AI print advice: local facts about each part's shape (overhang, bed
-- contact, best turn), cached by the part's content (size + fingerprint) so
-- a moved or renamed file isn't measured again. Derived data: never synced,
-- backed up or written to sidecars; `version` lets a newer measuring rule
-- recompute older rows.
CREATE TABLE advice_facts (
  size INTEGER NOT NULL,
  fp_hash INTEGER NOT NULL,
  version INTEGER NOT NULL,
  facts TEXT NOT NULL,
  PRIMARY KEY (size, fp_hash)
);
