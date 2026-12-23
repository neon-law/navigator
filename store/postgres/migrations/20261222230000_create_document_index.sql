-- The document index (LAW-777) and the passages semantic search reads
-- (LAW-778, ENG-1044). One index row describes one live document revision or
-- one Communication; triggers on those two tables keep the set of rows, their
-- identity, and their visibility true in the same transaction as the change.
-- A DBOS job fills in the summary, key fields, and passages.
--
-- The privileged PostgreSQL roles Job provisions pgvector for the ordinary
-- migrator. A fresh schema installed by the bootstrap superuser creates it.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'vector') THEN
        CREATE EXTENSION vector WITH SCHEMA public;
    END IF;
END
$$;

CREATE TABLE document_index (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    asset_id UUID UNIQUE REFERENCES asset(id) ON DELETE CASCADE,
    communication_id UUID UNIQUE REFERENCES communication(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    kind TEXT NOT NULL,
    slug TEXT,
    visibility TEXT NOT NULL,
    document_date DATE,
    source_roles TEXT[] NOT NULL DEFAULT '{}',
    page_count INTEGER,
    has_text BOOLEAN NOT NULL DEFAULT FALSE,
    text_asset_id UUID REFERENCES asset(id) ON DELETE SET NULL,
    summary TEXT,
    key_fields JSONB NOT NULL DEFAULT '{}'::jsonb,
    summarized_at TIMESTAMPTZ,
    summarizer_version TEXT,
    stale BOOLEAN NOT NULL DEFAULT TRUE,
    refresh_requested_at TIMESTAMPTZ,
    refresh_error TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT document_index_one_subject CHECK (num_nonnulls(asset_id, communication_id) = 1),
    CONSTRAINT document_index_visibility CHECK (visibility IN ('internal', 'client')),
    CONSTRAINT document_index_summary_length CHECK (char_length(summary) <= 300)
);
CREATE INDEX document_index_project ON document_index (project_id, document_date);
CREATE INDEX document_index_requested ON document_index (refresh_requested_at) WHERE stale AND refresh_requested_at IS NOT NULL;

CREATE TABLE document_passage (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    document_index_id UUID NOT NULL REFERENCES document_index(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    page INTEGER,
    start_offset INTEGER NOT NULL,
    end_offset INTEGER NOT NULL,
    body TEXT NOT NULL,
    embedding vector,
    embedding_model TEXT,
    embedding_version TEXT,
    embedding_dimensions INTEGER,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CONSTRAINT document_passage_order UNIQUE (document_index_id, ordinal),
    CONSTRAINT document_passage_offsets CHECK (start_offset >= 0 AND end_offset > start_offset),
    CONSTRAINT document_passage_embedding CHECK (
        num_nonnulls(embedding, embedding_model, embedding_version, embedding_dimensions) IN (0, 4)
        AND (embedding IS NULL OR vector_dims(embedding) = embedding_dimensions)
    )
);

-- Text that changes or goes away takes everything derived from it along: the
-- summary, the key fields, and the passages with their vectors.
CREATE FUNCTION forget_document_text() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM document_passage WHERE document_index_id = OLD.id;
    NEW.summary := NULL;
    NEW.key_fields := '{}'::jsonb;
    NEW.has_text := FALSE;
    NEW.text_asset_id := NULL;
    NEW.summarized_at := NULL;
    NEW.summarizer_version := NULL;
    NEW.refresh_error := NULL;
    NEW.stale := TRUE;
    NEW.refresh_requested_at := clock_timestamp();
    RETURN NEW;
END
$$;

CREATE TRIGGER document_index_text_changed
BEFORE UPDATE ON document_index FOR EACH ROW
WHEN (OLD.sha256 IS DISTINCT FROM NEW.sha256
      OR (OLD.text_asset_id IS NOT NULL AND NEW.text_asset_id IS NULL
          AND NEW.summarized_at IS NOT DISTINCT FROM OLD.summarized_at))
EXECUTE FUNCTION forget_document_text();

-- The leading calendar date of `written`, or NULL when it holds none. A
-- malformed date never refuses the filing that carries it.
CREATE FUNCTION leading_date(written TEXT) RETURNS DATE LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN written ~ '^\d{4}-\d{2}-\d{2}' AND pg_input_is_valid(left(written, 10), 'date')
                THEN left(written, 10)::date END
$$;

-- Rebuild the one index row of the chain (project, slug): its newest live
-- revision. A revision that is superseded or soft-deleted loses its row, and
-- the row's passages and vectors go with it. An asset with no slug is a chain
-- of its own.
CREATE FUNCTION index_document_chain(chain_project UUID, chain_slug TEXT, lone_asset UUID, requested TIMESTAMPTZ)
RETURNS VOID LANGUAGE plpgsql AS $$
DECLARE
    head asset%ROWTYPE;
    position INTEGER;
BEGIN
    IF chain_project IS NULL THEN
        DELETE FROM document_index WHERE asset_id = lone_asset;
        RETURN;
    END IF;
    -- Two revisions filed at once settle on one head.
    PERFORM pg_advisory_xact_lock(hashtextextended(chain_project::text || COALESCE(chain_slug, lone_asset::text), 0));
    SELECT * INTO head FROM asset
    WHERE project_id = chain_project AND deleted_at IS NULL AND purged_at IS NULL
      AND CASE WHEN chain_slug IS NULL THEN id = lone_asset ELSE slug = chain_slug END
    ORDER BY id DESC LIMIT 1;
    DELETE FROM document_index d USING asset a
    WHERE a.id = d.asset_id AND d.asset_id IS DISTINCT FROM head.id
      AND CASE WHEN chain_slug IS NULL THEN a.id = lone_asset
               ELSE a.project_id = chain_project AND a.slug = chain_slug END;
    IF head.id IS NULL THEN
        RETURN;
    END IF;
    SELECT count(*) INTO position FROM asset
    WHERE project_id = chain_project AND id <= head.id
      AND CASE WHEN chain_slug IS NULL THEN id = head.id ELSE slug = chain_slug END;
    INSERT INTO document_index
        (project_id, asset_id, version, sha256, kind, slug, visibility, document_date, source_roles, refresh_requested_at)
    VALUES (
        head.project_id, head.id, position, head.sha256_hex, COALESCE(head.kind, 'unclassified'), head.slug,
        head.visibility,
        COALESCE(
            leading_date(head.evidence->>'dated_at'),
            leading_date(head.source_received_at),
            leading_date(head.published_at),
            head.inserted_at::date
        ),
        array_remove(ARRAY[head.source, CASE WHEN head.source_message_id IS NOT NULL THEN 'message' END], NULL),
        requested
    )
    ON CONFLICT (asset_id) DO UPDATE SET
        project_id = EXCLUDED.project_id, version = EXCLUDED.version, kind = EXCLUDED.kind, slug = EXCLUDED.slug,
        visibility = EXCLUDED.visibility, document_date = EXCLUDED.document_date,
        source_roles = EXCLUDED.source_roles, sha256 = EXCLUDED.sha256, updated_at = now();
END
$$;

CREATE FUNCTION index_asset() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND (OLD.project_id, OLD.slug) IS DISTINCT FROM (NEW.project_id, NEW.slug) THEN
        DELETE FROM document_index WHERE asset_id = OLD.id AND project_id IS DISTINCT FROM NEW.project_id;
        IF OLD.slug IS NOT NULL THEN
            PERFORM index_document_chain(OLD.project_id, OLD.slug, OLD.id, clock_timestamp());
        END IF;
    END IF;
    PERFORM index_document_chain(NEW.project_id, NEW.slug, NEW.id, clock_timestamp());
    -- A transcript is the text of its source, so the source is read again.
    IF NEW.deleted_at IS NOT NULL OR NEW.purged_at IS NOT NULL THEN
        UPDATE document_index SET text_asset_id = NULL WHERE text_asset_id = NEW.id;
    ELSIF NEW.kind = 'transcript' AND (TG_OP = 'INSERT' OR OLD.sha256_hex <> NEW.sha256_hex) THEN
        UPDATE document_index SET stale = TRUE, refresh_requested_at = clock_timestamp(), updated_at = now()
        WHERE asset_id::text = NEW.derived_from->>'document_id' AND project_id = NEW.project_id;
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER asset_indexes_document
AFTER INSERT OR UPDATE OF project_id, slug, sha256_hex, kind, visibility, evidence, published_at, deleted_at, purged_at
ON asset FOR EACH ROW EXECUTE FUNCTION index_asset();

CREATE FUNCTION index_asset_removed() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.project_id IS NOT NULL AND OLD.slug IS NOT NULL
       AND EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id) THEN
        PERFORM index_document_chain(OLD.project_id, OLD.slug, OLD.id, clock_timestamp());
    END IF;
    RETURN NULL;
END
$$;

CREATE TRIGGER asset_removal_indexes_chain
AFTER DELETE ON asset FOR EACH ROW EXECUTE FUNCTION index_asset_removed();

-- A Communication has one revision: a corrected body changes its digest and
-- makes the row stale. The client reads every message except an internal
-- note and a call the Firm did not share.
CREATE FUNCTION index_one_communication(message communication, requested TIMESTAMPTZ)
RETURNS VOID LANGUAGE plpgsql AS $$
BEGIN
    IF message.retired_at IS NOT NULL THEN
        DELETE FROM document_index WHERE communication_id = message.id;
        RETURN;
    END IF;
    INSERT INTO document_index
        (project_id, communication_id, version, sha256, kind, visibility, document_date, source_roles, refresh_requested_at)
    VALUES (
        message.project_id, message.id, 1,
        encode(sha256(convert_to(COALESCE(message.subject, '') || E'\n' || message.body, 'UTF8')), 'hex'),
        'communication',
        CASE WHEN message.direction <> 'internal'
                  AND (message.call IS NULL OR COALESCE((message.call->>'client_visible')::boolean, TRUE))
             THEN 'client' ELSE 'internal' END,
        message.occurred_at::date,
        array_remove(ARRAY[message.channel, message.direction, message.counterparty_role], NULL),
        requested
    )
    ON CONFLICT (communication_id) DO UPDATE SET
        project_id = EXCLUDED.project_id, visibility = EXCLUDED.visibility,
        document_date = EXCLUDED.document_date, source_roles = EXCLUDED.source_roles, sha256 = EXCLUDED.sha256,
        updated_at = now();
END
$$;

CREATE FUNCTION index_communication() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    PERFORM index_one_communication(NEW, clock_timestamp());
    RETURN NULL;
END
$$;

CREATE TRIGGER communication_indexes_document
AFTER INSERT OR UPDATE OF project_id, subject, body, direction, call, counterparty_role, occurred_at, retired_at
ON communication FOR EACH ROW EXECUTE FUNCTION index_communication();

-- Existing records are listed but not requested, so a deployment starts no
-- OCR and no model call until a lawyer runs the refresh.
DO $$
BEGIN
    PERFORM index_document_chain(project_id, slug, NULL, NULL)
    FROM (SELECT DISTINCT project_id, slug FROM asset WHERE project_id IS NOT NULL AND slug IS NOT NULL) chain;
    PERFORM index_document_chain(project_id, NULL, id, NULL)
    FROM asset WHERE project_id IS NOT NULL AND slug IS NULL;
    PERFORM index_one_communication(c, NULL) FROM communication c;
END
$$;
