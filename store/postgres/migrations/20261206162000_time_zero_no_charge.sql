-- A lawyer may record 0 hours of no-charge time, to note work on a matter without billing for it (Waleed, 2026-12-05).
-- Billable time still needs at least one minute; a pending proposal takes 0 too, and its approval decides whether it
-- bills.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_minutes_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_minutes_check CHECK (minutes BETWEEN 0 AND 1440 AND (minutes > 0 OR NOT billable));
ALTER TABLE time_entry_proposal DROP CONSTRAINT time_entry_proposal_minutes_check;
ALTER TABLE time_entry_proposal ADD CONSTRAINT time_entry_proposal_minutes_check CHECK (minutes BETWEEN 0 AND 1440);
