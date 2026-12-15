-- Prints that came off the print queue, kept after their entry is removed
-- or queued again (which drop `queue_counted` links): the print log marks
-- them and "printed from the queue this week" counts them. Local, like
-- `queue_counted`; an install that syncs a counted link marks it too.
CREATE TABLE queue_printed (
  attempt_id BLOB PRIMARY KEY REFERENCES attempts(id) ON DELETE CASCADE
);

INSERT OR IGNORE INTO queue_printed (attempt_id) SELECT attempt_id FROM queue_counted;

-- Every way an attempt gets counted marks it.
CREATE TRIGGER queue_printed_on_count AFTER INSERT ON queue_counted
BEGIN
  INSERT OR IGNORE INTO queue_printed (attempt_id) VALUES (NEW.attempt_id);
END;
