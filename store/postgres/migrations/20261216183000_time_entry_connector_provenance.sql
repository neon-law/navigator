-- Preserve a connector request key and the price source frozen at creation.
ALTER TABLE time_entry ADD COLUMN request_id UUID;
ALTER TABLE time_entry ADD COLUMN rate_source TEXT CHECK (rate_source IS NULL OR rate_source IN ('matter', 'firm', 'not_billable'));
CREATE UNIQUE INDEX time_entry_project_request
    ON time_entry (project_id, request_id) WHERE request_id IS NOT NULL;
