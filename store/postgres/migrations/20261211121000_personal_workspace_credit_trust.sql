-- A personal Project's Workspace Credit movement can carry its own trust posting.
ALTER TABLE workspace_credit_movement ADD COLUMN trust_posting JSONB;
ALTER TABLE workspace_credit_movement ADD CONSTRAINT workspace_credit_movement_personal_trust CHECK (trust_posting IS NULL OR trust_cents > 0);
