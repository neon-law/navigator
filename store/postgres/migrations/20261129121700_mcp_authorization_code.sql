CREATE TABLE IF NOT EXISTS mcp_authorization_code (
    code_hash TEXT PRIMARY KEY,
    project_id UUID REFERENCES project(id) ON DELETE CASCADE,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    resource TEXT NOT NULL,
    challenge TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

ALTER TABLE person ADD COLUMN mcp_access BOOLEAN;
