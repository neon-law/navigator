ALTER TABLE communication ADD COLUMN gmail_source_ref TEXT;
CREATE UNIQUE INDEX communication_project_gmail_source_ref
    ON communication (project_id, gmail_source_ref) WHERE gmail_source_ref IS NOT NULL;
