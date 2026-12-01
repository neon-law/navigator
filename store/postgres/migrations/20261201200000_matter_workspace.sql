-- A Matter Workspace's transcript: the client's questions about one Project,
-- the model's answers, and the read-only document tools it called. Every row
-- belongs to one Project; the Project's participants read it, nobody else.
CREATE TABLE matter_workspace_turn (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    person_id UUID NOT NULL REFERENCES person (id),
    kind TEXT NOT NULL CHECK (kind IN ('prompt', 'reply', 'tool_call', 'tool_result')),
    content TEXT NOT NULL,
    tool_name TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX matter_workspace_turn_project ON matter_workspace_turn (project_id, id);

-- One completion's model usage, at the rates the provider charged for it.
-- The month's pass-through cost is priced from the summed usage, so whole-cent
-- rounding happens once per statement rather than once per answer.
CREATE TABLE matter_workspace_usage (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    person_id UUID NOT NULL REFERENCES person (id),
    period TEXT NOT NULL CHECK (period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    model TEXT NOT NULL,
    input_tokens BIGINT NOT NULL CHECK (input_tokens >= 0),
    output_tokens BIGINT NOT NULL CHECK (output_tokens >= 0),
    input_rate_cents_per_mtok BIGINT NOT NULL CHECK (input_rate_cents_per_mtok >= 0),
    output_rate_cents_per_mtok BIGINT NOT NULL CHECK (output_rate_cents_per_mtok >= 0),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX matter_workspace_usage_period ON matter_workspace_usage (project_id, period);
