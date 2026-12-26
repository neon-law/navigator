-- Court dates read from each matter's Google Calendar, replaced whole by every successful sync, so the Court Dates page
-- never waits on Google. A failed sync leaves the last good row, whose synced_at says how old it is.
CREATE TABLE project_calendar_snapshot (
    project_id UUID PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    events JSONB NOT NULL CHECK (jsonb_typeof(events) = 'array'),
    synced_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
