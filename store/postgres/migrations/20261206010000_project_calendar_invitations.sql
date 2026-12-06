ALTER TABLE project ADD COLUMN calendar_invite_participants BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE project_calendar_guest_override (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    person_ids UUID[] NOT NULL,
    PRIMARY KEY (project_id, calendar_id, event_id)
);
