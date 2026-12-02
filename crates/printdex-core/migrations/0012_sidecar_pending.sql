-- A sidecar write that found the disk full and is still owed. Set while the
-- write waits; cleared once it is written (or given up for another reason).
-- Models flagged here are queued again when the engine opens.
ALTER TABLE models ADD COLUMN sidecar_pending INTEGER NOT NULL DEFAULT 0;
