-- Google Calendar push channels, one live per matter calendar (Waleed, 2026-12-05: a change made in Google reaches
-- Navigator at once). Google posts to the webhook with the channel id and token; only the token's hash is kept.
CREATE TABLE calendar_watch_channels (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    resource_id TEXT NOT NULL,
    token_sha256 TEXT NOT NULL CHECK (token_sha256 ~ '^[0-9a-f]{64}$'),
    expires_at TIMESTAMPTZ NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX calendar_watch_channels_project ON calendar_watch_channels (project_id, expires_at DESC);
