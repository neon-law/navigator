-- A client's open of a Project's matter page, at most one row per client, Project and UTC day. The Project's private
-- Slack channel hears of each row once, naming only the mechanism.
CREATE TABLE client_project_open (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    opened_at TIMESTAMPTZ NOT NULL,
    opened_on DATE NOT NULL,
    first_open BOOLEAN NOT NULL,
    UNIQUE (project_id, person_id, opened_on),
    CHECK (opened_on = (opened_at AT TIME ZONE 'UTC')::date)
);
CREATE INDEX client_project_open_opened_at ON client_project_open (opened_at);
