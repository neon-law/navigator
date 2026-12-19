CREATE TABLE inbox_draft_submission (
    id UUID PRIMARY KEY,
    actor_person_id UUID NOT NULL REFERENCES person(id),
    conversation_id UUID NOT NULL,
    mailbox_id UUID NOT NULL,
    message_id UUID NOT NULL REFERENCES message(id),
    thread_id TEXT NOT NULL,
    body TEXT CHECK (octet_length(body) BETWEEN 1 AND 65536),
    expires_at TIMESTAMPTZ NOT NULL,
    gmail_message_id TEXT,
    FOREIGN KEY (conversation_id, mailbox_id) REFERENCES inbox_conversation(id, mailbox_id),
    CHECK (body IS NULL OR gmail_message_id IS NULL)
);

CREATE INDEX inbox_draft_submission_expiry ON inbox_draft_submission(expires_at)
    WHERE body IS NOT NULL;
