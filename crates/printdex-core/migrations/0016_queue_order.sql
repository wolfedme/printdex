-- The one order of the print queue: position, then a tie key every install
-- shares. Two installs that move entries apart can land on the same
-- position; ordering those by the model's sync id (the same on every
-- install) keeps "next up" the same everywhere. A model sync never named
-- falls back to its own id.
CREATE VIEW queue_order AS
SELECT q.*,
       COALESCE((SELECT min(s.sync_id) FROM sync_models s
                  WHERE s.model_id = q.model_id AND s.alias_of IS NULL),
                q.model_id) AS tie
FROM queue_entries q;
