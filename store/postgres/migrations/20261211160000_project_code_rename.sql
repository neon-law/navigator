-- A Project code is unique within its Firm, and unique across Firms because the
-- code is the matter URL. `project_code_available` is the check matter-open and
-- rename both run. `UNIQUE (code)` still holds if a caller skips the check.
CREATE FUNCTION project_code_available(firm uuid, candidate text, except_id uuid)
RETURNS boolean
LANGUAGE sql
STABLE
SET search_path = pg_catalog
AS $$
    SELECT NOT EXISTS (
        SELECT 1
        FROM public.project
        WHERE code = candidate
          AND id IS DISTINCT FROM except_id
          AND firm_id IS NOT DISTINCT FROM firm
    )
    AND NOT EXISTS (
        SELECT 1
        FROM public.project
        WHERE code = candidate
          AND id IS DISTINCT FROM except_id
    );
$$;

-- The follow-up a code rename owes the installation: Forgejo, the Project
-- Folder names, the documents and finance prefixes, and the repository URL.
-- The code changes only while one of these rows is the recorded intent.
CREATE TABLE project_code_rename (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    firm_id UUID REFERENCES firm(id),
    old_code TEXT NOT NULL,
    new_code TEXT NOT NULL,
    follow_ups JSONB NOT NULL CHECK (jsonb_typeof(follow_ups) = 'array'),
    completed_targets TEXT[] NOT NULL DEFAULT '{}',
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    CHECK (old_code <> new_code)
);
CREATE UNIQUE INDEX project_code_rename_pending
    ON project_code_rename (project_id) WHERE completed_at IS NULL;

CREATE FUNCTION protect_pending_project_code_rename() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog
AS $$
BEGIN
    RAISE EXCEPTION 'Project code rename is pending' USING ERRCODE = 'check_violation';
END;
$$;

CREATE TRIGGER protect_pending_project_code_rename
    BEFORE DELETE ON project_code_rename
    FOR EACH ROW WHEN (OLD.completed_at IS NULL)
    EXECUTE FUNCTION protect_pending_project_code_rename();

CREATE OR REPLACE FUNCTION project_code_immutable() RETURNS trigger
LANGUAGE plpgsql
SET search_path = pg_catalog
AS $$
BEGIN
    IF NEW.code IS NOT DISTINCT FROM OLD.code THEN
        RETURN NEW;
    END IF;
    IF EXISTS (
        SELECT 1 FROM public.project_code_rename
        WHERE id::text = current_setting('navigator.project_code_rename', true)
          AND project_id = OLD.id
          AND old_code = OLD.code
          AND new_code = NEW.code
          AND completed_at IS NULL
    ) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Project code is immutable'
        USING ERRCODE = '23514', CONSTRAINT = 'project_code_immutable';
END;
$$;
