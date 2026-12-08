-- Which Google Calendar event mirrors which deadline or task (Waleed, 2026-12-08: the matter calendar syncs both ways).
-- Navigator records the link each time it sees or writes the event, and drops it when Navigator itself removes the
-- event. A linked event that Google reports deleted, while its deadline or task is still open, was deleted in Google:
-- the deadline is cancelled and the task checked off, each with a note saying so.
CREATE TABLE project_calendar_event_link (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    item_kind TEXT NOT NULL CHECK (item_kind IN ('deadline', 'task')),
    item_id UUID NOT NULL,
    seen_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (calendar_id, event_id)
);
CREATE INDEX project_calendar_event_link_item ON project_calendar_event_link (item_kind, item_id);
CREATE INDEX project_calendar_event_link_project ON project_calendar_event_link (project_id);
