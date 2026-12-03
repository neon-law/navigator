-- The matter page shows nine fixed tabs (Waleed, 2026-12-02). A matter may pin up to three more, such as a page of its
-- own (Discovery during discovery) or a built-in kept off the strip (Docket, Onboarding). Pins belong to the matter:
-- everyone on its firm side sees the same tabs. Each pin records who pinned it and when.
CREATE TABLE project_pinned_tabs (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    tab TEXT NOT NULL CHECK (tab ~ '^[a-z0-9][a-z0-9-]{0,62}$'),
    pinned_by UUID NOT NULL REFERENCES person(id),
    pinned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (project_id, tab)
);
CREATE INDEX project_pinned_tabs_project ON project_pinned_tabs (project_id, pinned_at);
