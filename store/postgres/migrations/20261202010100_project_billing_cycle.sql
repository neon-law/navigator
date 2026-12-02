-- Each matter's billing cycle: monthly or every two weeks, counted from the day its engagement starts.
-- A matter with no row bills monthly from the 1st.
CREATE TABLE project_billing_cycle (
    project_id UUID PRIMARY KEY REFERENCES project(id),
    cadence TEXT NOT NULL CHECK (cadence IN ('monthly', 'biweekly')),
    starts_on DATE NOT NULL,
    updated_by UUID NOT NULL REFERENCES person(id),
    updated_at TIMESTAMPTZ NOT NULL
);
