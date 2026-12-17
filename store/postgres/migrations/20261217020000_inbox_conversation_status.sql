-- Inbox Work status for a Conversation. `done_at` is when a teammate marked it
-- Done; `snoozed_until` hides it from the Inbox until that time. Neither grants
-- access or moves a Project, and a new inbound Message clears both. See the
-- `Inbox Work` glossary term.
ALTER TABLE inbox_conversation ADD COLUMN done_at TIMESTAMPTZ;
ALTER TABLE inbox_conversation ADD COLUMN snoozed_until TIMESTAMPTZ;
