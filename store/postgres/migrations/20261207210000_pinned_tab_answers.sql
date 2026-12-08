-- The Fields tab is named for what it shows, Answers, and lives at `answers` (Waleed, 2026-12-07: every tab's address
-- matches its name). A matter that pinned it under its old address keeps the pin.
DO $$
BEGIN
UPDATE project_pinned_tabs SET tab = 'answers' WHERE tab = 'matter-fields';
END $$;
