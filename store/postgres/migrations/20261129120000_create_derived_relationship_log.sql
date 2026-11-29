-- The lawyer and Firm relationship graphs derived from Project-scoped
-- Relationship Log rows. Each row names the source row, its Project, and the
-- lawyer (`attorney`) or Firm (`firm`) whose graph shows it. The DBOS
-- RelationshipGraph schedule inserts and deletes these rows; nothing else
-- writes them, so a full rebuild from the Project rows reproduces the table.
CREATE TABLE derived_relationship_log (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    source_log_id UUID NOT NULL,
    project_id UUID NOT NULL,
    graph_scope TEXT NOT NULL CHECK (graph_scope IN ('attorney', 'firm')),
    anchor_id UUID NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (graph_scope, anchor_id, source_log_id)
);

CREATE INDEX derived_relationship_log_project ON derived_relationship_log (project_id);
