ALTER TABLE docusign_completion_cursor ALTER COLUMN checked_through DROP NOT NULL;
ALTER TABLE docusign_completion_cursor ADD COLUMN last_connect_received_at TIMESTAMPTZ;
ALTER TABLE docusign_completion_cursor ADD COLUMN last_connect_notice_at TIMESTAMPTZ;
