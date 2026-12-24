ALTER TABLE firm_drive_settings ADD COLUMN export_drive_id TEXT CHECK (export_drive_id IS NULL OR export_drive_id ~ '^[A-Za-z0-9_-]{10,128}$');

CREATE TABLE drive_export_item (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    drive_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('folder', 'document')),
    item_key TEXT NOT NULL,
    drive_item_id TEXT NOT NULL,
    asset_id UUID,
    path TEXT,
    exported_at TIMESTAMPTZ,
    removal_requested_at TIMESTAMPTZ,
    PRIMARY KEY (project_id, drive_id, kind, item_key),
    UNIQUE (drive_id, drive_item_id)
);

CREATE TABLE drive_export_run (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    run_key TEXT NOT NULL CHECK (length(run_key) BETWEEN 1 AND 128),
    commit_sha TEXT NOT NULL CHECK (commit_sha ~ '^[0-9a-f]{40}$'),
    status TEXT NOT NULL CHECK (status IN ('running', 'exported', 'failed', 'refused', 'no_destination')),
    report JSONB NOT NULL DEFAULT '{}'::jsonb,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ,
    PRIMARY KEY (project_id, run_key)
);
CREATE INDEX drive_export_run_commit ON drive_export_run (project_id, commit_sha, started_at DESC);

CREATE TABLE drive_export_purge (
    asset_id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    requested_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX drive_export_purge_project ON drive_export_purge (project_id);
