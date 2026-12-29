-- How many models a file action was asked to change. Its steps shrink to
-- the models that actually went when it stops partway, so the journal can
-- tell a whole action from a partial one (state 'partial', #198).
ALTER TABLE file_ops ADD COLUMN planned INTEGER;
