CREATE TABLE assistant_chat (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person (id),
    title TEXT,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    UNIQUE (id, person_id),
    CHECK (expires_at = created_at + INTERVAL '720 hours')
);

CREATE INDEX assistant_chat_owner ON assistant_chat (person_id, updated_at DESC, id DESC);
CREATE INDEX assistant_chat_expiry ON assistant_chat (expires_at);

ALTER TABLE assistant_turn ADD COLUMN assistant_chat_id UUID;
ALTER TABLE assistant_turn ADD COLUMN position BIGINT;
ALTER TABLE assistant_turn ADD CONSTRAINT assistant_turn_chat_owner FOREIGN KEY (assistant_chat_id, person_id) REFERENCES assistant_chat(id, person_id) ON DELETE CASCADE;
ALTER TABLE assistant_turn ADD CONSTRAINT assistant_turn_chat_position CHECK ((assistant_chat_id IS NULL AND position IS NULL) OR (assistant_chat_id IS NOT NULL AND position IS NOT NULL AND position > 0));
CREATE UNIQUE INDEX assistant_turn_chat_position_unique ON assistant_turn (assistant_chat_id, position);
