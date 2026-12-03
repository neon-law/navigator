-- A matter's Contacts tab (prototype, Waleed's redesign; decided 2026-12-03): everyone tied to the matter, grouped by
-- side. The reasons below admit the people a matter needs to reach besides its parties: opposing counsel, the court
-- and its clerk, experts and witnesses, the client's family, a fiduciary, and anyone else. A reference still grants
-- nothing: no participation, no lens, no portal.
ALTER TABLE project_reference DROP CONSTRAINT project_reference_reason;
ALTER TABLE project_reference ADD CONSTRAINT project_reference_reason CHECK (reason IN ('counterparty_officer', 'registered_agent', 'signatory', 'adverse_party', 'counterparty_entity', 'government_official', 'opposing_counsel', 'court', 'court_clerk', 'expert', 'witness', 'family', 'fiduciary', 'other_contact'));

-- How a person prefers to be reached: by phone, by text or by email. One row per person; no row means no preference
-- is recorded.
CREATE TABLE person_contact_preference (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    method TEXT NOT NULL CHECK (method IN ('phone', 'text', 'email')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
