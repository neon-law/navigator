CREATE TABLE daily_time_review (
    performed_on DATE PRIMARY KEY,
    cutoff_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE daily_time_review_total (
    performed_on DATE NOT NULL REFERENCES daily_time_review(performed_on) ON DELETE CASCADE,
    attorney_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    minutes BIGINT NOT NULL CHECK (minutes > 0),
    PRIMARY KEY (performed_on, attorney_id, project_id)
);

CREATE INDEX time_entry_review ON time_entry (performed_on, inserted_at)
    WHERE billing_status <> 'deleted';
