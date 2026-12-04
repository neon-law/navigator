CREATE TABLE plan_first_contact (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    assignment_id UUID NOT NULL UNIQUE REFERENCES plan_intake(id),
    message_id UUID NOT NULL UNIQUE REFERENCES message(id),
    conflict_check_id UUID NOT NULL REFERENCES conflict_check(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    reply_template_version INTEGER NOT NULL CHECK (reply_template_version > 0),
    reply_body TEXT NOT NULL,
    gmail_draft_id TEXT,
    draft_attempt UUID,
    draft_attempted_at TIMESTAMPTZ,
    accepted_at TIMESTAMPTZ,
    follow_up_at TIMESTAMPTZ,
    calendar_event_id TEXT,
    calendar_event_at TIMESTAMPTZ,
    CHECK ((accepted_at IS NULL) = (gmail_draft_id IS NULL)),
    CHECK ((follow_up_at IS NULL) = (accepted_at IS NULL)),
    CHECK ((calendar_event_id IS NULL) = (calendar_event_at IS NULL))
);

CREATE INDEX plan_first_contact_follow_up
    ON plan_first_contact (actor_person_id, follow_up_at)
    WHERE calendar_event_id IS NULL;
