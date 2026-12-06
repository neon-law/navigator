-- Dated, open tasks appear on their matter's Google Calendar as Free all-day events (Waleed, 2026-12-05). A matter
-- listed here keeps its tasks off its calendar.
CREATE TABLE project_task_calendar_opt_out (
    project_id UUID PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    actor_person_id UUID,
    opted_out_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
