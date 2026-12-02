-- Whether the last full scan found the library folder not writable (a
-- read-only mount, a locked-down share). File actions are refused there.
ALTER TABLE libraries ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0;
