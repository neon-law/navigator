-- A person's own choice, from their profile: invitations to every event on every matter they work, timed and
-- all-day, including tasks, so the events land on their own calendar. Off by default.
ALTER TABLE person ADD COLUMN calendar_matter_invites BOOLEAN NOT NULL DEFAULT false;
