-- Reminders a lawyer chose for one deadline or task (Waleed, 2026-12-05), in minutes before it, written to its Google
-- Calendar event. A deadline with no row takes its kind's default reminders; a task with no row has none.
CREATE TABLE project_deadline_reminders (
    deadline_id UUID PRIMARY KEY REFERENCES project_deadlines(id) ON DELETE CASCADE,
    minutes BIGINT[] NOT NULL CHECK (cardinality(minutes) <= 5 AND 0 <= ALL(minutes) AND 40320 >= ALL(minutes)),
    actor_person_id UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE project_task_reminders (
    task_id UUID PRIMARY KEY REFERENCES project_task(id) ON DELETE CASCADE,
    minutes BIGINT[] NOT NULL CHECK (cardinality(minutes) <= 5 AND 0 <= ALL(minutes) AND 40320 >= ALL(minutes)),
    actor_person_id UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
