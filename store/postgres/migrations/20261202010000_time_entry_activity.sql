-- The kind of work (Research, Drafting, a lawyer's own word), kept apart from the description the client sees.
-- Optional: entries recorded before this column, and time Navigator proposes, carry none.
ALTER TABLE time_entry ADD COLUMN activity TEXT CHECK (activity IS NULL OR length(btrim(activity)) BETWEEN 1 AND 40);
ALTER TABLE time_entry_proposal ADD COLUMN activity TEXT CHECK (activity IS NULL OR length(btrim(activity)) BETWEEN 1 AND 40);
