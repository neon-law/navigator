CREATE TABLE inbox_message_note (
    id UUID PRIMARY KEY,
    message_id UUID NOT NULL REFERENCES message(id),
    author_person_id UUID NOT NULL REFERENCES person(id),
    body TEXT NOT NULL CHECK (btrim(body) <> ''),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX inbox_message_note_message ON inbox_message_note (message_id, inserted_at);
