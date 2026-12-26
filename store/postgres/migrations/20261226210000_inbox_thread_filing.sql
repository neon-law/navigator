CREATE TABLE inbox_thread_filing (
    id UUID PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES inbox_conversation(id),
    project_id UUID NOT NULL REFERENCES project(id),
    approved_by UUID NOT NULL REFERENCES person(id),
    review_revision TEXT NOT NULL,
    items JSONB NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX inbox_thread_filing_conversation ON inbox_thread_filing (conversation_id, inserted_at);
