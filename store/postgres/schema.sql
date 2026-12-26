-- Migration: 20261010120000_create_core_tenancy.sql
-- First PostgreSQL target slice: reference rows and Firm → Brand → Project.
-- Each migration filename is a UTC YYYYMMDDHHMMSS timestamp plus a name.
-- SQLx's `_sqlx_migrations` is the only ledger of applied versions.

CREATE TABLE jurisdiction (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    code TEXT,
    jurisdiction_type TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (name)
);

CREATE TABLE entity_type (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL UNIQUE,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE entity (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    entity_type_id UUID NOT NULL REFERENCES entity_type(id),
    jurisdiction_id UUID NOT NULL REFERENCES jurisdiction(id),
    phone TEXT,
    url TEXT,
    avatar_url TEXT,
    xero_id TEXT,
    firm_anchor_key TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE firm (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    status TEXT NOT NULL,
    entity_id UUID REFERENCES entity(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE brand (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    brand_key TEXT NOT NULL UNIQUE,
    firm_id UUID REFERENCES firm(id),
    primary_color TEXT,
    accent_color TEXT,
    typeface TEXT,
    is_law_firm BOOLEAN NOT NULL DEFAULT false,
    legal_entity TEXT,
    logo_object_key TEXT,
    logo_content_type TEXT,
    font_family TEXT,
    font_object_key TEXT,
    font_licence TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE project (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    name TEXT NOT NULL,
    status TEXT NOT NULL,
    brand TEXT,
    entity_id UUID NOT NULL REFERENCES entity(id),
    firm_id UUID REFERENCES firm(id),
    jurisdiction_id UUID REFERENCES jurisdiction(id),
    description TEXT,
    drive_folder_id TEXT,
    repository_url TEXT,
    git_initialized_at TEXT,
    forge_provisioned_at TEXT,
    closed_at TEXT,
    closure_reason TEXT,
    internal_slack_channel_url TEXT,
    external_slack_channel_url TEXT,
    internal_slack_channel_id TEXT,
    private_notion_page_url TEXT,
    shared_notion_page_url TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE person (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL,
    given_name TEXT,
    family_name TEXT,
    middle_name TEXT,
    email TEXT NOT NULL,
    email_lower TEXT GENERATED ALWAYS AS (lower(email)) STORED,
    oidc_subject TEXT UNIQUE,
    microsoft_subject TEXT UNIQUE,
    apple_subject TEXT UNIQUE,
    role TEXT NOT NULL DEFAULT 'client',
    title TEXT,
    phone TEXT,
    xero_contact_id TEXT,
    profile_image_url TEXT,
    linkedin_url TEXT,
    email_confirmed BOOLEAN NOT NULL DEFAULT false,
    is_admitted BOOLEAN NOT NULL DEFAULT true,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (email_lower)
);

CREATE TABLE asset (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    storage_key TEXT NOT NULL,
    secondary_storage_key TEXT,
    content_type TEXT NOT NULL,
    byte_size BIGINT NOT NULL,
    sha256_hex TEXT NOT NULL,
    project_id UUID REFERENCES project(id),
    filename TEXT,
    kind TEXT,
    source TEXT,
    received_at TEXT,
    description TEXT,
    visibility TEXT NOT NULL DEFAULT 'internal',
    slug TEXT,
    published_at TEXT,
    source_message_id TEXT,
    source_sender TEXT,
    source_received_at TEXT,
    source_subject TEXT,
    metadata JSONB,
    derived_from JSONB,
    transcript_quality TEXT,
    signing JSONB,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE relationship_log (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    actor_person_id UUID REFERENCES person(id),
    subject_type TEXT NOT NULL,
    subject_id UUID NOT NULL,
    action TEXT NOT NULL,
    detail TEXT NOT NULL,
    project_id UUID REFERENCES project(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261010130000_create_post.sql
-- PostgreSQL's Brand-owned Post, named from the ontology and glossary.
-- The Surreal source table was also renamed from `blog_post` to `post`; this
-- target migration keeps the same public contract while PostgreSQL parity is
-- still being built table by table.
CREATE TABLE post (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    brand_key TEXT NOT NULL REFERENCES brand(brand_key),
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    description TEXT NOT NULL,
    body_html TEXT NOT NULL DEFAULT '',
    body_markdown TEXT,
    status TEXT NOT NULL CHECK (status IN ('draft', 'scheduled', 'published', 'cancelled')),
    publish_at TIMESTAMPTZ,
    video_asset TEXT,
    tiktok_ai_generated BOOLEAN,
    vertical_video BOOLEAN NOT NULL DEFAULT false,
    video_orientation TEXT CHECK (video_orientation IS NULL OR video_orientation IN ('vertical', 'landscape', 'square')),
    source_digest TEXT,
    social_links JSONB NOT NULL DEFAULT '[]'::jsonb,
    facebook_caption TEXT,
    instagram_caption TEXT,
    threads_caption TEXT,
    youtube_caption TEXT,
    selected_social_accounts TEXT[] NOT NULL DEFAULT '{}',
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (brand_key, slug)
);

CREATE INDEX post_brand_status_publish_at ON post (brand_key, status, publish_at);

-- Migration: 20261011120000_create_social_handle_and_publication.sql
-- PostgreSQL's Social Handle and Social Publication, the two tables a Post
-- needs beside itself. A Social Handle is the public name a Brand holds on one
-- provider; a Post's social link may only name a handle recorded here. A Social
-- Publication is one Post's delivery state on one provider. The Surreal source
-- keys a publication by a stable string; here the row's identity is the unique
-- (post_id, provider) pair, which is what makes a repeated send idempotent.
CREATE TABLE social_handle (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    brand_key TEXT NOT NULL REFERENCES brand(brand_key),
    provider TEXT NOT NULL CHECK (provider IN ('facebook', 'instagram', 'threads', 'youtube', 'linkedin', 'x', 'tiktok')),
    handle TEXT NOT NULL CHECK (handle ~ '^[A-Za-z0-9._-]{1,64}$'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (brand_key, provider)
);

CREATE TABLE social_publication (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    post_id UUID NOT NULL REFERENCES post(id),
    provider TEXT NOT NULL CHECK (provider IN ('facebook', 'instagram', 'threads', 'youtube', 'linkedin', 'x', 'tiktok')),
    state TEXT NOT NULL CHECK (state IN ('sending', 'unknown', 'failed', 'confirmed')),
    attempt_count INTEGER NOT NULL CHECK (attempt_count > 0),
    provider_task_id TEXT,
    provider_post_id TEXT,
    permalink TEXT,
    last_error TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (post_id, provider)
);

-- Migration: 20261011200000_create_firm_journal.sql
-- Firm-owned journal. Existing Firm/Project authorization and Document storage
-- remain on their application seams while the tenancy migration is completed.
-- The SQLx runner owns the transaction, the migration lock and the ledger row.
CREATE TABLE IF NOT EXISTS journal_entry (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    command_key TEXT NOT NULL,
    actor_id UUID NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL,
    memo TEXT NOT NULL,
    payload JSONB NOT NULL,
    digest TEXT NOT NULL,
    reversal_of UUID REFERENCES journal_entry(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    legacy_imported_at TIMESTAMPTZ,
    legacy_inserted_at_known BOOLEAN,
    legacy_inserted_at_source TEXT,
    UNIQUE (firm_id, command_key),
    UNIQUE (reversal_of),
    UNIQUE (id, firm_id)
);
CREATE TABLE IF NOT EXISTS journal_posting (
    entry_id UUID NOT NULL,
    firm_id UUID NOT NULL,
    position INTEGER NOT NULL,
    account TEXT NOT NULL,
    unit JSONB NOT NULL,
    quantity NUMERIC NOT NULL CHECK (quantity <> 0 AND scale(quantity) = 0 AND abs(quantity) <= 170141183460469231731687303715884105727),
    project_id UUID,
    category TEXT NOT NULL,
    ownership TEXT NOT NULL CHECK (ownership IN ('firm','client','unspecified')),
    restrictions JSONB NOT NULL CHECK (jsonb_typeof(restrictions) = 'array'),
    PRIMARY KEY (entry_id, position),
    FOREIGN KEY (entry_id, firm_id) REFERENCES journal_entry(id, firm_id)
);
CREATE TABLE IF NOT EXISTS journal_source_reference (
    id TEXT PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    provider TEXT NOT NULL,
    provider_scope TEXT NOT NULL,
    account TEXT NOT NULL,
    object_type TEXT NOT NULL,
    external_id TEXT NOT NULL,
    locator TEXT,
    payload JSONB NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS journal_source_identity ON journal_source_reference
    (firm_id, provider, provider_scope, account, object_type, external_id, COALESCE(locator, ''));
CREATE TABLE IF NOT EXISTS journal_entry_source (
    entry_id UUID NOT NULL REFERENCES journal_entry(id),
    source_id TEXT NOT NULL REFERENCES journal_source_reference(id),
    PRIMARY KEY (entry_id, source_id)
);
CREATE TABLE IF NOT EXISTS journal_source_snapshot (
    id TEXT PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    source_id TEXT NOT NULL REFERENCES journal_source_reference(id),
    revision TEXT NOT NULL,
    digest TEXT NOT NULL,
    retrieved_at TIMESTAMPTZ NOT NULL,
    payload JSONB NOT NULL
);
CREATE TABLE IF NOT EXISTS journal_reconciliation (
    id UUID PRIMARY KEY,
    job_id UUID NOT NULL,
    firm_id UUID NOT NULL REFERENCES firm(id),
    mode TEXT NOT NULL CHECK (mode IN ('preview', 'approved_safe', 'reviewed_correction')),
    payload JSONB NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS journal_reconciliation_signal (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    source_id TEXT NOT NULL REFERENCES journal_source_reference(id),
    event_id TEXT NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (firm_id, source_id, event_id)
);
CREATE OR REPLACE FUNCTION journal_require_balance() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (SELECT count(*) FROM journal_posting WHERE entry_id=NEW.id) < 2 OR EXISTS
       (SELECT 1 FROM journal_posting WHERE entry_id=NEW.id GROUP BY unit HAVING sum(quantity)<>0) THEN
        RAISE EXCEPTION 'journal entry must balance in each exact asset unit';
    END IF;
    RETURN NULL;
END;
$$;
DO $$ BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgname='journal_entry_balanced') THEN
        CREATE CONSTRAINT TRIGGER journal_entry_balanced AFTER INSERT ON journal_entry
            DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION journal_require_balance();
    END IF;
END $$;
-- Ordinary runtime grants are SELECT/INSERT. The operator owns the migration.
-- These triggers preserve append-only records even if broader grants exist.
CREATE OR REPLACE FUNCTION journal_refuse_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN RAISE EXCEPTION 'journal records are immutable'; END;
$$;
DO $$ DECLARE relation TEXT; BEGIN
    FOREACH relation IN ARRAY ARRAY['journal_entry','journal_posting','journal_source_reference','journal_entry_source','journal_source_snapshot','journal_reconciliation','journal_reconciliation_signal'] LOOP
        IF NOT EXISTS (SELECT 1 FROM pg_trigger WHERE tgname=relation||'_immutable' AND tgrelid=relation::regclass) THEN
            EXECUTE format('CREATE TRIGGER %I BEFORE UPDATE OR DELETE ON %I FOR EACH ROW EXECUTE FUNCTION journal_refuse_mutation()',relation||'_immutable',relation);
        END IF;
    END LOOP;
END $$;

-- Migration: 20261012210000_create_clause.sql
-- The shared Clause library: legal prose a Template includes by `code@version`.
-- `rules/clauses/library.yaml` is the source of truth; this table is its read
-- model. Versioned by append: a change adds a row, and `is_current` marks the
-- live version of each code. A shared catalog, owned by no Firm or Project.
CREATE TABLE clause (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL CHECK (code ~ '^[a-z0-9_]+$'),
    version INTEGER NOT NULL CHECK (version > 0),
    kind TEXT NOT NULL,
    inputs JSONB NOT NULL DEFAULT '{}'::jsonb CHECK (jsonb_typeof(inputs) = 'object'),
    body TEXT NOT NULL,
    body_sha256 TEXT NOT NULL CHECK (body_sha256 = encode(sha256(convert_to(body, 'UTF8')), 'hex')),
    is_current BOOLEAN NOT NULL DEFAULT false,
    retired_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (code, version),
    CHECK (NOT (is_current AND retired_at IS NOT NULL))
);

CREATE UNIQUE INDEX clause_one_current_per_code ON clause (code) WHERE is_current;

-- Migration: 20261013020000_create_tenancy_membership.sql
-- Firm → Brand → Project membership: which Brands a Firm wears, which
-- practice membership a Person holds at a Firm, and which participation a
-- Person holds on a Project. Columns keep the Surreal source names so the
-- mirror and the parity manifest compare them one to one.
CREATE TABLE firm_brand (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id),
    brand_key TEXT NOT NULL UNIQUE REFERENCES brand(brand_key),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (firm_id, brand_key)
);

CREATE TABLE person_firm_role (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    membership TEXT NOT NULL CHECK (membership IN ('admin', 'lawyer', 'clerk')),
    is_dri BOOLEAN NOT NULL DEFAULT false,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, firm_id)
);

CREATE TABLE person_project_role (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    project_id UUID NOT NULL REFERENCES project(id),
    participation TEXT NOT NULL,
    is_lawyer_dri BOOLEAN NOT NULL DEFAULT false,
    is_client_dri BOOLEAN NOT NULL DEFAULT false,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, project_id)
);

CREATE INDEX person_firm_role_firm ON person_firm_role (firm_id);
CREATE INDEX person_project_role_project ON person_project_role (project_id);

-- Migration: 20261013030000_add_brand_website_url.sql
-- A Brand's canonical website, `https://<host>` with a lowercase ASCII host.
-- Its host is the Brand's approved email domain; NULL approves none.
ALTER TABLE brand ADD COLUMN website_url TEXT CHECK (website_url ~ '^https://[a-z0-9-]+(\.[a-z0-9-]+)+$');

-- Migration: 20261013100000_create_identity_detail.sql
-- What a Person or an Entity holds beside its own row: postal addresses,
-- licensure, single-use email tokens, structural ties to an Entity,
-- recorded delegations, accounts on external systems, and the mailbox a
-- Person's email claims. Columns keep the Surreal source names so the
-- identity-detail mirror and the parity manifest compare them one to one.
--
-- No foreign key cascades. SurrealDB never cascades a Person or Entity
-- delete to these rows, so a child whose parent is gone is drift for
-- parity to report, not a row for PostgreSQL to remove on its own.

CREATE TABLE address (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID REFERENCES person(id),
    entity_id UUID REFERENCES entity(id),
    line1 TEXT NOT NULL,
    line2 TEXT,
    city TEXT NOT NULL,
    region TEXT NOT NULL,
    postal_code TEXT NOT NULL,
    country TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- A licence number is a public bar or licensing-authority number.
CREATE TABLE credential (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    jurisdiction_id UUID NOT NULL REFERENCES jurisdiction(id),
    license_number TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, jurisdiction_id)
);

-- Only the SHA-256 hex of a token is stored; its plaintext never is.
CREATE TABLE email_token (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    email TEXT NOT NULL,
    purpose TEXT NOT NULL CHECK (purpose IN ('password_reset', 'email_confirm')),
    token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- SurrealDB stores this tie as a relation edge whose `in` is the Person and
-- whose `out` is the Entity. Its identity is the Person, Entity, and role.
CREATE TABLE entity_role (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    entity_id UUID NOT NULL REFERENCES entity(id),
    role TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, entity_id, role)
);

-- A revoked delegation stays on the table, so a pair may hold several rows.
CREATE TABLE person_delegate (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    delegate_person_id UUID NOT NULL REFERENCES person(id),
    subject_person_id UUID NOT NULL REFERENCES person(id),
    basis TEXT NOT NULL CHECK (basis IN ('assistant', 'power_of_attorney', 'guardian', 'executor', 'trustee', 'parent_of_minor')),
    instrument_reference TEXT,
    granted_by_person_id UUID NOT NULL REFERENCES person(id),
    granted_at TIMESTAMPTZ NOT NULL,
    subject_notified_at TIMESTAMPTZ,
    subject_notified_channel TEXT CHECK (subject_notified_channel IN ('in_person', 'telephone', 'post', 'email')),
    revoked_at TIMESTAMPTZ,
    revoked_by_person_id UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (delegate_person_id <> subject_person_id)
);

CREATE TABLE person_external_identity (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    system TEXT NOT NULL CHECK (system IN ('github', 'slack', 'docusign', 'google', 'linear', 'claude', 'chatgpt', 'notion')),
    external_id TEXT NOT NULL,
    handle TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (system, external_id),
    UNIQUE (person_id, system)
);

-- The record key is the claimed mailbox: a Person's lowercased email.
CREATE TABLE person_mailbox (
    id TEXT PRIMARY KEY CHECK (id = lower(id)),
    person_id UUID NOT NULL REFERENCES person(id)
);

CREATE INDEX address_person ON address (person_id);
CREATE INDEX address_entity ON address (entity_id);
CREATE INDEX email_token_person_purpose ON email_token (person_id, purpose);
CREATE INDEX entity_role_entity ON entity_role (entity_id);
CREATE INDEX person_delegate_pair ON person_delegate (delegate_person_id, subject_person_id);
CREATE INDEX person_delegate_subject ON person_delegate (subject_person_id);
CREATE INDEX person_mailbox_person ON person_mailbox (person_id);

-- Migration: 20261013110000_create_catalog.sql
-- The shared catalogs: Authority, the firm glossary, the Question catalog,
-- Notation packages with their ordered templates, and Notation rates. Each
-- is owned by no Firm or Project. Columns and unique natural keys keep the
-- Surreal source names, so the catalog mirror copies them one to one.
-- `notation_package_template.template_id` names a Template, which is not a
-- PostgreSQL table yet, so it carries no foreign key.
CREATE TABLE authority (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    class TEXT NOT NULL,
    citation TEXT NOT NULL UNIQUE,
    short_cite TEXT,
    title TEXT NOT NULL,
    publisher TEXT,
    issued_on TEXT,
    canonical_url TEXT,
    checked_on TEXT,
    archived_asset_id UUID REFERENCES asset(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE glossary_term (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    slug TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE question (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    prompt TEXT NOT NULL,
    answer_type TEXT NOT NULL,
    audience TEXT NOT NULL DEFAULT 'both' CHECK (audience IN ('lawyer', 'client', 'both')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE notation_package (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL,
    description TEXT,
    complexity TEXT NOT NULL,
    starting_price_cents BIGINT NOT NULL,
    currency TEXT NOT NULL DEFAULT 'USD',
    active BOOLEAN NOT NULL DEFAULT true,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE notation_package_template (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    package_id UUID NOT NULL REFERENCES notation_package(id),
    template_id UUID NOT NULL,
    position INTEGER NOT NULL,
    required BOOLEAN NOT NULL DEFAULT true,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (package_id, template_id),
    UNIQUE (package_id, position)
);

CREATE TABLE notation_rate (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    code TEXT NOT NULL UNIQUE,
    label TEXT NOT NULL,
    unit TEXT NOT NULL,
    unit_amount_cents BIGINT NOT NULL,
    currency TEXT NOT NULL DEFAULT 'USD',
    active BOOLEAN NOT NULL DEFAULT true,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261013120001_add_asset_retention.sql
-- An asset's notarial acknowledgments, soft deletion, Legal Hold, and purge
-- tombstone, shaped as their SurrealDB source so the document mirror copies
-- them one to one. A soft deletion stamps every revision of a slug chain.
ALTER TABLE asset ADD COLUMN notarization JSONB;
ALTER TABLE asset ADD COLUMN deleted_at TIMESTAMPTZ;
ALTER TABLE asset ADD COLUMN purge_after TIMESTAMPTZ;
ALTER TABLE asset ADD COLUMN deleted_by_person_id UUID REFERENCES person(id);
ALTER TABLE asset ADD COLUMN deleted_commit_sha TEXT;
ALTER TABLE asset ADD COLUMN legal_hold_at TIMESTAMPTZ;
ALTER TABLE asset ADD COLUMN purged_at TIMESTAMPTZ;

-- The dedup probe and the revision chain read, newest id first.
CREATE INDEX asset_sha256 ON asset (sha256_hex);
CREATE INDEX asset_project_slug ON asset (project_id, slug);

-- Migration: 20261013120002_create_notation_workflow.sql
-- A Notation, its append-only Notation Event journal, and the append-only
-- answers its questionnaire collects, shaped as their SurrealDB sources so
-- the workflow mirror copies them one to one. Every id is a UUIDv7 minted
-- by the writer, so `ORDER BY id` is insertion order: the newest event for a
-- `(notation_id, machine_kind)` pair is the current state, and the newest
-- answer for a question, state, and respondent wins.
--
-- `template_id` and `template_version_id` name Draft rows PostgreSQL does
-- not hold yet; they carry no foreign key until Template is ported.
CREATE TABLE notation (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    template_id UUID NOT NULL,
    package_id UUID REFERENCES notation_package(id),
    person_id UUID NOT NULL REFERENCES person(id),
    entity_id UUID REFERENCES entity(id),
    project_id UUID NOT NULL REFERENCES project(id),
    state TEXT NOT NULL,
    delivery TEXT NOT NULL DEFAULT 'embedded',
    questionnaire_snapshot JSONB,
    git_commit_sha TEXT,
    template_source_commit_sha TEXT,
    template_body_sha256 TEXT CHECK (template_body_sha256 ~ '^[0-9a-f]{64}$'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE notation_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    notation_id UUID NOT NULL REFERENCES notation(id),
    acting_person_id UUID NOT NULL REFERENCES person(id),
    template_version_id UUID NOT NULL,
    machine_kind TEXT NOT NULL,
    from_state TEXT NOT NULL,
    to_state TEXT NOT NULL,
    condition TEXT NOT NULL,
    payload TEXT,
    recorded_at TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE answer (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    question_id UUID NOT NULL REFERENCES question(id),
    person_id UUID NOT NULL REFERENCES person(id),
    notation_id UUID REFERENCES notation(id),
    state_name TEXT,
    value JSONB NOT NULL,
    source TEXT NOT NULL DEFAULT 'lawyer' CHECK (source IN ('lawyer', 'client', 'extracted')),
    authored_by_person_id UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX notation_project ON notation (project_id);
CREATE INDEX notation_person ON notation (person_id);
CREATE INDEX notation_template ON notation (template_id);
CREATE INDEX notation_event_machine ON notation_event (notation_id, machine_kind, id);
CREATE INDEX answer_notation ON answer (notation_id, id);
CREATE INDEX answer_question_person ON answer (question_id, person_id);

-- Migration: 20261013130000_add_firm_slug.sql
-- A Firm's slug names its Forgejo organization (`<firm-slug>/<project-code>`).
-- Lowercase letters, digits, and single hyphens, at most 40 characters, unique
-- per installation, and immutable once written.
ALTER TABLE firm ADD COLUMN slug TEXT CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(slug) <= 40);

-- The derivation `store::firms::slug::derive` performs: NFKD, drop combining
-- marks and apostrophes, lowercase ASCII, one hyphen per run of anything else,
-- trimmed, cut to 40 characters without a trailing hyphen.
CREATE OR REPLACE FUNCTION firm_slug_from_name(name TEXT) RETURNS TEXT
    LANGUAGE sql IMMUTABLE STRICT
    AS $$
    SELECT rtrim(left(trim(BOTH '-' FROM regexp_replace(lower(regexp_replace(
        normalize(name, NFKD),
        '[̀-ͯ᪰-᫿᷀-᷿⃐-⃿︠-︯''’ʼ]', '', 'g')),
        '[^a-z0-9]+', '-', 'g')), 40), '-')
$$;

CREATE OR REPLACE FUNCTION firm_slug_immutable() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF NEW.slug IS DISTINCT FROM OLD.slug THEN
        RAISE EXCEPTION 'firm.slug is immutable' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

-- Backfill existing Firms. An invalid derived slug fails the CHECK and two
-- Firms deriving one slug fail the unique index: the migration stops rather
-- than suffixing.
DO $$
BEGIN
    UPDATE firm SET slug = firm_slug_from_name(name) WHERE slug IS NULL;
    ALTER TABLE firm ALTER COLUMN slug SET NOT NULL;
    CREATE TRIGGER firm_slug_immutable BEFORE UPDATE OF slug ON firm
        FOR EACH ROW EXECUTE FUNCTION firm_slug_immutable();
END $$;

CREATE UNIQUE INDEX firm_slug ON firm (slug);

-- Migration: 20261015203853_create_summary_sender_approvals.sql
-- Firm-scoped authorization state and its append-only audit trail.
CREATE UNIQUE INDEX project_id_firm_id ON project (id, firm_id);

CREATE TABLE summary_sender_approval (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    project_id UUID,
    provider_account TEXT NOT NULL,
    person_id UUID NOT NULL REFERENCES person(id),
    sender_email TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('approved', 'revoked')),
    updated_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (project_id, firm_id) REFERENCES project (id, firm_id)
);

CREATE UNIQUE INDEX summary_sender_approval_identity
    ON summary_sender_approval (firm_id, project_id, provider_account, sender_email);
CREATE INDEX summary_sender_approval_firm
    ON summary_sender_approval (firm_id, updated_at DESC);

CREATE TABLE summary_sender_approval_event (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    project_id UUID,
    provider_account TEXT NOT NULL,
    sender_email TEXT NOT NULL,
    person_id UUID NOT NULL REFERENCES person(id),
    action TEXT NOT NULL CHECK (action IN ('approved', 'revoked')),
    inserted_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (project_id, firm_id) REFERENCES project (id, firm_id)
);
CREATE INDEX summary_sender_approval_event_firm
    ON summary_sender_approval_event (firm_id, inserted_at DESC);

-- Migration: 20261015220000_create_project_deadlines.sql
-- Project-scoped Deadline records. The Project FK is the ownership boundary;
-- linked Documents and owners remain optional as in the Surreal source.
CREATE TABLE project_deadlines (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    due_at TIMESTAMPTZ NOT NULL,
    authority_kind TEXT NOT NULL CHECK (authority_kind IN ('statute', 'court_rule', 'court_order', 'contract', 'internal')),
    authority TEXT NOT NULL,
    source TEXT NOT NULL,
    source_document_id UUID REFERENCES asset(id),
    owner_person_id UUID REFERENCES person(id),
    status TEXT NOT NULL CHECK (status IN ('open', 'complete', 'cancelled')),
    calendar_role TEXT NOT NULL CHECK (calendar_role IN ('firm', 'opponent', 'hearing')),
    internal_lead_days BIGINT CHECK (internal_lead_days >= 0),
    client_lead_days BIGINT CHECK (client_lead_days >= 0),
    replay_key TEXT,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CHECK (client_lead_days IS NULL OR internal_lead_days IS NOT NULL),
    CHECK (client_lead_days IS NULL OR internal_lead_days >= client_lead_days)
);
CREATE UNIQUE INDEX project_deadlines_replay_key
    ON project_deadlines (project_id, replay_key);
CREATE INDEX project_deadlines_due_at
    ON project_deadlines (project_id, status, due_at);

-- Migration: 20261016100000_create_project_costs.sql
-- Project-scoped third-party costs; Xero remains the invoice system of record.
CREATE UNIQUE INDEX asset_project_id_id ON asset(project_id,id);
CREATE TABLE project_costs (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    occurred_on DATE NOT NULL,
    payee TEXT NOT NULL CHECK (length(btrim(payee)) BETWEEN 1 AND 300),
    description TEXT NOT NULL CHECK (length(btrim(description)) BETWEEN 1 AND 2000),
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    currency TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    amount_status TEXT NOT NULL CHECK (amount_status IN ('estimated', 'confirmed')),
    billing_status TEXT NOT NULL CHECK (billing_status IN ('unbilled', 'invoiced', 'resolved')),
    receipt_document_id UUID NOT NULL,
    xero_invoice_id TEXT,
    idempotency_payload JSONB NOT NULL,
    idempotency_key TEXT NOT NULL CHECK (length(btrim(idempotency_key)) BETWEEN 1 AND 200),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (project_id, idempotency_key),
    UNIQUE (project_id, receipt_document_id),
    FOREIGN KEY (project_id,receipt_document_id) REFERENCES asset(project_id,id),
    CHECK ((billing_status = 'invoiced') = (xero_invoice_id IS NOT NULL))
);
CREATE INDEX project_costs_project_date ON project_costs(project_id, occurred_on, id);

CREATE TABLE project_cost_events (
    id UUID PRIMARY KEY,
    project_cost_id UUID NOT NULL REFERENCES project_costs(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    event_kind TEXT NOT NULL CHECK (event_kind IN ('created', 'amount_confirmed', 'invoice_linked', 'resolved')),
    before_state JSONB,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX project_cost_events_cost_time ON project_cost_events(project_cost_id, occurred_at, id);

CREATE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve a cost instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'invoice_linked', 'resolved') THEN
        RAISE EXCEPTION 'Project cost updates require an actor and audit event';
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_costs_audit_update
    BEFORE UPDATE OR DELETE ON project_costs
    FOR EACH ROW EXECUTE FUNCTION enforce_project_cost_audit();

CREATE FUNCTION record_project_cost_creation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
BEGIN
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    IF actor_id IS NULL OR current_setting('navigator.project_cost_event_kind', true) IS DISTINCT FROM 'created' THEN
        RAISE EXCEPTION 'Project cost creation requires an actor and audit event';
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,'created',NULL,
        to_jsonb(NEW) || jsonb_build_object('request',NEW.idempotency_payload),now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_costs_audit_create
    AFTER INSERT ON project_costs
    FOR EACH ROW EXECUTE FUNCTION record_project_cost_creation();

CREATE FUNCTION reject_project_cost_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Project cost audit events are immutable';
END;
$$;
CREATE TRIGGER project_cost_events_immutable
    BEFORE UPDATE OR DELETE ON project_cost_events
    FOR EACH ROW EXECUTE FUNCTION reject_project_cost_event_mutation();

-- Migration: 20261016110000_create_communications_conversations.sql
-- SurrealDB remains the write authority; these tables are an opt-in mirror.
CREATE TABLE communication (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    channel TEXT NOT NULL,
    direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound', 'internal')),
    author_person_id UUID REFERENCES person(id),
    counterparty TEXT,
    subject TEXT,
    body TEXT NOT NULL,
    source_ref TEXT,
    asset_id UUID REFERENCES asset(id),
    occurred_at TIMESTAMPTZ NOT NULL,
    call JSONB,
    agreements JSONB NOT NULL DEFAULT '[]'::jsonb,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX communication_channel_source_ref
    ON communication (channel, source_ref) WHERE source_ref IS NOT NULL;
CREATE INDEX communication_project_occurred ON communication (project_id, occurred_at);

CREATE TABLE email_conversation (
    id UUID PRIMARY KEY,
    token TEXT NOT NULL UNIQUE,
    external_email TEXT NOT NULL,
    external_name TEXT,
    person_id UUID REFERENCES person(id),
    subject TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'awaiting_lawyer', 'awaiting_client', 'closed')),
    notation_id UUID REFERENCES notation(id),
    firm_id UUID REFERENCES firm(id),
    project_id UUID REFERENCES project(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX email_conversation_external_email ON email_conversation (external_email);
CREATE INDEX email_conversation_scope ON email_conversation (firm_id, project_id);

CREATE TABLE email_conversation_message (
    id UUID PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES email_conversation(id) ON DELETE CASCADE,
    direction TEXT NOT NULL CHECK (direction IN ('from_external', 'to_lawyer', 'from_lawyer', 'to_external', 'system')),
    from_addr TEXT NOT NULL,
    to_addr TEXT NOT NULL,
    subject TEXT NOT NULL,
    body_text TEXT NOT NULL,
    raw_storage_key TEXT,
    provider_message_id TEXT,
    in_reply_to TEXT,
    command_payload TEXT,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX email_conversation_message_conversation ON email_conversation_message (conversation_id);

-- Migration: 20261016120000_create_template.sql
-- Versioned Template metadata. Bodies remain in their content-addressed Asset.
CREATE TABLE template (
    id UUID PRIMARY KEY,
    code TEXT NOT NULL,
    title TEXT NOT NULL,
    respondent_type TEXT NOT NULL,
    project_id UUID REFERENCES project(id),
    is_current BOOLEAN NOT NULL,
    asset_id UUID REFERENCES asset(id),
    form_code TEXT,
    kind TEXT,
    source_commit_sha TEXT,
    body_sha256 TEXT CHECK (body_sha256 IS NULL OR body_sha256 ~ '^[0-9a-f]{64}$'),
    current_key TEXT UNIQUE,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX template_code ON template (code);

-- Migration: 20261016123000_create_sent_email.sql
-- Outbound audit is append-only. PostgreSQL mirrors never overwrite history.
CREATE TABLE sent_email (
    id UUID PRIMARY KEY,
    recipient TEXT NOT NULL,
    subject TEXT NOT NULL,
    sender TEXT NOT NULL,
    project_id UUID REFERENCES project(id),
    template_slug TEXT,
    body TEXT NOT NULL,
    outcome TEXT NOT NULL,
    sg_message_id TEXT,
    sent_at TIMESTAMPTZ NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX sent_email_project_sent_at ON sent_email (project_id, sent_at DESC, id DESC);

-- Migration: 20261016130000_add_workflow_template_pins.sql
-- Every workflow and package pins an existing, retained Template version.
-- An orphan stops this transactional migration for source reconciliation.
ALTER TABLE notation ADD CONSTRAINT notation_template_version FOREIGN KEY (template_id) REFERENCES template(id);
ALTER TABLE notation_event ADD CONSTRAINT notation_event_template_version FOREIGN KEY (template_version_id) REFERENCES template(id);
ALTER TABLE notation_package_template ADD CONSTRAINT notation_package_template_version FOREIGN KEY (template_id) REFERENCES template(id);

-- Migration: 20261016140000_create_project_service.sql
-- Project-scoped proof that a filed Document reached a recipient.
CREATE TABLE project_service (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    document_id UUID NOT NULL REFERENCES asset(id),
    recipient TEXT NOT NULL,
    recipient_person_id UUID REFERENCES person(id),
    recipient_entity_id UUID REFERENCES entity(id),
    counsel_for TEXT,
    method TEXT NOT NULL CHECK (method IN ('personal', 'mail', 'certified_mail', 'overnight', 'e_service', 'electronic_by_agreement')),
    served_on DATE NOT NULL,
    address TEXT NOT NULL,
    declarant TEXT NOT NULL,
    declarant_person_id UUID REFERENCES person(id),
    letter_id UUID,
    sent_email_id UUID REFERENCES sent_email(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CHECK (recipient_person_id IS NULL OR recipient_entity_id IS NULL)
);
CREATE INDEX project_service_project_document ON project_service (project_id, document_id);

-- Migration: 20261017020000_create_project_reference.sql
-- A verified Project party retained for conflict checks. This row is not
-- participation and conveys no access to the Project.
CREATE TABLE project_reference (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id),
    person_id UUID REFERENCES person(id),
    entity_id UUID REFERENCES entity(id),
    reason TEXT NOT NULL,
    CONSTRAINT project_reference_reason CHECK (reason IN ('counterparty_officer', 'registered_agent', 'signatory', 'adverse_party', 'counterparty_entity')),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CHECK ((person_id IS NOT NULL) <> (entity_id IS NOT NULL))
);

CREATE UNIQUE INDEX project_reference_person_tie
    ON project_reference (project_id, person_id, reason)
    WHERE person_id IS NOT NULL;

CREATE UNIQUE INDEX project_reference_entity_tie
    ON project_reference (project_id, entity_id, reason)
    WHERE entity_id IS NOT NULL;

-- Migration: 20261017030000_create_email_receipts_and_delivery.sql
-- SurrealDB remains the write authority; these tables are an opt-in mirror.
CREATE TABLE email_receipt (
    id UUID PRIMARY KEY,
    receiving_mailbox TEXT NOT NULL,
    deployment TEXT NOT NULL,
    firm_id UUID REFERENCES firm(id),
    provider_account TEXT,
    sender_authenticated BOOLEAN NOT NULL DEFAULT false,
    raw_digest TEXT NOT NULL,
    source_message_id TEXT,
    archive_key TEXT NOT NULL,
    letter_id UUID NOT NULL,
    processing_state TEXT NOT NULL CHECK (processing_state IN ('pending', 'archived')),
    delivery_state TEXT NOT NULL CHECK (delivery_state = 'not_attempted'),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX email_receipt_identity
    ON email_receipt (receiving_mailbox, deployment, raw_digest);
CREATE INDEX email_receipt_firm ON email_receipt (firm_id, inserted_at DESC);

CREATE TABLE email_delivery (
    id UUID PRIMARY KEY,
    receipt_id UUID NOT NULL UNIQUE REFERENCES email_receipt(id) ON DELETE CASCADE,
    channel_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('not_attempted', 'sending', 'unknown', 'confirmed', 'failed')),
    current_correlation_id TEXT,
    slack_timestamp TEXT,
    last_error TEXT,
    reconciled_by TEXT,
    reconciliation TEXT,
    reconciled_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE email_delivery_attempt (
    id UUID PRIMARY KEY,
    delivery_id UUID NOT NULL REFERENCES email_delivery(id) ON DELETE CASCADE,
    correlation_id TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('sending', 'unknown', 'confirmed', 'failed')),
    slack_timestamp TEXT,
    error TEXT,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX email_delivery_attempt_delivery ON email_delivery_attempt (delivery_id, inserted_at);

-- Migration: 20261017100000_create_social_account.sql
-- A Brand's encrypted provider connection. The source key is the stable
-- Surreal record key; ciphertext and wrapped key stay byte-for-byte intact.
CREATE UNIQUE INDEX brand_key_firm_id ON brand (brand_key, firm_id);

CREATE TABLE social_account (
    id TEXT PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    brand_key TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider IN ('facebook', 'instagram', 'threads', 'youtube', 'linkedin', 'x', 'tiktok')),
    provider_account_id TEXT NOT NULL,
    display_name TEXT,
    scopes TEXT[] NOT NULL,
    expires_at TIMESTAMPTZ,
    ciphertext TEXT NOT NULL,
    wrapped_dek TEXT NOT NULL,
    kms_key_version TEXT NOT NULL,
    kms_context TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('connected', 'revoked')),
    connected_by_person_id UUID NOT NULL REFERENCES person(id),
    revoked_by_person_id UUID REFERENCES person(id),
    revoked_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (brand_key, firm_id) REFERENCES brand(brand_key, firm_id),
    UNIQUE (brand_key, provider, provider_account_id),
    CHECK ((status = 'connected' AND revoked_at IS NULL AND revoked_by_person_id IS NULL) OR (status = 'revoked' AND revoked_at IS NOT NULL AND revoked_by_person_id IS NOT NULL)),
    CHECK ((status = 'connected' AND ciphertext <> '' AND wrapped_dek <> '') OR (status = 'revoked' AND ciphertext = '' AND wrapped_dek = ''))
);

CREATE INDEX social_account_firm_status ON social_account (firm_id, status, provider);

-- Migration: 20261017110000_create_mailrooms_letters.sql
-- Physical mail destinations and pieces of mail. SurrealDB remains the
-- source of truth while these tables receive bounded best-effort mirrors.
CREATE TABLE mailroom (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name TEXT NOT NULL UNIQUE,
    address_id UUID NOT NULL REFERENCES address(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE letter (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mailroom_id UUID NOT NULL REFERENCES mailroom(id),
    project_id UUID,
    direction TEXT NOT NULL CHECK (direction IN ('incoming', 'outgoing')),
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    summary TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX letter_project_id ON letter (project_id);

-- Migration: 20261017120000_create_leads.sql
-- SurrealDB remains the write authority; these tables are opt-in mirrors.
CREATE TABLE lead (
    id UUID PRIMARY KEY,
    email TEXT NOT NULL,
    email_lower TEXT NOT NULL,
    phone TEXT,
    brand_key TEXT NOT NULL,
    source_path TEXT NOT NULL,
    consent_version TEXT NOT NULL,
    consented_at TIMESTAMPTZ NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('new', 'contacted', 'converted', 'declined', 'unsubscribed')),
    unsubscribed_at TIMESTAMPTZ,
    person_id UUID,
    submissions BIGINT NOT NULL CHECK (submissions >= 1),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX lead_email_lower ON lead (email_lower);
CREATE INDEX lead_brand_key ON lead (brand_key);

CREATE TABLE lead_consent (
    id UUID PRIMARY KEY,
    lead_id UUID NOT NULL,
    consented_at TIMESTAMPTZ NOT NULL,
    phone TEXT,
    source_path TEXT NOT NULL,
    sms_consent_version TEXT NOT NULL,
    sms_policy_version TEXT NOT NULL,
    sms_opt_in BOOLEAN NOT NULL
);
CREATE INDEX lead_consent_lead ON lead_consent (lead_id);

CREATE FUNCTION reject_lead_consent_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Lead consent evidence is immutable';
END;
$$;
CREATE TRIGGER lead_consent_immutable
    BEFORE UPDATE OR DELETE ON lead_consent
    FOR EACH ROW EXECUTE FUNCTION reject_lead_consent_mutation();

-- Migration: 20261018120000_create_matter_pages_and_captions.sql
-- A Project's synced `pages:` entries and `matter:` block. SurrealDB remains
-- the write authority; these tables are opt-in mirrors. The compound
-- Project/Firm key proves each row belongs to its Project's Firm and follows
-- the Project when it moves.
CREATE TABLE matter_page (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    slug TEXT NOT NULL,
    kind TEXT NOT NULL,
    title TEXT NOT NULL,
    draft TEXT,
    position BIGINT NOT NULL CHECK (position >= 0),
    client_sections TEXT[],
    lawyer_sections TEXT[],
    clerk_sections TEXT[],
    synced_at TIMESTAMPTZ NOT NULL,
    UNIQUE (project_id, slug) DEFERRABLE INITIALLY DEFERRED,
    UNIQUE (project_id, position) DEFERRABLE INITIALLY DEFERRED,
    FOREIGN KEY (project_id, firm_id) REFERENCES project (id, firm_id) ON UPDATE CASCADE
);

CREATE TABLE matter_caption (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL UNIQUE REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    court TEXT[] NOT NULL,
    case_number TEXT NOT NULL,
    judicial_officer TEXT NOT NULL,
    department TEXT NOT NULL,
    filed_on TEXT NOT NULL,
    trial_on TEXT,
    parties JSONB NOT NULL CHECK (jsonb_typeof(parties) = 'array'),
    counsel JSONB NOT NULL CHECK (jsonb_typeof(counsel) = 'object'),
    synced_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (project_id, firm_id) REFERENCES project (id, firm_id) ON UPDATE CASCADE
);

-- Migration: 20261018150000_create_project_archive.sql
-- Project Recovery Archive generations in the private archived-projects bucket.
-- Born in PostgreSQL. A generation is committed only after every expected item
-- was copied, read back, and verified by size and SHA-256, and its
-- content-addressed manifest was written and verified the same way.
CREATE TABLE project_archive_generation (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL,
    project_id UUID NOT NULL,
    operation_key TEXT NOT NULL UNIQUE CHECK (operation_key <> ''),
    state TEXT NOT NULL CHECK (state IN ('pending', 'copying', 'committed')),
    requested_by_person_id UUID NOT NULL,
    requested_at TIMESTAMPTZ NOT NULL,
    source_backup JSONB,
    cutoff_at TIMESTAMPTZ,
    inventory_sha256 TEXT CHECK (inventory_sha256 ~ '^[0-9a-f]{64}$'),
    manifest_key TEXT,
    manifest_sha256 TEXT CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    manifest_size_bytes BIGINT CHECK (manifest_size_bytes > 0),
    item_count INTEGER CHECK (item_count >= 0),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error TEXT,
    committed_at TIMESTAMPTZ,
    CHECK ((state = 'committed') = (committed_at IS NOT NULL AND manifest_key IS NOT NULL AND manifest_sha256 IS NOT NULL AND manifest_size_bytes IS NOT NULL AND item_count IS NOT NULL AND inventory_sha256 IS NOT NULL AND cutoff_at IS NOT NULL))
);
CREATE INDEX project_archive_generation_project ON project_archive_generation (project_id, state);
CREATE INDEX project_archive_generation_firm ON project_archive_generation (firm_id);

-- One expected item of a generation and its copy checkpoint.
CREATE TABLE project_archive_item (
    generation_id UUID NOT NULL REFERENCES project_archive_generation(id),
    path TEXT NOT NULL CHECK (path <> ''),
    kind TEXT NOT NULL CHECK (kind IN ('document_revision', 'notation_source', 'notation_output', 'restore_metadata', 'source_backup')),
    asset_id UUID,
    source_key TEXT,
    object_key TEXT NOT NULL CHECK (object_key <> ''),
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    verified_at TIMESTAMPTZ,
    PRIMARY KEY (generation_id, path)
);
CREATE INDEX project_archive_item_object ON project_archive_item (object_key);

CREATE FUNCTION reject_committed_archive_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF OLD.state = 'committed' THEN
        RAISE EXCEPTION 'A committed Project Recovery Archive generation is immutable';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_archive_generation_immutable
    BEFORE UPDATE OR DELETE ON project_archive_generation
    FOR EACH ROW EXECUTE FUNCTION reject_committed_archive_mutation();

CREATE FUNCTION reject_committed_archive_item_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM project_archive_generation WHERE id = OLD.generation_id AND state = 'committed') THEN
        RAISE EXCEPTION 'Items of a committed Project Recovery Archive generation are immutable';
    END IF;
    IF TG_OP = 'DELETE' THEN
        RETURN OLD;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_archive_item_immutable
    BEFORE UPDATE OR DELETE ON project_archive_item
    FOR EACH ROW EXECUTE FUNCTION reject_committed_archive_item_mutation();

-- Migration: 20261018160000_create_project_source_import.sql
-- A durable request to initialize a Project's source repository from a
-- validated headless source archive. Born in PostgreSQL. The canonical ZIP is
-- the recovery source a retry after worker loss or an unknown forge outcome
-- re-reads; it is cleared once the commit is verified and recorded.
CREATE TABLE project_source_import (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL,
    project_id UUID NOT NULL,
    operation_key TEXT NOT NULL UNIQUE CHECK (operation_key <> ''),
    tree_sha256 TEXT NOT NULL CHECK (tree_sha256 ~ '^[0-9a-f]{64}$'),
    file_count INTEGER NOT NULL CHECK (file_count > 0),
    canonical_zip BYTEA,
    state TEXT NOT NULL CHECK (state IN ('pending', 'committed', 'refused')),
    requested_by_person_id UUID NOT NULL,
    requested_at TIMESTAMPTZ NOT NULL,
    repository_url TEXT,
    commit_sha TEXT CHECK (commit_sha ~ '^[0-9a-f]{40,64}$'),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error TEXT,
    finished_at TIMESTAMPTZ,
    CHECK ((state = 'pending') = (canonical_zip IS NOT NULL)),
    CHECK ((state = 'committed') = (commit_sha IS NOT NULL AND repository_url IS NOT NULL AND finished_at IS NOT NULL))
);
CREATE UNIQUE INDEX project_source_import_one_pending ON project_source_import (project_id) WHERE state = 'pending';
CREATE INDEX project_source_import_state ON project_source_import (state, requested_at);

-- Migration: 20261018170000_create_document_retention.sql
-- Soft-deleted document chains in the private archived-projects lane, and the
-- governed retention purge's own accounting. Born in PostgreSQL.

-- One archive of one soft-deleted chain, per soft deletion.
CREATE TABLE document_chain_archive (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL,
    project_id UUID NOT NULL,
    chain_key TEXT NOT NULL CHECK (chain_key <> ''),
    deleted_at TIMESTAMPTZ NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('archiving', 'archived', 'restored', 'purged')),
    requested_at TIMESTAMPTZ NOT NULL,
    archived_at TIMESTAMPTZ,
    active_removed_at TIMESTAMPTZ,
    restored_at TIMESTAMPTZ,
    purged_at TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error TEXT,
    UNIQUE (project_id, chain_key, deleted_at),
    CHECK (state = 'archiving' OR archived_at IS NOT NULL),
    CHECK (active_removed_at IS NULL OR archived_at IS NOT NULL)
);
CREATE INDEX document_chain_archive_state ON document_chain_archive (state);

-- One revision's verified copy.
CREATE TABLE document_chain_archive_item (
    archive_id UUID NOT NULL REFERENCES document_chain_archive(id),
    asset_id UUID NOT NULL,
    storage_key TEXT NOT NULL,
    object_key TEXT NOT NULL,
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    verified_at TIMESTAMPTZ,
    PRIMARY KEY (archive_id, asset_id)
);
CREATE INDEX document_chain_archive_item_asset ON document_chain_archive_item (asset_id);

-- One governed purge of one chain past its window, keyed so a retry after a
-- crash joins the same run rather than starting another.
CREATE TABLE retention_purge (
    project_id UUID NOT NULL,
    chain_key TEXT NOT NULL CHECK (chain_key <> ''),
    purge_after TIMESTAMPTZ NOT NULL,
    firm_id UUID NOT NULL,
    authorized_by_person_id UUID NOT NULL,
    started_at TIMESTAMPTZ NOT NULL,
    expunge_record_id UUID,
    finished_at TIMESTAMPTZ,
    PRIMARY KEY (project_id, chain_key, purge_after)
);

-- Archived bytes the retention purge removed, so recovery generations that
-- held them account for the removal instead of reporting corruption.
CREATE TABLE archived_object_purge (
    project_id UUID NOT NULL,
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    purged_at TIMESTAMPTZ NOT NULL,
    expunge_record_id UUID,
    PRIMARY KEY (project_id, sha256)
);

-- Migration: 20261018180000_create_project_handoff.sql
-- A legal-files-only handoff to one recipient: the immutable manifest of the
-- exact revisions, sizes, and checksums the recipient may receive. Born in
-- PostgreSQL; the bytes stay in Navigator storage.
CREATE TABLE project_handoff (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL,
    project_id UUID NOT NULL,
    recipient_person_id UUID NOT NULL,
    lens TEXT NOT NULL CHECK (lens IN ('client', 'lawyer')),
    required BOOLEAN NOT NULL,
    manifest JSONB NOT NULL,
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    file_count INTEGER NOT NULL CHECK (file_count >= 0),
    total_bytes BIGINT NOT NULL CHECK (total_bytes >= 0),
    created_by_person_id UUID NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX project_handoff_project ON project_handoff (project_id, created_at);

CREATE FUNCTION reject_handoff_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'A handoff manifest is immutable';
END;
$$;
CREATE TRIGGER project_handoff_immutable
    BEFORE UPDATE OR DELETE ON project_handoff
    FOR EACH ROW EXECUTE FUNCTION reject_handoff_mutation();

-- Migration: 20261018190000_create_project_handoff_acknowledgment.sql
-- The recipient's acknowledgment of one handoff, bound to the exact manifest
-- digest they received. Born in PostgreSQL; immutable once written.
CREATE TABLE project_handoff_acknowledgment (
    handoff_id UUID PRIMARY KEY REFERENCES project_handoff(id),
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    acknowledged_by_person_id UUID NOT NULL,
    acknowledged_at TIMESTAMPTZ NOT NULL
);

CREATE TRIGGER project_handoff_acknowledgment_immutable
    BEFORE UPDATE OR DELETE ON project_handoff_acknowledgment
    FOR EACH ROW EXECUTE FUNCTION reject_handoff_mutation();

-- Migration: 20261020010000_create_inbox.sql
-- SurrealDB remains the write authority; Inbox rows are opt-in mirrors.
CREATE TABLE inbox_conversation (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    brand_key TEXT,
    interaction_type TEXT NOT NULL DEFAULT 'message',
    provider_post_id TEXT,
    project_id UUID REFERENCES project(id),
    channel TEXT NOT NULL CHECK (channel IN ('email', 'sms', 'facebook', 'instagram', 'threads', 'youtube', 'tiktok')),
    external_address TEXT NOT NULL,
    external_name TEXT,
    subject TEXT,
    unread BOOLEAN NOT NULL DEFAULT TRUE,
    provider_account TEXT NOT NULL,
    provider_thread_ref TEXT,
    source_page TEXT,
    source_channel TEXT,
    matter_consent BOOLEAN NOT NULL DEFAULT FALSE,
    promotional_opt_in BOOLEAN NOT NULL DEFAULT FALSE,
    promotional_opt_out BOOLEAN NOT NULL DEFAULT FALSE,
    email_conversation_id UUID REFERENCES email_conversation(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX inbox_conversation_firm ON inbox_conversation (firm_id);
CREATE INDEX inbox_conversation_email ON inbox_conversation (email_conversation_id);

CREATE TABLE message (
    id UUID PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES inbox_conversation(id),
    parent_message_id UUID REFERENCES message(id),
    visibility TEXT CHECK (visibility IN ('public', 'private')),
    direction TEXT NOT NULL CHECK (direction IN ('inbound', 'outbound', 'internal')),
    body TEXT NOT NULL,
    author_person_id UUID REFERENCES person(id),
    provider_message_id TEXT,
    provider_ref TEXT,
    delivery_state TEXT NOT NULL CHECK (delivery_state IN ('received', 'queued', 'submitted', 'delivered', 'unknown', 'failed', 'suppressed')),
    purpose TEXT NOT NULL DEFAULT 'matter' CHECK (purpose IN ('matter', 'promotional')),
    attachment_asset_id UUID REFERENCES asset(id),
    communication_id UUID REFERENCES communication(id),
    occurred_at TEXT NOT NULL,
    alert_state TEXT CHECK (alert_state IN ('pending', 'notified', 'unknown', 'failed', 'disabled')),
    alert_channel_id TEXT,
    alert_timestamp TEXT,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX message_conversation ON message (conversation_id);

CREATE TABLE inbox_ingress (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    channel TEXT NOT NULL,
    provider_account TEXT NOT NULL,
    provider_message_id TEXT NOT NULL,
    message_id UUID NOT NULL REFERENCES message(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT inbox_ingress_key UNIQUE (firm_id, channel, provider_account, provider_message_id)
);

CREATE TABLE inbox_assignment (
    id UUID PRIMARY KEY,
    conversation_id UUID NOT NULL REFERENCES inbox_conversation(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    from_project_id UUID REFERENCES project(id),
    to_project_id UUID NOT NULL REFERENCES project(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX inbox_assignment_conversation ON inbox_assignment (conversation_id);

CREATE TABLE inbox_delivery_attempt (
    id UUID PRIMARY KEY,
    message_id UUID NOT NULL REFERENCES message(id),
    state TEXT NOT NULL,
    provider_ref TEXT,
    detail TEXT,
    inserted_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX inbox_delivery_attempt_message ON inbox_delivery_attempt (message_id);

CREATE FUNCTION reject_inbox_audit_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Inbox audit rows are immutable';
END;
$$;
CREATE TRIGGER inbox_ingress_immutable
    BEFORE UPDATE OR DELETE ON inbox_ingress
    FOR EACH ROW EXECUTE FUNCTION reject_inbox_audit_mutation();
CREATE TRIGGER inbox_assignment_immutable
    BEFORE UPDATE OR DELETE ON inbox_assignment
    FOR EACH ROW EXECUTE FUNCTION reject_inbox_audit_mutation();
CREATE TRIGGER inbox_delivery_attempt_immutable
    BEFORE UPDATE OR DELETE ON inbox_delivery_attempt
    FOR EACH ROW EXECUTE FUNCTION reject_inbox_audit_mutation();

-- Migration: 20261020100000_create_firm_integration_secret.sql
CREATE TABLE firm_integration_secret (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    provider TEXT NOT NULL,
    kind TEXT NOT NULL,
    version BIGINT NOT NULL CHECK (version > 0),
    ciphertext TEXT NOT NULL,
    wrapped_dek TEXT NOT NULL,
    kms_key_version TEXT NOT NULL,
    kms_context TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('active', 'revoked')),
    actor_id UUID NOT NULL REFERENCES person(id),
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (firm_id, provider, kind, version)
);

CREATE INDEX firm_integration_secret_active
    ON firm_integration_secret (firm_id, provider, kind, version DESC)
    WHERE status = 'active';

-- Migration: 20261020120000_create_purchase.sql
-- A Client's Purchase of an Offering. Born in PostgreSQL with no Surreal
-- source. The Offering, its price, and its cadence are copied from the
-- services catalog at the moment of purchase, so a later price change never
-- rewrites what a Client was invoiced. Xero raises and collects the invoice;
-- this row records which invoice answers for the Purchase and turns `active`
-- once Xero reports it paid.
CREATE TABLE purchase (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL,
    email TEXT NOT NULL CHECK (email <> ''),
    offering TEXT NOT NULL CHECK (offering ~ '^[a-z0-9-]{1,64}$'),
    offering_name TEXT NOT NULL CHECK (offering_name <> ''),
    cadence TEXT NOT NULL CHECK (cadence IN ('once', 'month', 'year')),
    amount_cents BIGINT NOT NULL CHECK (amount_cents >= 0),
    currency TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    account_code TEXT NOT NULL CHECK (account_code ~ '^[A-Za-z0-9]{1,10}$'),
    state TEXT NOT NULL CHECK (state IN ('complimentary', 'invoicing', 'invoiced', 'active')),
    xero_contact_id TEXT,
    xero_invoice_id TEXT UNIQUE,
    invoice_url TEXT,
    xero_repeating_invoice_id TEXT,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    activated_at TIMESTAMPTZ,
    CHECK ((state = 'complimentary') = (amount_cents = 0)),
    CHECK (state NOT IN ('invoiced', 'active') OR xero_invoice_id IS NOT NULL),
    CHECK ((state = 'active') = (activated_at IS NOT NULL))
);
-- At most one unpaid invoice per Client and Offering, so a double click or a
-- retry finds the open Purchase instead of raising a second invoice.
CREATE UNIQUE INDEX purchase_one_open ON purchase (person_id, offering) WHERE state IN ('invoicing', 'invoiced');
CREATE INDEX purchase_person ON purchase (person_id, inserted_at);
CREATE INDEX purchase_invoiced ON purchase (state, updated_at) WHERE state = 'invoiced';

-- Migration: 20261020130000_create_notation_clause.sql
-- Per-Notation custom prose, retained in render order with its author.
CREATE TABLE notation_clause (
    id UUID PRIMARY KEY,
    notation_id UUID NOT NULL REFERENCES notation(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    body_markdown TEXT NOT NULL,
    authored_by_person_id UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX notation_clause_notation ON notation_clause (notation_id, position, id);

-- Migration: 20261021010000_create_attestation.sql
CREATE TABLE attestation (
    id UUID PRIMARY KEY,
    notation_id UUID NOT NULL REFERENCES notation(id) ON DELETE RESTRICT,
    chain TEXT NOT NULL,
    sha256 TEXT NOT NULL,
    status TEXT NOT NULL,
    pda TEXT,
    tx_signature TEXT,
    firm_wallet TEXT,
    client_wallet TEXT,
    recorded_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

-- Migration: 20261021130000_create_social_account_selection.sql
-- A saved destination has no credentials or publishing authority.
CREATE TABLE social_account_selection (
    id TEXT PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    brand_key TEXT NOT NULL,
    provider TEXT NOT NULL CHECK (provider IN ('facebook', 'instagram', 'threads', 'youtube', 'linkedin', 'x', 'tiktok')),
    provider_account_id TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (brand_key, firm_id) REFERENCES brand(brand_key, firm_id),
    UNIQUE (brand_key, provider)
);

-- Migration: 20261021140000_create_project_records.sql
-- Project-scoped records and a client Entity's playbooks, mirrored from
-- SurrealDB under their record UUIDs.
CREATE TABLE project_module (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    module TEXT NOT NULL CHECK (module IN ('litigation', 'cap_table', 'estate', 'deadlines')),
    enabled_at TIMESTAMPTZ NOT NULL,
    enabled_by_person_id UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (project_id, module)
);

CREATE TABLE statutory_deadline (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    trigger_on DATE NOT NULL,
    due_on DATE NOT NULL,
    statute TEXT NOT NULL,
    source TEXT NOT NULL,
    status TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (project_id, kind, trigger_on, source)
);

CREATE TABLE testimonial (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    person_id UUID NOT NULL REFERENCES person(id),
    quote TEXT NOT NULL,
    attribution_label TEXT,
    consented_at TIMESTAMPTZ,
    published_at TIMESTAMPTZ,
    display_order INTEGER NOT NULL DEFAULT 0,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (project_id, person_id, quote)
);

CREATE TABLE playbook (
    id UUID PRIMARY KEY,
    entity_id UUID NOT NULL REFERENCES entity(id),
    name TEXT NOT NULL,
    positions JSONB,
    active BOOLEAN NOT NULL DEFAULT true,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (entity_id, name)
);

-- Migration: 20261021143000_create_notation_inputs.sql
-- A Notation's ordered intake sources and a Project's unrun Notation drafts,
-- mirrored from SurrealDB under their record UUIDs. A source names its
-- Communication, never a copy of the message.
CREATE TABLE notation_source (
    id UUID PRIMARY KEY,
    notation_id UUID NOT NULL REFERENCES notation(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    communication_id UUID REFERENCES communication(id),
    source_ref TEXT,
    position INTEGER NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (notation_id, position)
);

CREATE INDEX notation_source_communication ON notation_source (communication_id);

CREATE TABLE notation_draft (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    slug TEXT NOT NULL,
    title TEXT NOT NULL,
    source TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX notation_draft_project ON notation_draft (project_id);

-- Migration: 20261021150000_create_git_access.sql
-- Tracked Git repositories and Git access tokens, mirrored from SurrealDB
-- under their record UUIDs. A token is held only as its SHA-256 hash.
CREATE TABLE git_repository (
    id UUID PRIMARY KEY,
    remote_hash TEXT NOT NULL UNIQUE,
    last_commit_sha TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE git_access_token (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    project_id UUID REFERENCES project(id) ON DELETE CASCADE,
    token_hash TEXT NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
    scope TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

-- Migration: 20261021160000_create_mirror_backfill.sql
-- Operator runs that copy SurrealDB rows the PostgreSQL write mirror never
-- saw, in bounded batches. Born in PostgreSQL. A run resumes by its id; each
-- mirror group's checkpoint records the batches written, and a failure names
-- its row by table and UUID only, with a sanitized reason.
CREATE TABLE mirror_backfill_run (
    id UUID PRIMARY KEY,
    batch_size INTEGER NOT NULL CHECK (batch_size > 0),
    status TEXT NOT NULL CHECK (status IN ('running', 'completed')),
    completed_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((status = 'completed') = (completed_at IS NOT NULL))
);

CREATE TABLE mirror_backfill_checkpoint (
    run_id UUID NOT NULL REFERENCES mirror_backfill_run(id) ON DELETE CASCADE,
    mirror TEXT NOT NULL CHECK (mirror <> ''),
    batches INTEGER NOT NULL DEFAULT 0 CHECK (batches >= 0),
    applied INTEGER NOT NULL DEFAULT 0 CHECK (applied >= 0),
    failed INTEGER NOT NULL DEFAULT 0 CHECK (failed >= 0),
    completed_at TIMESTAMPTZ,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, mirror)
);

CREATE TABLE mirror_backfill_failure (
    id UUID PRIMARY KEY,
    run_id UUID NOT NULL REFERENCES mirror_backfill_run(id) ON DELETE CASCADE,
    mirror TEXT NOT NULL CHECK (mirror <> ''),
    row_table TEXT NOT NULL CHECK (row_table <> ''),
    row_id TEXT,
    reason TEXT NOT NULL CHECK (reason <> ''),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX mirror_backfill_failure_run ON mirror_backfill_failure (run_id, mirror);

-- Migration: 20261021170000_create_blog_video.sql
CREATE TABLE blog_video (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    brand_key TEXT NOT NULL REFERENCES brand(brand_key),
    object_key TEXT NOT NULL UNIQUE,
    width BIGINT NOT NULL CHECK (width > 0),
    height BIGINT NOT NULL CHECK (height > 0),
    orientation TEXT NOT NULL CHECK (orientation IN ('vertical', 'landscape', 'square')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261022120000_create_source_domain_records.sql
-- Full-row PostgreSQL destinations for persistent Surreal source records.

-- Direct record links retain UUIDs; polymorphic links and relation endpoints retain table tags as JSONB.

-- These link columns have no PostgreSQL FK so source orphans remain importable and are reported separately.

CREATE TABLE "authority_use" (
    "authority_id" UUID NOT NULL,
    "disposition" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "position" TEXT NOT NULL,
    "project_id" UUID NOT NULL,
    "role" TEXT,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "cap_table_holding" (
    "holder_id" JSONB NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "project_id" UUID NOT NULL,
    "share_class" TEXT NOT NULL,
    "shares" BIGINT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "vesting_note" TEXT
);

CREATE TABLE "case" (
    "caption" TEXT NOT NULL,
    "docket_number" TEXT,
    "forum" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "judge" TEXT,
    "jurisdiction" TEXT,
    "posture" TEXT NOT NULL,
    "project_id" UUID NOT NULL,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "case_docket_entry" (
    "case_id" UUID NOT NULL,
    "document_asset_id" UUID,
    "entry_number" TEXT NOT NULL,
    "filed_or_served_on" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "integrity_checked_at" TIMESTAMPTZ,
    "integrity_matched" BOOLEAN,
    "integrity_source_sha256_hex" TEXT,
    "kind" TEXT NOT NULL,
    "notation_id" UUID,
    "party" TEXT,
    "scheduled_on" TIMESTAMPTZ,
    "stamp_case_number" TEXT,
    "stamp_entry_number" TEXT,
    "stamp_filed_on" TEXT,
    "supersedes" UUID,
    "title" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "citation" (
    "authority_use_id" UUID NOT NULL,
    "draft_pin" JSONB NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "quote" TEXT NOT NULL,
    "source_pin" JSONB NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "why" TEXT NOT NULL
);

CREATE TABLE "contract_review" (
    "asset_id" UUID,
    "findings" JSONB NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notation_id" UUID NOT NULL,
    "playbook_id" UUID NOT NULL,
    "risk_summary" TEXT,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "deployment_secret_change" (
    "actor_id" TEXT NOT NULL,
    "ciphertext" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "key" TEXT NOT NULL,
    "kms_key_version" TEXT NOT NULL,
    "request_id" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "wrapped_key" TEXT NOT NULL
);

CREATE TABLE "disclosure" (
    "entity_id" UUID,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "kind" TEXT NOT NULL,
    "project_id" UUID,
    "summary" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "discovery_item" (
    "discovery_request_id" UUID NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "item_number" BIGINT NOT NULL,
    "objections" TEXT,
    "request_text" TEXT NOT NULL,
    "response_text" TEXT,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "discovery_request" (
    "case_id" UUID NOT NULL,
    "device" TEXT NOT NULL,
    "docket_entry_id" UUID,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "propounding_party" TEXT NOT NULL,
    "responding_party" TEXT NOT NULL,
    "responses_due_on" TEXT,
    "served_on" TEXT,
    "set_number" BIGINT NOT NULL,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "document_comment" (
    "anchor_end" BIGINT NOT NULL,
    "anchor_start" BIGINT NOT NULL,
    "body" TEXT NOT NULL,
    "communication_id" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "person_id" UUID NOT NULL,
    "quoted_text" TEXT NOT NULL,
    "resolved" BOOLEAN NOT NULL,
    "review_document_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "efiling_transactions" (
    "accepted_on" TEXT,
    "case_number" TEXT NOT NULL,
    "conformed_document_id" UUID,
    "court" TEXT NOT NULL,
    "efsp" TEXT NOT NULL,
    "filed_on" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "needs_entered_order" BOOLEAN NOT NULL,
    "note" TEXT NOT NULL,
    "project_id" UUID NOT NULL,
    "status" TEXT NOT NULL,
    "submitted_document_id" UUID,
    "transaction_id" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "estate_asset" (
    "category" TEXT NOT NULL,
    "description" TEXT NOT NULL,
    "funding_state" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "note" TEXT,
    "passes_by" TEXT NOT NULL,
    "project_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "expunge_record" (
    "authorized_by_person_id" UUID NOT NULL,
    "category" TEXT NOT NULL,
    "head_after" TEXT,
    "head_before" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "note" TEXT,
    "path" TEXT NOT NULL,
    "project_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "expunge_request" (
    "asset_id" UUID NOT NULL,
    "expunge_record_id" UUID,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "note" TEXT,
    "project_id" UUID NOT NULL,
    "requested_by_person_id" UUID NOT NULL,
    "resolved_by_person_id" UUID,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "fiduciary_role" (
    "fiduciary_id" JSONB NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notation_id" UUID,
    "project_id" UUID NOT NULL,
    "role" TEXT NOT NULL,
    "successor_order" BIGINT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "filing" (
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "kind" TEXT NOT NULL,
    "notation_id" UUID NOT NULL,
    "office" TEXT NOT NULL,
    "reference" TEXT,
    "submitted_at" TIMESTAMPTZ NOT NULL,
    "summary" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "finance_aggregate" (
    "computed_at" TIMESTAMPTZ NOT NULL,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "parameters" JSONB NOT NULL,
    "project_id" UUID NOT NULL,
    "report_json" TEXT NOT NULL,
    "run_id" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "firm_anchor" (
    "entity_id" JSONB NOT NULL,
    "id" TEXT NOT NULL,
    "id_kind" TEXT NOT NULL CHECK ("id_kind" IN ('string', 'uuid')),
    PRIMARY KEY ("id_kind", "id")
);

CREATE TABLE "iolta_account" (
    "balance_cents" BIGINT NOT NULL,
    "currency" TEXT NOT NULL,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "jurisdiction_id" UUID NOT NULL,
    "mirrored_at" TIMESTAMPTZ,
    "name" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "xero_account_code" TEXT,
    "xero_account_id" TEXT NOT NULL
);

CREATE TABLE "iolta_allocation" (
    "amount_cents" BIGINT NOT NULL,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "invoice_reference" TEXT NOT NULL,
    "occurred_at" TIMESTAMPTZ NOT NULL,
    "project_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "withdrawal_id" TEXT NOT NULL,
    "xero_invoice_id" TEXT NOT NULL
);

CREATE TABLE "iolta_withdrawal" (
    "currency" TEXT NOT NULL,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "jurisdiction_id" UUID NOT NULL,
    "occurred_at" TIMESTAMPTZ NOT NULL,
    "total_cents" BIGINT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "xero_transaction_id" TEXT NOT NULL
);

CREATE TABLE "notarization" (
    "asset_id" UUID,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notarized_at" TIMESTAMPTZ,
    "notary_person_id" UUID,
    "notation_id" UUID NOT NULL,
    "provider" TEXT NOT NULL,
    "provider_id" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "notation_document" (
    "current_version_id" UUID,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notation_id" UUID NOT NULL,
    "original_asset_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "notation_document_comment" (
    "anchor" TEXT NOT NULL,
    "body" TEXT NOT NULL,
    "decision" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "person_id" UUID NOT NULL,
    "resolved" BOOLEAN NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "version_id" UUID NOT NULL
);

CREATE TABLE "notation_document_version" (
    "anchor_manifest_asset_id" UUID NOT NULL,
    "authored_by_person_id" UUID NOT NULL,
    "document_id" UUID NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "markdown_asset_id" UUID NOT NULL,
    "parent_version_id" UUID,
    "parser_version" TEXT NOT NULL,
    "schema_version" BIGINT NOT NULL,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "notation_meter_entry" (
    "currency" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notation_id" UUID,
    "package_id" UUID,
    "project_id" UUID NOT NULL,
    "quantity" BIGINT NOT NULL,
    "rate_id" UUID NOT NULL,
    "state" TEXT NOT NULL,
    "unit_amount_cents" BIGINT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "relationship" (
    "confidence_pct" BIGINT NOT NULL,
    "detail" TEXT,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "kind" TEXT NOT NULL,
    "source_id" JSONB,
    "source_kind" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "in" JSONB NOT NULL,
    "out" JSONB NOT NULL
);

CREATE TABLE "review_document" (
    "body_html" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "kind" TEXT NOT NULL,
    "notation_id" UUID NOT NULL,
    "status" TEXT NOT NULL,
    "title" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "signature" (
    "completed_signer_roles" JSONB,
    "field" TEXT,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "notation_id" UUID NOT NULL,
    "provider" TEXT NOT NULL,
    "provider_id" TEXT NOT NULL,
    "signed_at" TIMESTAMPTZ,
    "signer_person_id" UUID,
    "state" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

CREATE TABLE "social_oauth_attempt" (
    "actor_person_id" UUID NOT NULL,
    "brand_key" TEXT NOT NULL,
    "consumed_at" TIMESTAMPTZ,
    "expires_at" TIMESTAMPTZ NOT NULL,
    "firm_id" UUID NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "instagram_account_id" TEXT,
    "pkce_verifier" TEXT NOT NULL,
    "provider" TEXT NOT NULL,
    "provider_account_id" TEXT,
    "state_hash" TEXT NOT NULL
);

CREATE TABLE "verification" (
    "citation_id" UUID NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "revision_sha" TEXT NOT NULL,
    "status_citation" TEXT NOT NULL,
    "status_proposition" TEXT NOT NULL,
    "status_quote" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "verifier_person_id" UUID NOT NULL
);

CREATE TABLE "visitor_route_count" (
    "bucket_date" TIMESTAMPTZ NOT NULL,
    "country_code" TEXT NOT NULL,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "locale" TEXT NOT NULL,
    "route_pattern" TEXT NOT NULL,
    "source" TEXT NOT NULL,
    "status_class" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "visits" BIGINT NOT NULL
);

CREATE TABLE "xero_invoice" (
    "amount_cents" BIGINT NOT NULL,
    "amount_paid_cents" BIGINT NOT NULL,
    "currency" TEXT NOT NULL,
    "due_at" TIMESTAMPTZ,
    "id" TEXT NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "issued_at" TIMESTAMPTZ NOT NULL,
    "project_id" UUID NOT NULL,
    "reference" TEXT NOT NULL,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL,
    "xero_invoice_id" TEXT NOT NULL
);

-- Migration: 20261022140000_create_dbos_workflow_request.sql
-- Durable application-owned request identity for authenticated DBOS ingress.
-- The engine's global workflow ID is reserved for one typed request forever;
-- retries may reuse that request, while a different payload is rejected.
CREATE TABLE dbos_workflow_request (
    workflow_id TEXT PRIMARY KEY,
    workflow_name TEXT NOT NULL,
    request_fingerprint BYTEA NOT NULL CHECK (octet_length(request_fingerprint) = 32),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261022200000_add_tenancy_authority_constraints.sql
-- Keep PostgreSQL's write authority within the invariants already enforced by
-- SurrealDB. Index creation is intentionally fail-closed if imported rows
-- contain collisions; operators must resolve those rows before cutover.
DO $$
DECLARE
    firm_entity_groups BIGINT;
    brand_name_groups BIGINT;
    invalid_font_licences BIGINT;
BEGIN
    SELECT count(*) INTO firm_entity_groups FROM (
        SELECT entity_id FROM firm WHERE entity_id IS NOT NULL
        GROUP BY entity_id HAVING count(*) > 1
    ) collisions;
    SELECT count(*) INTO brand_name_groups FROM (
        SELECT name FROM brand GROUP BY name HAVING count(*) > 1
    ) collisions;
    SELECT count(*) INTO invalid_font_licences FROM brand
        WHERE font_licence IS NOT NULL AND font_licence NOT IN ('OFL-1.1', 'Apache-2.0', 'UFL-1.0');
    IF firm_entity_groups > 0 OR brand_name_groups > 0 OR invalid_font_licences > 0 THEN
        RAISE EXCEPTION 'tenancy constraint preflight failed: firm entity duplicate groups %, brand name duplicate groups %, invalid font licence rows %',
            firm_entity_groups, brand_name_groups, invalid_font_licences;
    END IF;
END $$;
CREATE UNIQUE INDEX firm_entity ON firm (entity_id) WHERE entity_id IS NOT NULL;
CREATE UNIQUE INDEX brand_name ON brand (name);
ALTER TABLE brand ADD CONSTRAINT brand_font_licence_check CHECK (font_licence IS NULL OR font_licence IN ('OFL-1.1', 'Apache-2.0', 'UFL-1.0'));

-- Migration: 20261022210000_enforce_project_code.sql
-- Project routes, repository bindings and document prefixes share this coordinate.
-- Keep the source's READONLY and reserved-route rules in the database itself.
ALTER TABLE project ADD CONSTRAINT project_code_reserved CHECK (code NOT IN ('new', 'closed'));

CREATE FUNCTION project_code_immutable() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.code IS DISTINCT FROM OLD.code THEN
        RAISE EXCEPTION 'Project code is immutable'
            USING ERRCODE = '23514', CONSTRAINT = 'project_code_immutable';
    END IF;
    RETURN NEW;
END $$;

CREATE TRIGGER project_code_immutable BEFORE UPDATE OF code ON project
    FOR EACH ROW EXECUTE FUNCTION project_code_immutable();

-- Migration: 20261025120000_add_project_deadline_title.sql
-- A Deadline's short title: what is due. NULL for rows written before titles existed.
ALTER TABLE project_deadlines ADD COLUMN title TEXT CHECK (title IS NULL OR length(btrim(title)) BETWEEN 1 AND 200);

-- Migration: 20261026120000_add_deadline_calendar_sequence.sql
ALTER TABLE project_deadlines ADD COLUMN calendar_sequence BIGINT CHECK (calendar_sequence IS NULL OR calendar_sequence BETWEEN 0 AND 2147483647);

-- Migration: 20261026130000_add_deadline_description.sql
ALTER TABLE project_deadlines ADD COLUMN description TEXT;

-- Migration: 20261027120000_add_project_calendar_and_booking_url.sql
-- A Project's shared Google Calendar id and its client booking link. NULL until recorded.
ALTER TABLE project ADD COLUMN calendar_id TEXT;
ALTER TABLE project ADD COLUMN booking_url TEXT;

-- Migration: 20261029010000_add_communication_receipts.sql
ALTER TABLE communication ADD COLUMN counterparty_role TEXT CHECK (counterparty_role IN ('opposing_counsel', 'client', 'court', 'other'));
ALTER TABLE communication ADD COLUMN acknowledges UUID REFERENCES communication(id) ON DELETE SET NULL;
CREATE INDEX communication_acknowledges ON communication (project_id, acknowledges);

-- Migration: 20261030010000_add_template_firm.sql
-- A Firm Library version: the Firm whose library repository the Template was synced from.
ALTER TABLE template ADD COLUMN firm_id UUID REFERENCES firm(id);
ALTER TABLE template ADD CONSTRAINT template_one_scope CHECK (project_id IS NULL OR firm_id IS NULL);

-- Migration: 20261030020000_add_asset_evidence.sql
-- The exhibit metadata the matter page's evidence index reads (LAW-185):
-- `{ dated_at, source, confidence, supports }` as a JSON object. NULL for
-- rows written before exhibits carried provenance; the shape is
-- `store::documents::Evidence`, validated before the write.
ALTER TABLE asset ADD COLUMN evidence JSONB;

-- Migration: 20261030030000_create_inbox_message_asset.sql
-- SurrealDB remains the write authority; Inbox rows are opt-in mirrors.
CREATE TABLE inbox_message_asset (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    message_id UUID NOT NULL REFERENCES message(id),
    asset_id UUID NOT NULL REFERENCES asset(id),
    filename TEXT NOT NULL,
    position INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT inbox_message_asset_key UNIQUE (message_id, sha256)
);
CREATE INDEX inbox_message_asset_message ON inbox_message_asset (message_id);

CREATE TRIGGER inbox_message_asset_immutable
    BEFORE UPDATE OR DELETE ON inbox_message_asset
    FOR EACH ROW EXECUTE FUNCTION reject_inbox_audit_mutation();

-- Migration: 20261030120000_create_project_task.sql
-- Net-new matter work tracking: assignable Project tasks with audited state
-- transitions. A Task is work someone does, with a workflow state; it is not a
-- Deadline (a docket obligation the date binds). See docs/glossary/task.md.
-- PostgreSQL-native, following the project_costs pattern: retained rows,
-- trigger-enforced audit events, immutable event log.
--
-- The composite foreign key below pins an assignee to a Person who already
-- holds a participation row on the same Project. A UNIQUE (project_id,
-- person_id) index is required for it, in the FK's column order.
CREATE UNIQUE INDEX person_project_role_project_person
    ON person_project_role (project_id, person_id);

CREATE TABLE project_task (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    title TEXT NOT NULL CHECK (length(btrim(title)) BETWEEN 1 AND 300),
    body TEXT CHECK (body IS NULL OR length(btrim(body)) BETWEEN 1 AND 2000),
    assignee_id UUID,
    due_on DATE,
    state TEXT NOT NULL CHECK (state IN ('todo', 'in_progress', 'done')),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (project_id, assignee_id)
        REFERENCES person_project_role (project_id, person_id)
);
CREATE INDEX project_task_project ON project_task (project_id, state, due_on, id);
CREATE INDEX project_task_assignee ON project_task (assignee_id);

CREATE TABLE project_task_events (
    id UUID PRIMARY KEY,
    project_task_id UUID NOT NULL REFERENCES project_task(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    event_kind TEXT NOT NULL CHECK (event_kind IN ('created', 'assignee_changed', 'state_changed')),
    before_state JSONB,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX project_task_events_task_time ON project_task_events (project_task_id, occurred_at, id);

CREATE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project tasks are retained; a state transition, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('assignee_changed', 'state_changed') THEN
        RAISE EXCEPTION 'Project task updates require an actor and audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_task_audit_update
    BEFORE UPDATE OR DELETE ON project_task
    FOR EACH ROW EXECUTE FUNCTION enforce_project_task_audit();

CREATE FUNCTION record_project_task_creation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
BEGIN
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    IF actor_id IS NULL OR current_setting('navigator.project_task_event_kind', true) IS DISTINCT FROM 'created' THEN
        RAISE EXCEPTION 'Project task creation requires an actor and audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,'created',NULL,to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_task_audit_create
    AFTER INSERT ON project_task
    FOR EACH ROW EXECUTE FUNCTION record_project_task_creation();

CREATE FUNCTION reject_project_task_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Project task audit events are immutable';
END;
$$;
CREATE TRIGGER project_task_events_immutable
    BEFORE UPDATE OR DELETE ON project_task_events
    FOR EACH ROW EXECUTE FUNCTION reject_project_task_event_mutation();

-- Migration: 20261030130000_create_person_phone.sql
-- Full-row PostgreSQL destination for the `person_phone` source table.

-- Direct record links retain UUIDs. This link column has no PostgreSQL FK so
-- source orphans remain importable and are reported separately.

CREATE TABLE "person_phone" (
    "id" UUID NOT NULL PRIMARY KEY,
    "e164" TEXT NOT NULL,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "is_primary" BOOLEAN NOT NULL,
    "label" TEXT NOT NULL,
    "person_id" UUID NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);

-- Migration: 20261031010000_create_navigator_graph.sql
-- The Apache AGE relationship graph, projected from the relational mirrors.
--
-- `CREATE EXTENSION age` normally runs earlier, in the superuser init path
-- (k8s/postgres/access/roles.sql); this migration owns the graph itself so the
-- migration login owns every graph object. Environments that apply the
-- canonical schema directly with no privileged init step (CI fixtures, scratch
-- databases) bootstrap the extension in the block below under IF-NOT-EXISTS
-- semantics: a no-op when the init path already created it, and a loud
-- permission error for a non-superuser login when the init path never ran.
-- The loader helpers are the only
-- Cypher entry points for backfill batches: AGE's three-argument cypher()
-- accepts a bound parameter only as a bare Param node, so each helper takes
-- one JSON text payload, parses it into an agtype once, and passes it as a
-- PL/pgSQL variable — which the engine substitutes as exactly that Param.
-- The Cypher in each branch is a fixed dollar-quoted constant: no value ever
-- becomes query text.

-- The extension bootstrap lives in a DO block because the canonical-SQL
-- parser tracks procedural blocks as opaque and every bare statement it does
-- not know is rejected; the guard follows for the same reason.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'age') THEN
        CREATE EXTENSION age;
    END IF;
END
$$;

-- The guard lives in a DO block because the canonical-SQL parser tracks
-- procedural blocks as opaque and every bare statement it does not know
-- is rejected; the migration login owns the graph either way.
DO $$
DECLARE
    graph_id oid;
    label text;
BEGIN
    SELECT graphid INTO graph_id
    FROM ag_catalog.ag_graph WHERE ag_catalog.ag_graph.name = 'navigator_graph';
    IF graph_id IS NULL THEN
        PERFORM ag_catalog.create_graph('navigator_graph');
        graph_id := (
            SELECT graphid FROM ag_catalog.ag_graph
            WHERE ag_catalog.ag_graph.name = 'navigator_graph'
        );
    END IF;
    -- Every label exists before any load: validation and the property
    -- indexes read the label tables even when a family has no rows yet,
    -- and a label created lazily by the first batch would not exist on an
    -- empty projection.
    FOREACH label IN ARRAY ARRAY['Person', 'Entity', 'Project', 'Firm'] LOOP
        IF NOT EXISTS (
            SELECT 1 FROM ag_catalog.ag_label
            WHERE ag_catalog.ag_label.graph = graph_id AND ag_catalog.ag_label.name = label
        ) THEN
            PERFORM ag_catalog.create_vlabel('navigator_graph', label::cstring);
        END IF;
    END LOOP;
    FOREACH label IN ARRAY ARRAY[
        'HAS_ROLE', 'RELATIONSHIP', 'WORKS_ON', 'MEMBER_OF', 'HANDLES'
    ] LOOP
        IF NOT EXISTS (
            SELECT 1 FROM ag_catalog.ag_label
            WHERE ag_catalog.ag_label.graph = graph_id AND ag_catalog.ag_label.name = label
        ) THEN
            PERFORM ag_catalog.create_elabel('navigator_graph', label::cstring);
        END IF;
    END LOOP;
END
$$;

-- Runtime read access: cypher() executes as the calling login, so the app
-- needs USAGE on the graph's schema and SELECT on its label tables; writes
-- stay with the migration login through the loader helpers. The grant is
-- guarded because environments that apply the canonical schema directly
-- (CI fixtures) have no navigator_app role to grant to, and skipped when the
-- role is absent rather than failing the schema application.
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'navigator_app') THEN
        GRANT USAGE ON SCHEMA navigator_graph TO navigator_app;
        GRANT SELECT ON ALL TABLES IN SCHEMA navigator_graph TO navigator_app;
        ALTER DEFAULT PRIVILEGES FOR ROLE navigator_owner IN SCHEMA navigator_graph
            GRANT SELECT ON TABLES TO navigator_app;
    END IF;
END
$$;

-- Vertex batches. `kind` selects the fixed label; ids are the Surreal record
-- UUIDs, so relationship source_id chains and mirror parity stay traceable.
CREATE OR REPLACE FUNCTION graph_load_vertices(kind text, rows text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := rows::agtype;
BEGIN
    IF kind = 'person' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            CREATE (:Person {id: row.id, name: row.name})
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'entity' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            CREATE (:Entity {id: row.id, name: row.name})
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'project' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            CREATE (:Project {id: row.id, name: row.name})
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'firm' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            CREATE (:Firm {id: row.id, name: row.name})
        $Q$, payload) AS (v agtype);
    ELSE
        RAISE EXCEPTION 'unknown graph vertex kind %', kind;
    END IF;
END
$fn$;

-- Edge batches. Endpoints match by vertex id, so a batch may reference
-- vertices loaded in an earlier batch of the same transaction.
CREATE OR REPLACE FUNCTION graph_load_edges(kind text, rows text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := rows::agtype;
BEGIN
    IF kind = 'has_role' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            MATCH (a), (b) WHERE a.id = row.from_id AND b.id = row.to_id
            CREATE (a)-[:HAS_ROLE {role: row.role}]->(b)
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'relationship' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            MATCH (a), (b) WHERE a.id = row.from_id AND b.id = row.to_id
            CREATE (a)-[:RELATIONSHIP {kind: row.kind, confidence_pct: row.confidence_pct,
                                       source_kind: row.source_kind, source_id: row.source_id,
                                       detail: row.detail}]->(b)
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'works_on' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            MATCH (a), (b) WHERE a.id = row.from_id AND b.id = row.to_id
            CREATE (a)-[:WORKS_ON {role: row.role}]->(b)
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'member_of' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            MATCH (a), (b) WHERE a.id = row.from_id AND b.id = row.to_id
            CREATE (a)-[:MEMBER_OF]->(b)
        $Q$, payload) AS (v agtype);
    ELSIF kind = 'handles' THEN
        RETURN QUERY
        SELECT * FROM cypher('navigator_graph', $Q$
            UNWIND $rows AS row
            MATCH (a), (b) WHERE a.id = row.from_id AND b.id = row.to_id
            CREATE (a)-[:HANDLES]->(b)
        $Q$, payload) AS (v agtype);
    ELSE
        RAISE EXCEPTION 'unknown graph edge kind %', kind;
    END IF;
END
$fn$;

-- Full projection rebuild: the graph arm clears and reloads inside one
-- transaction, so a run leaves either the old graph or the new one.
CREATE OR REPLACE FUNCTION graph_clear_navigator()
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$ MATCH (n) DETACH DELETE n $Q$)
        AS (v agtype);
END
$fn$;

-- One frontier hop of the conflict walk, both conflict edge types. AGE 1.6.0
-- rejects multi-type edge patterns (`[:RELATIONSHIP|HAS_ROLE]`), so each type
-- is its own fixed query and the results union in PL/pgSQL; the frontier
-- arrives as a bound parameter (an agtype object with a `frontier` id array),
-- never as query text.
CREATE OR REPLACE FUNCTION graph_conflict_frontier(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := frontier::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r))}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r))}
    $Q$, payload) AS (edge agtype);
END
$fn$;

-- The bounded conflict walk: every conflict edge within 3 hops of the anchors,
-- expanded one frontier at a time exactly as the Surreal conflict traversal is
-- (store/src/conflicts.rs `MAX_HOPS` = 3; keep the two bounds in step). The
-- unrestricted variable-length walk is not used here: it would cross
-- participation edges (WORKS_ON, MEMBER_OF, HANDLES) that Surreal's walk never
-- follows, so the graph arm's parity check would disagree with the source
-- engine. Cross-hop duplicates are deduplicated by the caller.
CREATE OR REPLACE FUNCTION graph_conflict_edges(anchors text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    frontier jsonb := anchors::jsonb;
    round_edges jsonb;
    all_edges jsonb := '[]'::jsonb;
    visited jsonb := anchors::jsonb;
BEGIN
    FOR hop IN 1..3 LOOP
        EXIT WHEN jsonb_array_length(frontier) = 0;
        SELECT coalesce(jsonb_agg(DISTINCT edge), '[]'::jsonb)
        INTO round_edges
        FROM (
            SELECT (edge::text)::jsonb AS edge
            FROM graph_conflict_frontier('{"frontier": ' || frontier::text || '}') AS edge
        ) rounds;
        all_edges := all_edges || round_edges;
        -- An edge matched in an earlier hop can be matched again from its
        -- far side in a later hop (the frontier matcher is undirected), so
        -- dedup the accumulator, not just each round.
        SELECT coalesce(jsonb_agg(DISTINCT edge), '[]'::jsonb)
        INTO all_edges
        FROM jsonb_array_elements(all_edges) AS edge;
        -- Expand only unvisited endpoints: re-seeding the frontier with
        -- both endpoints of every found edge re-matched the same edge
        -- from its far side and accumulated duplicate rows per hop.
        SELECT coalesce(jsonb_agg(DISTINCT endpoint), '[]'::jsonb)
        INTO frontier
        FROM (
            SELECT edge->>'from_id' AS endpoint
            FROM jsonb_array_elements(round_edges) AS edge
            UNION
            SELECT edge->>'to_id'
            FROM jsonb_array_elements(round_edges) AS edge
        ) endpoints
        WHERE NOT visited ? endpoint;
        visited := visited || frontier;
    END LOOP;
    RETURN QUERY
    SELECT (edge::text)::agtype
    FROM jsonb_array_elements(all_edges) AS edge;
END
$fn$;

-- Loaders are the migration login's write path; the runtime login runs
-- read-only Cypher of its own and never executes these.
REVOKE EXECUTE ON FUNCTION graph_load_vertices(text, text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_load_edges(text, text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_clear_navigator() FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_conflict_frontier(text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_conflict_edges(text) FROM PUBLIC;

-- Migration: 20261031020000_create_graph_view_readers.sql
-- Read-only reader functions for the graph views: bounded neighborhood
-- expansion (project, lawyer) and the firm-to-firm aggregation. These are
-- the Cypher entry points for the graph REST endpoints, the same pattern
-- as the conflict readers in 20261031010000_create_navigator_graph.sql:
-- each helper takes one JSON text payload, parses it into an agtype once,
-- and passes it as a PL/pgSQL variable. The Cypher in each branch is a
-- fixed dollar-quoted constant: no value ever becomes query text.
--
-- AGE 1.6.0 constraints honored here (docs/age-cypher-parity-probe.md):
-- no multi-type edge patterns — every label is matched in its own query,
-- hop by hop; no order-by on a Cypher alias (ordering happens SQL-side or
-- in Rust); `id(e)`/`label(n)` rather than property access.

-- The seed vertex for a view: id, label, and name. An absent vertex means
-- the graph projection has not been run yet — callers render an empty
-- neighborhood, not an error.
CREATE OR REPLACE FUNCTION graph_view_seed(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := seed::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)
        WHERE n.id = $seed
        RETURN DISTINCT {id: n.id, label: label(n), name: n.name}
    $Q$, payload) AS (vertex agtype);
END
$fn$;

-- Hop 1 of the project view: everything hanging directly off the project
-- vertex — the parties (WORKS_ON, undirected) and the firms whose members
-- participate on it (HANDLES, directed at the project).
CREATE OR REPLACE FUNCTION graph_project_attach(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := seed::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:WORKS_ON]-(p:Project)
        WHERE p.id = $seed
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:HANDLES]->(p:Project)
        WHERE p.id = $seed
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HANDLES', kind: null, role: null,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$fn$;

-- Hops 2+ of the project view: one frontier step outward from the already
-- reached persons, entities, and firms. Only persons expand — relationships
-- and entity roles anchor on persons, and a firm's participation is already
-- materialized as its HANDLES edges. Because each hop passes its own
-- frontier, no vertex is expanded twice (same bounded walk as the conflict
-- readers).
CREATE OR REPLACE FUNCTION graph_project_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := frontier::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]->(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$fn$;

-- Every hop of the lawyer view: everything around the lawyer-person seed
-- and then one frontier step outward. Persons expand through their
-- relationships, entity roles, memberships, and participations; reached
-- projects and firms are endpoint-only (only persons expand — the project
-- view owns project-rooted neighborhoods).
CREATE OR REPLACE FUNCTION graph_lawyer_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := frontier::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]->(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:WORKS_ON]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$fn$;

-- The firm view: person-level edges aggregated up to firm-firm ties for the
-- seed firm. Every counterpart firm in a person's edge sits three hops away
-- (member -> person-level edge -> member's firm), so this is one aggregation
-- read, not a frontier walk — depth-independent by construction.
--
-- kind values mirror the lens a viewer reads: adversary (an adverse_to
-- relationship between members), co_counsel (members firm-side on the same
-- matter), of_counsel (any other cross-firm relationship between members),
-- client (a counterparty-firm member client-side on a matter this firm's
-- members participate firm-side). strength counts the distinct person-level edges
-- behind the tie.
CREATE OR REPLACE FUNCTION graph_firm_view(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := seed::agtype;
BEGIN
    -- Each arm returns plain grouping columns (AGE rejects a RETURN map that
    -- mixes grouping keys with aggregates) and the SELECT wraps them into one
    -- JSON map per tie. The `(x::text)::jsonb` round-trip re-homes an agtype
    -- value into the JSON object verbatim.
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'adversary',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.kind = 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'co_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE r.role <> 'client'
        MATCH (m2:Person)-[r2:WORKS_ON]->(p)
        MATCH (m2)-[:MEMBER_OF]->(fb:Firm)
        WHERE m2 <> a AND fb.id <> fa.id AND r2.role <> 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT p) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'of_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.kind <> 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'client',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE r.role <> 'client'
        MATCH (c:Person)-[r2:WORKS_ON]->(p)
        MATCH (c)-[:MEMBER_OF]->(fb:Firm)
        WHERE c <> a AND fb.id <> fa.id AND r2.role = 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT c) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
END
$fn$;

-- View readers are the runtime login's only graph entry points, like the
-- conflict readers before them: revoking PUBLIC and granting navigator_app
-- when the role exists (guarded, because role-less CI fixtures skip it).
REVOKE EXECUTE ON FUNCTION graph_view_seed(text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_project_attach(text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_project_expand(text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_lawyer_expand(text) FROM PUBLIC;
REVOKE EXECUTE ON FUNCTION graph_firm_view(text) FROM PUBLIC;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'navigator_app') THEN
        GRANT EXECUTE ON FUNCTION graph_view_seed(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_project_attach(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_project_expand(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_lawyer_expand(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_firm_view(text) TO navigator_app;
    END IF;
END
$$;

-- Migration: 20261031025000_graph_conflict_names_and_runtime_grants.sql
-- The conflict traversal's runtime read shape, and the runtime login's graph
-- access.
--
-- 1. `graph_conflict_frontier` projects each endpoint's `name` beside its id
--    and label. The conflict check prints the parties a finding reached by
--    name, and the Surreal traversal dereferenced names in the same round
--    trip (`store/src/conflicts.rs` `TRAVERSAL_FIELDS`); the AGE walk reads
--    the same shape, so an explanation never depends on which engine served
--    it. `store/src/conflicts.rs`'s neighborhood builds identical adjacency
--    and labels from either engine's rows. The body is the graph migration's
--    function verbatim plus the two name projections; the signature and
--    return type are unchanged, so `CREATE OR REPLACE` rewrites it in place.
--
-- 2. `graph_ensure_vertices` covers the case the wholesale projection
--    cannot: the runtime write path records an edge whose endpoints may
--    have been minted after the last projection rebuild — the intake walk
--    creates a person and immediately records a relationship about them.
--    It reads back only what is already in the graph and creates at most
--    the endpoints of the one new edge, so the loader's CREATE stays safe.
--    `graph_load_vertices` and `graph_clear_navigator` stay with the
--    migration login: the projection rebuilds whole.
--
-- 3. The runtime login may execute the graph readers, the edge loader, and
--    the vertex-ensure the runtime write path needs. A conflict check on the
--    matter-open path runs as `navigator_app`, not as the migration login
--    that built the graph. Execute was revoked from PUBLIC by the graph's
--    own migration; these grants are the narrow re-grant, and they stay
--    guarded on the role's existence so a role-less schema apply skips them
--    unchanged. The catalog (`ag_catalog`) stays closed to the runtime
--    login; `cypher()` needs no catalog reads.
--
-- 4. The PostgreSQL-authoritative write path (the `age` engine authority)
--    inserts the relational source rows (`entity_role`, `relationship`)
--    and reads the endpoint names the vertex payload carries. The Surreal
--    engine path needs none of these: it writes through SurrealDB and
--    mirrors, as before.

CREATE OR REPLACE FUNCTION graph_conflict_frontier(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype := frontier::agtype;
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, from_id: startNode(r).id,
                         from_label: label(startNode(r)), from_name: startNode(r).name,
                         to_id: endNode(r).id,
                         to_label: label(endNode(r)), to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]-(x)
        WHERE a.id IN $frontier
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), from_name: startNode(r).name,
                         to_id: endNode(r).id,
                         to_label: label(endNode(r)), to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$fn$;

CREATE OR REPLACE FUNCTION graph_ensure_vertices(kind text, rows text)
RETURNS integer
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $fn$
DECLARE
    payload agtype;
    missing jsonb := '[]'::jsonb;
    source jsonb;
    vname text;
    found integer;
BEGIN
    IF kind NOT IN ('person', 'entity', 'project', 'firm') THEN
        RAISE EXCEPTION 'unknown vertex kind %', kind;
    END IF;
    -- The runtime wrapper posts {"rows": [...]}: the Cypher `$rows`
    -- parameter maps to that object key, matching graph_load_vertices.
    FOR source IN SELECT * FROM jsonb_array_elements(rows::jsonb->'rows') LOOP
        payload := jsonb_build_object('id', source->>'id')::text::agtype;
        SELECT count(*) INTO found FROM cypher('navigator_graph', $Q$
            MATCH (v) WHERE v.id = $id RETURN v LIMIT 1
        $Q$, payload) AS t(v agtype);
        IF found = 0 THEN
            -- The caller's name wins — it reads the row that minted the
            -- vertex before PostgreSQL's copy exists. The fallback is the
            -- relational row's own name; a row the table does not have
            -- (deleted between the edge write and this load) projects
            -- with no name, and the explanation falls back to the id
            -- until the next rebuild refreshes names.
            vname := source->>'name';
            IF vname IS NULL THEN
                EXECUTE format('SELECT name::text FROM %I WHERE id = ($1)::uuid', kind)
                    INTO vname USING source->>'id';
            END IF;
            missing := missing || jsonb_build_array(
                jsonb_build_object('id', source->>'id', 'name', vname));
        END IF;
    END LOOP;
    IF jsonb_array_length(missing) > 0 THEN
        PERFORM graph_load_vertices(
            kind, jsonb_build_object('rows', missing)::text);
    END IF;
    RETURN jsonb_array_length(missing);
END
$fn$;

DO $$
BEGIN
    IF EXISTS (SELECT FROM pg_roles WHERE rolname = 'navigator_app') THEN
        -- The conflict check's readers, and the loaders the runtime write
        -- path calls when it records one relationship or entity role.
        GRANT EXECUTE ON FUNCTION graph_conflict_frontier(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_conflict_edges(text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_load_edges(text, text) TO navigator_app;
        GRANT EXECUTE ON FUNCTION graph_ensure_vertices(text, text) TO navigator_app;
        -- The authoritative graph-table rows, and the names the vertex
        -- payload carries. No UPDATE, DELETE, or TRUNCATE: graph rows are
        -- append-only from the runtime's seat, and the mirror's
        -- reconciliation is retired at this cutover.
        GRANT SELECT, INSERT ON TABLE entity_role TO navigator_app;
        GRANT SELECT, INSERT ON TABLE "relationship" TO navigator_app;
        GRANT SELECT ON TABLE person, entity, project, firm TO navigator_app;
    END IF;
END
$$;

-- Migration: 20261031090000_extend_identity_systems.sql
-- The sender-identity vocabulary grows with the inbox: the social channels
-- Navigator ingests on (Meta's three surfaces, YouTube, and TikTok) can name
-- a Person's identity the same way GitHub or Slack already do, so the inbox
-- can resolve a sender instead of showing a bare provider id.
ALTER TABLE person_external_identity DROP CONSTRAINT person_external_identity_system_check;
ALTER TABLE person_external_identity ADD CONSTRAINT person_external_identity_system_check CHECK (system IN ('github', 'slack', 'docusign', 'google', 'linear', 'claude', 'chatgpt', 'notion', 'facebook', 'instagram', 'threads', 'youtube', 'tiktok'));

-- Migration: 20261031120000_add_project_onboarding_jurisdiction.sql
-- The jurisdiction an onboarding Notation's Clauses bind to. NULL until recorded.
ALTER TABLE project ADD COLUMN onboarding_jurisdiction TEXT;

-- Migration: 20261031130000_create_case_stage.sql
-- Firm-authored Case Stage vocabulary and audited per-matter transitions.
-- A Case Stage is where the matter sits in the Firm's own workflow; it is
-- distinct from project.status (the lifecycle: open/closed/archived) and
-- case.status (per-forum: open/stayed/closed). See docs/glossary/case-stage.md.
-- PostgreSQL-native, following the project_tasks pattern: a retained,
-- immutable history table whose writes the database itself polices.

CREATE TABLE stage_definition (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    label TEXT NOT NULL CHECK (length(btrim(label)) BETWEEN 1 AND 100),
    position INTEGER NOT NULL CHECK (position >= 0),
    case_type TEXT CHECK (case_type IS NULL OR length(btrim(case_type)) BETWEEN 1 AND 100),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    UNIQUE (firm_id, position)
);
CREATE INDEX stage_definition_firm ON stage_definition (firm_id, position);

-- The per-matter history: one append-only row per transition. The current
-- stage is the newest row; there is no mutable "current stage" column to
-- drift from the history.
CREATE TABLE stage_event (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    from_stage_id UUID REFERENCES stage_definition(id),
    to_stage_id UUID NOT NULL REFERENCES stage_definition(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    note TEXT CHECK (note IS NULL OR length(btrim(note)) BETWEEN 1 AND 500),
    occurred_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX stage_event_project_time ON stage_event (project_id, occurred_at, id);

-- Every write is validated where the data lives: the target (and origin) must
-- come from the matter Firm's own vocabulary, and the chain must continue
-- from the current stage. The advisory lock serializes concurrent transitions
-- on one matter so two writers cannot both read the same "current" stage.
CREATE FUNCTION enforce_stage_event_validity() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE project_firm UUID;
        current_stage UUID;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtext(NEW.project_id::text));
    SELECT firm_id INTO project_firm FROM project WHERE id = NEW.project_id;
    IF project_firm IS NULL THEN
        RAISE EXCEPTION 'A Case Stage transition requires a Project that belongs to a Firm';
    END IF;
    IF EXISTS (
        SELECT 1 FROM stage_definition d
        WHERE d.id = NEW.to_stage_id AND d.firm_id IS DISTINCT FROM project_firm
    ) OR (
        NEW.from_stage_id IS NOT NULL AND EXISTS (
            SELECT 1 FROM stage_definition d
            WHERE d.id = NEW.from_stage_id AND d.firm_id IS DISTINCT FROM project_firm
        )
    ) THEN
        RAISE EXCEPTION 'A Case Stage must come from the matter Firm''s own vocabulary';
    END IF;
    SELECT to_stage_id INTO current_stage FROM stage_event
    WHERE project_id = NEW.project_id
    ORDER BY occurred_at DESC, id DESC
    LIMIT 1;
    IF current_stage IS DISTINCT FROM NEW.from_stage_id THEN
        RAISE EXCEPTION 'A Case Stage transition must continue from the matter''s current stage';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER stage_event_validity
    BEFORE INSERT ON stage_event
    FOR EACH ROW EXECUTE FUNCTION enforce_stage_event_validity();

CREATE FUNCTION reject_stage_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Case Stage history is immutable; a new transition, never an edit';
END;
$$;
CREATE TRIGGER stage_event_immutable
    BEFORE UPDATE OR DELETE ON stage_event
    FOR EACH ROW EXECUTE FUNCTION reject_stage_event_mutation();

-- Migration: 20261031140000_add_message_process_state.sql
-- Inbox-process state: the route the classification layer assigned and when
-- a process run recorded it. NULL for messages that were never processed.
ALTER TABLE message ADD COLUMN route TEXT CHECK (route IS NULL OR route IN ('nef', 'claims_agent', 'chambers', 'other'));
ALTER TABLE message ADD COLUMN processed_at TEXT;

-- Migration: 20261031150000_add_project_cost_source_reference.sql
-- Where a Project Cost's money came from: `mercury::<transaction-id>` for
-- Mercury-sourced costs. NULL for costs recorded before source references
-- were required; new costs are validated at the store boundary.
ALTER TABLE project_costs ADD COLUMN source_reference TEXT;

-- Migration: 20261101000000_create_time_entry.sql
-- Attributed attorney time on a matter, with the hourly rate snapshotted at
-- creation so later fee-structure edits can never reprice captured work (the
-- notation_meter_entry precedent). Minutes are integers, money is integer
-- cents, never floats. A Time Entry is work done and priced; a Project Task
-- is work still to do. See docs/glossary/time-entry.md.
-- PostgreSQL-native, following the project_tasks pattern: retained rows,
-- trigger-enforced audit events, immutable event log.

CREATE TABLE time_entry (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    -- The attorney who performed the work: a Person already holding a
    -- participation row on the same Project, refused at the database too.
    attorney_id UUID NOT NULL,
    performed_on DATE NOT NULL,
    minutes INTEGER NOT NULL CHECK (minutes BETWEEN 1 AND 1440),
    description TEXT NOT NULL CHECK (length(btrim(description)) BETWEEN 1 AND 2000),
    billable BOOLEAN NOT NULL,
    -- Frozen at creation; a later rate edit never touches a captured entry.
    rate_cents_per_hour INTEGER NOT NULL CHECK (rate_cents_per_hour >= 0),
    source TEXT NOT NULL CHECK (source IN ('timer', 'manual')),
    billing_status TEXT NOT NULL CHECK (billing_status IN ('unbilled', 'invoiced', 'written_off')),
    xero_invoice_id TEXT,
    written_off_reason TEXT CHECK (written_off_reason IS NULL OR length(btrim(written_off_reason)) BETWEEN 1 AND 1000),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    FOREIGN KEY (project_id, attorney_id)
        REFERENCES person_project_role (project_id, person_id),
    CONSTRAINT time_entry_status_evidence CHECK (
        (billing_status = 'unbilled' AND xero_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'invoiced' AND xero_invoice_id IS NOT NULL AND written_off_reason IS NULL) OR (billing_status = 'written_off' AND xero_invoice_id IS NULL AND written_off_reason IS NOT NULL)
    )
);
CREATE INDEX time_entry_project ON time_entry (project_id, billing_status, performed_on, id);
CREATE INDEX time_entry_attorney ON time_entry (attorney_id);

CREATE TABLE time_entry_events (
    id UUID PRIMARY KEY,
    time_entry_id UUID NOT NULL REFERENCES time_entry(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    event_kind TEXT NOT NULL CHECK (event_kind IN ('created', 'invoiced', 'written_off')),
    before_state JSONB,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX time_entry_events_entry_time ON time_entry_events (time_entry_id, occurred_at, id);

CREATE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('invoiced', 'written_off') THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_audit_update
    BEFORE UPDATE OR DELETE ON time_entry
    FOR EACH ROW EXECUTE FUNCTION enforce_time_entry_audit();

CREATE FUNCTION record_time_entry_creation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
BEGIN
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    IF actor_id IS NULL OR current_setting('navigator.time_entry_event_kind', true) IS DISTINCT FROM 'created' THEN
        RAISE EXCEPTION 'Time entry creation requires an actor and audit event';
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,'created',NULL,to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_audit_create
    AFTER INSERT ON time_entry
    FOR EACH ROW EXECUTE FUNCTION record_time_entry_creation();

CREATE FUNCTION reject_time_entry_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Time entry audit events are immutable';
END;
$$;
CREATE TRIGGER time_entry_events_immutable
    BEFORE UPDATE OR DELETE ON time_entry_events
    FOR EACH ROW EXECUTE FUNCTION reject_time_entry_event_mutation();

-- Migration: 20261101010000_create_timer.sql
-- A durable running Timer on a matter: the attorney's live stopwatch, whose
-- durable row is the source of truth (a page script only animates the
-- display). The row is inserted when the Timer starts and deleted the moment
-- stop_timer captures its elapsed minutes as a Time Entry or discard_timer
-- cancels it — a Timer never rests in a stopped state, and its durable
-- billing artifact is the Time Entry it created. See docs/glossary/timer.md.
CREATE TABLE timer (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id uuid NOT NULL REFERENCES person (id) ON DELETE CASCADE,
    project_id uuid NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    started_at timestamptz NOT NULL DEFAULT now(),
    note text,
    CONSTRAINT timer_note_length CHECK (note IS NULL OR char_length(note) <= 500)
);

-- The firm-wide single-open-Timer invariant: at most one open Timer per
-- attorney, on any matter. A Timer row exists only while it runs, so
-- uniqueness on the attorney IS the invariant. start_timer pre-checks the
-- same condition for a friendly error; the index is the backstop against a
-- race between two tabs.
CREATE UNIQUE INDEX timer_one_open_per_attorney ON timer (person_id);

-- The matter header reads open Timers by attorney (covered above); the
-- Billing tab reads them by matter. Timers carry no audit-event table of
-- their own: the row is transient by design, and the durable billing
-- artifact is the Time Entry stop_timer captures — audited there.
CREATE INDEX timer_project_idx ON timer (project_id);

-- Migration: 20261101020000_create_attorney_rates.sql
-- Attorney fee structures: effective-dated hourly rates and one flat fee per
-- matter. An attorney_rate row prices one attorney's hour either firm-wide
-- (project_id IS NULL) or on one matter (the override). Rates are
-- effective-dated and never edited — a change inserts a row with a new
-- effective_on, so the table is its own history. Captured Time Entries are
-- immune by design: they snapshot rate_cents_per_hour at creation
-- (docs/glossary/fee-structure.md, docs/glossary/time-entry.md).
CREATE TABLE attorney_rate (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id uuid NOT NULL REFERENCES person (id) ON DELETE CASCADE,
    project_id uuid REFERENCES project (id) ON DELETE CASCADE,
    hourly_rate_cents integer NOT NULL CHECK (hourly_rate_cents >= 0),
    effective_on date NOT NULL,
    inserted_at timestamptz NOT NULL DEFAULT now()
);

-- One rate per attorney per scope per effective date: the matter scope and
-- the firm-default scope are each unique (partial indexes, because NULL
-- project_id never equals anything in a plain unique constraint).
CREATE UNIQUE INDEX attorney_rate_matter_effective
    ON attorney_rate (person_id, project_id, effective_on) WHERE project_id IS NOT NULL;
CREATE UNIQUE INDEX attorney_rate_firm_effective
    ON attorney_rate (person_id, effective_on) WHERE project_id IS NULL;

-- Rate lookups by attorney and effective date (both scopes).
CREATE INDEX attorney_rate_person_idx ON attorney_rate (person_id, effective_on);

-- The rate table is append-only history: a correction is a new effective
-- date, never an edit in place. Deleting a mistyped row is permitted —
-- captured Time Entries carry their own snapshot and are unaffected.
CREATE FUNCTION reject_attorney_rate_update() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Attorney rates are effective-dated history; insert a new effective_on instead of updating';
END;
$$;
CREATE TRIGGER attorney_rate_immutable
    BEFORE UPDATE ON attorney_rate
    FOR EACH ROW EXECUTE FUNCTION reject_attorney_rate_update();

-- A matter's current flat fee — the agreed figure, replaceable, not history.
CREATE TABLE matter_flat_fee (
    project_id uuid PRIMARY KEY REFERENCES project (id) ON DELETE CASCADE,
    fee_cents bigint NOT NULL CHECK (fee_cents >= 0),
    inserted_at timestamptz NOT NULL DEFAULT now()
);

-- Migration: 20261101030000_create_assistant_turn_and_sandbox_usage.sql
-- SurrealDB remains the write authority; these tables are an opt-in mirror.

-- One ordered entry in a subscriber's Assistant Chat — the glossary's
-- Assistant Turn. A prompt the subscriber asked, a reply the assistant
-- gave, or a tool call and its result. Every row belongs to exactly one
-- Person and no other surface reads the table.
CREATE TABLE assistant_turn (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person (id),
    kind TEXT NOT NULL CHECK (kind IN ('prompt', 'reply', 'tool_call', 'tool_result')),
    content TEXT NOT NULL,
    tool_name TEXT,
    input_tokens BIGINT,
    output_tokens BIGINT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX assistant_turn_owner ON assistant_turn (person_id);

-- A subscriber's monthly Legal Sandbox credit — the glossary's Sandbox
-- Usage. One row per Person and billing period; amounts in cents,
-- matching the billing contract's integer-money rule.
CREATE TABLE sandbox_usage (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person (id),
    period TEXT NOT NULL,
    granted_cents BIGINT NOT NULL CHECK (granted_cents >= 0),
    spent_cents BIGINT NOT NULL CHECK (spent_cents >= 0),
    overage BOOLEAN NOT NULL DEFAULT false,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, period)
);
CREATE INDEX sandbox_usage_period ON sandbox_usage (period, overage);

-- Migration: 20261101040000_add_notation_draft_run.sql
-- A pushed preview may reference the real run it opened. Historical
-- drafts retain NULL and remain readable without inventing a Notation.
ALTER TABLE notation_draft ADD COLUMN notation_id UUID REFERENCES notation (id);

-- Migration: 20261101060000_create_project_folder.sql
-- PostgreSQL-authoritative Project Folder identities. Remote permission
-- reconciliation is separate; a binding never grants Navigator access.
CREATE TABLE project_folder (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    slot TEXT NOT NULL CHECK (slot IN ( 'root', 'client_submissions', 'Client Production', 'Correspondence (Served)', 'Discovery (Served)', 'Docket Filings', 'Court Rules', 'Engagement', 'Work Product', 'Work Product/Client Calls (Work Product)', 'Work Product/Correspondence (Work Product)', 'Work Product/Discovery (Work Product)', 'Work Product/Motions (Work Product)', 'Work Product/Pleadings (Work Product)', 'Work Product/Research (Work Product)', 'Work Product/Stipulations (Work Product)' )),
    drive_folder_id TEXT NOT NULL UNIQUE CHECK (length(drive_folder_id) BETWEEN 1 AND 255),
    parent_id UUID,
    parent_drive_folder_id TEXT CHECK (parent_drive_folder_id IS NULL OR length(parent_drive_folder_id) BETWEEN 1 AND 255),
    inserted_at TIMESTAMPTZ NOT NULL,
    verified_at TIMESTAMPTZ,
    UNIQUE (project_id, slot),
    UNIQUE (project_id, id),
    FOREIGN KEY (project_id, parent_id) REFERENCES project_folder(project_id, id),
    CHECK (parent_id IS NULL OR parent_id <> id),
    CHECK ((slot IN ('root', 'client_submissions') AND parent_id IS NULL) OR (slot NOT IN ('root', 'client_submissions') AND parent_id IS NOT NULL))
);

-- Migration: 20261101100000_create_document_upload_session.sql
-- Upload Sessions retain metadata and the acknowledged offset; chunk bytes stay in object storage.
CREATE TABLE document_upload_session (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL REFERENCES project (id) ON DELETE CASCADE,
    filename text NOT NULL,
    kind text NOT NULL,
    content_type text NOT NULL,
    visibility text NOT NULL CHECK (visibility IN ('internal', 'client')),
    description text,
    slug text,
    transcript_quality text,
    metadata jsonb,
    derived_from jsonb,
    signing jsonb,
    notarization jsonb,
    declared_size bigint NOT NULL CHECK (declared_size > 0 AND declared_size <= 1073741824),
    declared_sha256 text NOT NULL,
    chunk_size bigint NOT NULL CHECK (chunk_size > 0),
    received_bytes bigint NOT NULL DEFAULT 0 CHECK (received_bytes >= 0 AND received_bytes <= declared_size),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
CREATE INDEX document_upload_session_resume
    ON document_upload_session (project_id, filename, declared_sha256, declared_size);
CREATE INDEX document_upload_session_expiry ON document_upload_session (expires_at);

-- Migration: 20261101110000_add_deadline_category.sql
-- Deadline categories: what kind of date the deadline is, rendered by the
-- matter calendar's fixed category-to-color map. Nullable: rows written
-- before categories existed read back without one.
ALTER TABLE project_deadlines ADD COLUMN category TEXT CHECK (category IN ('court', 'hearing', 'discovery', 'internal'));

-- Migration: 20261101130000_create_firm_forgejo_organization.sql
-- A Firm's organization on the installation's Forgejo, as Navigator's
-- provisioning identity last reconciled it. The organization is named by the
-- Firm's immutable slug, so it never moves; forgejo_id is the forge's own id,
-- which changes only when the organization is deleted and recreated.
-- owner_login is the account the Firm's own access token authenticates, kept
-- in the organization's owners team. One row per Firm: a re-run updates
-- reconciled_at and never inserts a second row.
CREATE TABLE firm_forgejo_organization (
    firm_id UUID PRIMARY KEY REFERENCES firm(id) ON DELETE CASCADE,
    organization TEXT NOT NULL UNIQUE
        CHECK (organization ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(organization) <= 40),
    forgejo_id BIGINT NOT NULL CHECK (forgejo_id > 0),
    owner_login TEXT NOT NULL CHECK (owner_login <> ''),
    provisioned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    reconciled_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261101140000_create_notation_machine_state.sql
-- Durable state for the Notation state machines on DBOS.
--
-- The Restate virtual object held four keyed values per notation — the
-- questionnaire and workflow spec YAML plus each machine's current state.
-- DBOS has no virtual-object primitive, so the port moves those keys into
-- this table: one row per `(notation_id, machine_kind)`, read and written
-- by the DBOS transition workflow while it holds the notation's advisory
-- lane (see `store::notation_machine_state::acquire_lane`).
--
-- Rows are imported from the Restate Cloud export during the state drain
-- (`store::notation_machine_state::import`), which never overwrites an
-- existing row: once a machine lives here, Postgres — not the export — is
-- its source of truth.
CREATE TABLE notation_machine_state (
    notation_id UUID NOT NULL,
    machine_kind TEXT NOT NULL
        CHECK (machine_kind IN ('questionnaire', 'workflow')),
    spec_yaml TEXT NOT NULL,
    current_state TEXT NOT NULL,
    ephemeral BOOLEAN NOT NULL DEFAULT false,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (notation_id, machine_kind)
);

-- Migration: 20261101150000_create_brand_phone_number.sql
-- Migration: brand_phone_number — the Firm's Twilio receiving numbers.
-- Born in PostgreSQL: the webhook resolution spine reads it before any
-- Surreal record is touched. No foreign keys on purpose — brand_key and the
-- secret reference resolve against mirrors that can lag a registration;
-- intake fails closed when either does not resolve.
CREATE TABLE IF NOT EXISTS brand_phone_number (
    number_e164 TEXT PRIMARY KEY
        CHECK (number_e164 ~ '^\+[0-9]{8,15}$'),
    brand_key TEXT NOT NULL
        CHECK (brand_key = trim(brand_key) AND brand_key <> '' AND length(brand_key) <= 100),
    twilio_account_sid TEXT NOT NULL
        CHECK (twilio_account_sid = trim(twilio_account_sid) AND twilio_account_sid <> '' AND length(twilio_account_sid) <= 64),
    auth_token_secret_ref UUID NOT NULL,
    channel_kinds TEXT NOT NULL
        CHECK (channel_kinds IN ('sms', 'voice', 'both')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261101160000_create_billed_call.sql
-- Migration: billed_call — billed time for completed voice calls.
-- Born in PostgreSQL: one idempotent row per CallSid, written only from
-- Twilio's final CallStatus=completed event. No foreign keys on purpose —
-- the conversation is authored in the store the webhook serves and project
-- attribution happens at intake; either can lag the completed event, and
-- billing must not fail closed on a mirror race. `tenths` is derived from
-- `duration_seconds` in the store and stored beside it so the audit trail
-- shows the billed units as they landed.
CREATE TABLE IF NOT EXISTS billed_call (
    call_sid TEXT PRIMARY KEY
        CHECK (call_sid = trim(call_sid) AND call_sid <> '' AND length(call_sid) <= 64),
    conversation_id UUID NOT NULL,
    firm_id UUID NOT NULL,
    project_id UUID,
    duration_seconds BIGINT NOT NULL
        CHECK (duration_seconds >= 0),
    tenths BIGINT NOT NULL
        CHECK (tenths >= 0),
    call_started_at TIMESTAMPTZ NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX billed_call_firm_started ON billed_call(firm_id, call_started_at);

-- Migration: 20261101170000_create_ssh_public_key.sql
-- A Firm user's SSH public keys, the authoritative list Navigator reconciles
-- onto the Person's account on the installation's Forgejo (ENG-1219). Only
-- the public half is ever stored: the canonical `<algorithm> <base64>` line,
-- with any comment dropped. See docs/glossary/ssh-public-key.md.
--
-- Removal is a revocation first: `revoked_at` takes the key out of the
-- desired set at once, and the row is deleted only after a reconciliation
-- has removed the key from Forgejo, so a sync that fails part-way still
-- knows which Person's account to revisit.
CREATE TABLE ssh_public_key (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id uuid NOT NULL REFERENCES person (id) ON DELETE CASCADE,
    algorithm text NOT NULL,
    public_key text NOT NULL,
    fingerprint text NOT NULL,
    label text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_synced_at timestamptz,
    revoked_at timestamptz,
    revoked_by_person_id uuid REFERENCES person (id) ON DELETE SET NULL,
    CONSTRAINT ssh_public_key_algorithm CHECK (algorithm IN ('ssh-ed25519', 'ecdsa-sha2-nistp256', 'ecdsa-sha2-nistp384', 'ecdsa-sha2-nistp521')),
    CONSTRAINT ssh_public_key_line CHECK (public_key LIKE algorithm || ' %' AND char_length(public_key) <= 1024),
    CONSTRAINT ssh_public_key_fingerprint CHECK (fingerprint LIKE 'SHA256:%'),
    CONSTRAINT ssh_public_key_label CHECK (char_length(label) BETWEEN 1 AND 100),
    CONSTRAINT ssh_public_key_revocation CHECK (revoked_by_person_id IS NULL OR revoked_at IS NOT NULL)
);

-- One live registration per key anywhere in the installation: the same
-- fingerprint is refused for a second Person (or twice for one Person). A
-- revoked row awaiting its Forgejo removal does not block re-registration.
CREATE UNIQUE INDEX ssh_public_key_live_fingerprint
    ON ssh_public_key (fingerprint) WHERE revoked_at IS NULL;

-- The sync and the profile page read one Person's keys.
CREATE INDEX ssh_public_key_person_idx ON ssh_public_key (person_id);

-- Migration: 20261101190000_create_inbox_attachment_receipt.sql
-- Trusted clean-byte receipt for an unassigned Firm Inbox attachment.
-- A globally deduplicated bare Asset may be independently received by many Firms.
CREATE TABLE inbox_attachment_receipt (
    firm_id UUID NOT NULL REFERENCES firm(id),
    asset_id UUID NOT NULL REFERENCES asset(id) ON DELETE CASCADE,
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (firm_id, asset_id)
);

-- Migration: 20261101200000_create_inbox_triage.sql
-- SurrealDB remains the write authority; the Inbox triage row is an opt-in mirror.
CREATE TABLE inbox_triage (
    id UUID PRIMARY KEY,
    message_id UUID NOT NULL REFERENCES message(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    suggested_project_id UUID REFERENCES project(id),
    project_confidence DOUBLE PRECISION,
    privilege TEXT NOT NULL CHECK (privilege IN ('privileged', 'not_privileged', 'uncertain')),
    privilege_confidence DOUBLE PRECISION,
    rationale TEXT,
    model_id TEXT,
    prompt_version TEXT NOT NULL,
    raw_output TEXT,
    disposition TEXT NOT NULL
        CHECK (disposition IN ('suggested', 'confirmed', 'overridden', 'needs_human')),
    labeled_example BOOLEAN NOT NULL DEFAULT FALSE,
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    CONSTRAINT inbox_triage_one_per_message UNIQUE (message_id)
);
CREATE INDEX inbox_triage_firm ON inbox_triage (firm_id);

-- Migration: 20261101210000_create_notation_transition.sql
-- Target-only DBOS runtime ownership; ephemeral Notations need no domain row.
CREATE TABLE notation_transition (
    id UUID PRIMARY KEY,
    notation_id UUID NOT NULL,
    request_fingerprint TEXT NOT NULL,
    started BOOLEAN NOT NULL DEFAULT false,
    result JSONB,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    CONSTRAINT notation_transition_completion CHECK ((result IS NULL) = (completed_at IS NULL))
);
-- A pending operation itself is the durable owner, across both machine kinds.
CREATE UNIQUE INDEX notation_transition_pending ON notation_transition(notation_id) WHERE result IS NULL;
CREATE INDEX notation_transition_notation ON notation_transition(notation_id);

-- Migration: 20261102000000_allow_x_inbox_channel.sql
-- Retain the current Inbox channels while admitting X activity to the mirror.
ALTER TABLE inbox_conversation DROP CONSTRAINT inbox_conversation_channel_check;
ALTER TABLE inbox_conversation ADD CONSTRAINT inbox_conversation_channel_check CHECK (channel IN ('email', 'sms', 'facebook', 'instagram', 'threads', 'youtube', 'tiktok', 'scraper', 'x'));

-- Migration: 20261102010000_allow_voice_inbox_channel.sql
-- Preserve Inbox channel storage across voice, social, and scraper ingestion.
ALTER TABLE inbox_conversation DROP CONSTRAINT inbox_conversation_channel_check;
ALTER TABLE inbox_conversation ADD CONSTRAINT inbox_conversation_channel_check CHECK (channel IN ('email', 'sms', 'voice', 'facebook', 'instagram', 'threads', 'youtube', 'tiktok', 'scraper', 'linkedin', 'x'));

-- Migration: 20261102020000_linkedin_channel_and_raw_storage.sql
-- Imported direct messages and scraper notices share the Inbox channel vocabulary.
DO $$ BEGIN
    ALTER TABLE inbox_conversation DROP CONSTRAINT IF EXISTS inbox_conversation_channel_check;
END $$;
ALTER TABLE inbox_conversation ADD CONSTRAINT inbox_conversation_channel_check CHECK (channel IN ('email', 'sms', 'facebook', 'instagram', 'threads', 'youtube', 'tiktok', 'linkedin', 'scraper', 'x', 'voice'));
ALTER TABLE message ADD COLUMN raw_storage_key TEXT;

-- Migration: 20261103000000_add_message_nef_outcome.sql
-- The NEF pipeline's recorded outcome beside the route: filed, a text-only
-- filing, a rerun over an already-recorded entry, or one of the triage
-- results that leaves the message in the backlog. NULL for messages that
-- were never processed through the NEF pipeline.
ALTER TABLE message ADD COLUMN nef_outcome TEXT CHECK (nef_outcome IS NULL OR nef_outcome IN ('filed', 'text_only', 'already_recorded', 'no_project', 'not_a_notice', 'no_case_number'));

-- Migration: 20261103010000_create_matter_billing_batch.sql
-- A Matter Billing Batch is one invoice intent: the frozen request (line
-- items, reference, consumed row ids) persisted BEFORE the provider call, so
-- a retry resumes the same batch under the same idempotency key — the batch
-- id itself — and a later billing batch composes a new invoice instead of
-- silently re-minting the first one. Rows the batch consumes are reserved
-- while the batch is pending; reservation blocks write-offs and cost
-- resolution so billed work cannot be removed behind the provider's back.
-- PostgreSQL-native, following the project_costs pattern: retained rows,
-- trigger-enforced audit events.

CREATE TABLE matter_billing_batch (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    status TEXT NOT NULL CHECK (status IN ('pending', 'completed')),
    reference TEXT NOT NULL CHECK (length(btrim(reference)) BETWEEN 1 AND 200),
    contact_name TEXT NOT NULL CHECK (length(btrim(contact_name)) > 0),
    contact_email TEXT NOT NULL CHECK (length(btrim(contact_email)) > 0),
    xero_contact_id TEXT NOT NULL CHECK (length(btrim(xero_contact_id)) > 0),
    due_date DATE NOT NULL,
    first_attempted_at TIMESTAMPTZ,
    line_items JSONB NOT NULL,
    total_cents BIGINT NOT NULL CHECK (total_cents > 0),
    currency TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    entry_ids UUID[] NOT NULL,
    cost_ids UUID[] NOT NULL,
    -- The provider invoice id, saved the moment a raise returns so a resume
    -- reuses the exact invoice instead of re-raising; NULL until then.
    xero_invoice_id TEXT,
    -- The flat fee the batch bills, when the matter carries one; NULL bills
    -- time and costs only.
    flat_fee_cents BIGINT,
    actor_id UUID NOT NULL REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
-- A matter holds at most one open invoice intent: the pending batch is the
-- one a retry resumes; the next batch composes only after it completes. The
-- database enforces what the handler assumes.
CREATE INDEX matter_billing_batch_pending ON matter_billing_batch (project_id, status);
CREATE UNIQUE INDEX matter_billing_batch_one_pending
    ON matter_billing_batch (project_id) WHERE status = 'pending';

-- Reservation: work drawn into a pending batch is no longer 'unbilled', but
-- it is not yet 'invoiced' either. Reserved rows carry no xero id and no
-- write-off reason, so the status-evidence constraint gains a third arm.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_billing_status_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'written_off'));
ALTER TABLE time_entry DROP CONSTRAINT time_entry_status_evidence;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_status_evidence CHECK ( (billing_status = 'unbilled' AND xero_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'reserved' AND xero_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'invoiced' AND xero_invoice_id IS NOT NULL AND written_off_reason IS NULL) OR (billing_status = 'written_off' AND xero_invoice_id IS NULL AND written_off_reason IS NOT NULL) );
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off'));

-- The audit trigger whitelists the event kinds an update may carry; the
-- reservation transitions are audited like every other mutation.
CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off') THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

ALTER TABLE project_costs DROP CONSTRAINT project_costs_billing_status_check;
ALTER TABLE project_costs ADD CONSTRAINT project_costs_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'resolved'));
ALTER TABLE project_cost_events DROP CONSTRAINT project_cost_events_event_kind_check;
ALTER TABLE project_cost_events ADD CONSTRAINT project_cost_events_event_kind_check CHECK (event_kind IN ('created', 'amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved'));

CREATE OR REPLACE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve a cost instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved') THEN
        RAISE EXCEPTION 'Project cost updates require an actor and audit event';
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;

-- Migration: 20261103120000_create_brand_letterhead.sql
-- Migration: brand_letterhead — the letterhead a Brand frames its letters with.
-- Born in PostgreSQL with no Surreal source. One row per Brand, keyed by the
-- Brand's id rather than its key, so a deleted and re-created key never
-- inherits another Brand's letterhead. No foreign key on purpose: the Brand
-- row may still be authoritative in SurrealDB, so the writer authorizes
-- against the Brand before it writes. Every content column is optional; an
-- unset one falls back to the Brand's own name, website, and font when read.
CREATE TABLE IF NOT EXISTS brand_letterhead (
    brand_id UUID PRIMARY KEY,
    wordmark TEXT
        CHECK (wordmark IS NULL OR (wordmark = trim(wordmark) AND wordmark <> '' AND length(wordmark) <= 100)),
    mark TEXT NOT NULL DEFAULT 'wordmark'
        CHECK (mark IN ('wordmark', 'logo')),
    phone TEXT
        CHECK (phone IS NULL OR (phone = trim(phone) AND phone <> '' AND length(phone) <= 40)),
    email TEXT
        CHECK (email IS NULL OR (email = trim(email) AND email LIKE '%_@_%' AND length(email) <= 254)),
    site_url TEXT
        CHECK (site_url IS NULL OR site_url ~ '^https://[a-z0-9-]+(\.[a-z0-9-]+)+$'),
    postal_address TEXT
        CHECK (postal_address IS NULL OR (postal_address = trim(postal_address) AND postal_address <> '' AND length(postal_address) <= 500)),
    font_family TEXT
        CHECK (font_family IS NULL OR (font_family = trim(font_family) AND font_family <> '' AND length(font_family) <= 100)),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261104000000_create_person_directory_views.sql
-- The people directory (`/app/admin/people`) read as two views, so the page
-- is one indexed query instead of a membership lookup per Person.
--
-- `person_directory` is each Person with the Firms they hold a
-- `person_firm_role` on, names in membership order. `firm_visible_person`
-- is who an Admin of a Firm may see: its members, plus anyone with a
-- `person_project_role` on a Project that Firm owns.
--
-- Plain views, not materialized: they read the live rows, so a write is
-- visible on the next page load with no refresh to schedule. Runtime SELECT
-- comes from the `navigator_owner` default privileges in roles.sql.

CREATE VIEW person_directory AS
SELECT p.id, p.name, p.given_name, p.family_name, p.middle_name, p.email, p.email_lower, p.oidc_subject, p.microsoft_subject, p.apple_subject, p.role, p.title, p.phone, p.xero_contact_id, p.profile_image_url, p.linkedin_url, p.email_confirmed, p.is_admitted, p.inserted_at, p.updated_at,
    COALESCE(m.firm_ids, '{}') AS firm_ids,
    COALESCE(m.firm_names, '{}') AS firm_names
FROM person p
LEFT JOIN LATERAL (
    SELECT array_agg(f.id ORDER BY r.inserted_at, r.id) AS firm_ids,
        array_agg(f.name ORDER BY r.inserted_at, r.id) AS firm_names
    FROM person_firm_role r
    JOIN firm f ON f.id = r.firm_id
    WHERE r.person_id = p.id
) m ON true;

CREATE VIEW firm_visible_person AS
SELECT r.firm_id, r.person_id FROM person_firm_role r
UNION
SELECT pr.firm_id, ppr.person_id
FROM person_project_role ppr
JOIN project pr ON pr.id = ppr.project_id
WHERE pr.firm_id IS NOT NULL;

-- The lateral join's per-Person lookup already rides the
-- `UNIQUE (person_id, firm_id)` index. This covers the Firm-to-Project hop of `firm_visible_person`.
CREATE INDEX project_firm ON project (firm_id);

-- Migration: 20261104120000_sent_email_append_only.sql
-- sent_email becomes PostgreSQL's system of record for outbound mail: one
-- row per send, never changed afterward. `person_id` is the addressee the
-- caller named (no foreign key: the identity mirror can lag a send, and an
-- audit row must never fail on that race). Rows live here for one year; the
-- daily Sent Email Export copies each closed UTC day to Iceberg, and only a
-- day the export ledger confirms may be purged.
ALTER TABLE sent_email ADD COLUMN person_id UUID;
CREATE INDEX sent_email_sent_at ON sent_email (sent_at, id);
CREATE INDEX sent_email_person_sent_at ON sent_email (person_id, sent_at DESC) WHERE person_id IS NOT NULL;
CREATE INDEX sent_email_sg_message_id ON sent_email (sg_message_id) WHERE sg_message_id IS NOT NULL;

-- One row per exported UTC day: what the Iceberg data file holds. A re-run
-- over an unchanged day finds the same count and digest and writes nothing; a
-- day that gained a late row is exported again and its row replaced. The purge
-- stamps `purged_at`, after which the day is never exported again.
CREATE TABLE sent_email_export (
    day DATE PRIMARY KEY,
    row_count BIGINT NOT NULL CHECK (row_count >= 0),
    content_sha256 TEXT NOT NULL CHECK (content_sha256 ~ '^[0-9a-f]{64}$'),
    data_file TEXT NOT NULL CHECK (data_file <> ''),
    snapshot_id BIGINT NOT NULL,
    metadata_version BIGINT NOT NULL CHECK (metadata_version > 0),
    exported_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    purged_at TIMESTAMPTZ
);

-- UPDATE is always refused. DELETE is refused unless the session names the
-- retention purge, the row is older than one year, and its UTC day is in the
-- export ledger. The purge also checks the ledger's count against the day's
-- rows before deleting any of them.
CREATE FUNCTION sent_email_refuse_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE'
        AND current_setting('navigator.sent_email_purge', true) = 'on'
        AND OLD.sent_at < now() - interval '1 year'
        AND EXISTS (SELECT 1 FROM sent_email_export WHERE day = (OLD.sent_at AT TIME ZONE 'UTC')::date) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'sent_email rows are append-only';
END;
$$;
CREATE TRIGGER sent_email_append_only
    BEFORE UPDATE OR DELETE ON sent_email
    FOR EACH ROW EXECUTE FUNCTION sent_email_refuse_mutation();

CREATE FUNCTION sent_email_refuse_truncate() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'sent_email rows are append-only';
END;
$$;
CREATE TRIGGER sent_email_no_truncate
    BEFORE TRUNCATE ON sent_email
    FOR EACH STATEMENT EXECUTE FUNCTION sent_email_refuse_truncate();

-- Migration: 20261105000000_person_email_citext.sql
-- A Person's email is `citext`: equality and the unique index ignore letter
-- case, and the column keeps the casing it was entered with. The generated
-- `email_lower` twin and its unique constraint are redundant with that and
-- are dropped; `person_email_key` is the one uniqueness rule.
--
-- `citext` is a trusted extension, so the migration login (the database
-- owner) may create it; `k8s/postgres/access/roles.sql` also creates it in
-- the superuser init path. The bootstrap is a DO block because the
-- canonical-SQL parser treats procedural blocks as opaque.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'citext') THEN
        CREATE EXTENSION citext;
    END IF;
END
$$;

-- The directory view selects `email_lower`; it is recreated below.
DROP VIEW person_directory;
ALTER TABLE person DROP CONSTRAINT person_email_lower_key;
ALTER TABLE person DROP COLUMN email_lower;
ALTER TABLE person ALTER COLUMN email TYPE CITEXT;
CREATE UNIQUE INDEX person_email_key ON person (email);

CREATE VIEW person_directory AS
SELECT p.id, p.name, p.given_name, p.family_name, p.middle_name, p.email, p.oidc_subject, p.microsoft_subject, p.apple_subject, p.role, p.title, p.phone, p.xero_contact_id, p.profile_image_url, p.linkedin_url, p.email_confirmed, p.is_admitted, p.inserted_at, p.updated_at,
    COALESCE(m.firm_ids, '{}') AS firm_ids,
    COALESCE(m.firm_names, '{}') AS firm_names
FROM person p
LEFT JOIN LATERAL (
    SELECT array_agg(f.id ORDER BY r.inserted_at, r.id) AS firm_ids,
        array_agg(f.name ORDER BY r.inserted_at, r.id) AS firm_names
    FROM person_firm_role r
    JOIN firm f ON f.id = r.firm_id
    WHERE r.person_id = p.id
) m ON true;

-- Migration: 20261105120000_inbox_conversation_person_id.sql
-- The Person the Conversation's inbound email sender resolves to. Written
-- at ingest — alias-aware through `person_mailbox` (the sender row is
-- resolved, or created, in the same engine before the conversation lands),
-- never by an address-book claim — and backfilled for rows that predate
-- the column. Identity only: automation never writes relationship or
-- entity_role edges from correspondence, and a lawyer- or clerk-tier
-- sender never links as an inbound counterparty. See the `Inbox` glossary
-- term.
ALTER TABLE inbox_conversation ADD COLUMN person_id UUID REFERENCES person(id);

-- Migration: 20261105130000_index_message_provider_message_id.sql
-- Email ingest threads a delivery into the Conversation of a Message it names in
-- In-Reply-To or References, looked up by that Message's RFC 5322 Message-ID.
CREATE INDEX message_provider_message_id ON message (provider_message_id) WHERE provider_message_id IS NOT NULL;

-- Migration: 20261105140000_entity_metadata.sql
ALTER TABLE entity ADD COLUMN metadata JSONB CHECK (metadata IS NULL OR jsonb_typeof(metadata) = 'object');

-- Migration: 20261105150000_create_esignature_webhook_journal.sql
-- The e-signature webhook journal: every verified, parseable webhook receipt the
-- provider delivered, journaled before its consumption. Journal-first is what makes
-- delivery recoverable — a death mid-consumption leaves the receipt replayable, and
-- the boot-time replay sweep drains unconsumed receipts oldest-first. `consumed_at`
-- is NULL until consumption succeeds; `attempts` and `last_error` record what a
-- failed replay did without halting the sweep. The provider's redelivery of the same
-- event lands on the same row, so the unique event index is the deduplication.
CREATE TABLE IF NOT EXISTS "esignature_webhook_journal" (
    "attempts" BIGINT NOT NULL,
    "consumed_at" TIMESTAMPTZ,
    "id" UUID NOT NULL PRIMARY KEY,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "last_error" TEXT,
    "payload" TEXT NOT NULL,
    "provider" TEXT NOT NULL,
    "provider_id" TEXT NOT NULL,
    "status" TEXT NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS esignature_webhook_journal_event
    ON "esignature_webhook_journal" ("provider", "provider_id", "status");
CREATE INDEX IF NOT EXISTS esignature_webhook_journal_pending
    ON "esignature_webhook_journal" ("consumed_at", "inserted_at");

-- Migration: 20261106000000_create_contingency_term.sql
-- A matter's Contingency Term: its percentage-of-recovery fee. Rows are dated
-- by effective_on and only ever added to; resolution takes the latest row
-- effective on or before the date asked (docs/glossary/contingency-term.md).
-- Percentages are basis points and amounts integer cents, never floats.
-- fee_agreement_notation_id names the signed fee-agreement Notation the
-- engagement letter requires; Notations are mirrored from SurrealDB, so the
-- store checks it and it carries no foreign key, like notation.template_id.
CREATE TABLE contingency_term (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id),
    effective_on DATE NOT NULL,
    costs_deducted TEXT NOT NULL CHECK (costs_deducted IN ('before_fee', 'after_fee')),
    rate_cents_per_hour INTEGER CHECK (rate_cents_per_hour IS NULL OR rate_cents_per_hour >= 0),
    fee_agreement_notation_id UUID NOT NULL,
    author_person_id UUID NOT NULL REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX contingency_term_project_effective ON contingency_term (project_id, effective_on, inserted_at);

-- One tier per Case Stage: the fee a resolution at or after that stage pays.
-- `ordinal` is the authored order, which follows the Firm's stage order.
CREATE TABLE contingency_term_tier (
    contingency_term_id UUID NOT NULL REFERENCES contingency_term(id),
    ordinal SMALLINT NOT NULL CHECK (ordinal >= 0),
    stage_definition_id UUID NOT NULL REFERENCES stage_definition(id),
    fee_bps INTEGER NOT NULL CHECK (fee_bps BETWEEN 0 AND 10000),
    PRIMARY KEY (contingency_term_id, ordinal),
    UNIQUE (contingency_term_id, stage_definition_id)
);

-- A tier's stage must come from the matter Firm's own vocabulary.
CREATE FUNCTION enforce_contingency_term_tier_stage() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM contingency_term t
        JOIN project p ON p.id = t.project_id
        JOIN stage_definition d ON d.firm_id = p.firm_id
        WHERE t.id = NEW.contingency_term_id AND d.id = NEW.stage_definition_id
    ) THEN
        RAISE EXCEPTION 'A Contingency Term tier must name a stage from the matter Firm''s own vocabulary';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER contingency_term_tier_stage
    BEFORE INSERT ON contingency_term_tier
    FOR EACH ROW EXECUTE FUNCTION enforce_contingency_term_tier_stage();

-- Both tables are history: a change is a new effective_on, never an edit or
-- a removal.
CREATE FUNCTION reject_contingency_term_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Contingency Terms are dated history; record a new effective_on instead';
END;
$$;
CREATE TRIGGER contingency_term_immutable
    BEFORE UPDATE OR DELETE ON contingency_term
    FOR EACH ROW EXECUTE FUNCTION reject_contingency_term_mutation();
CREATE TRIGGER contingency_term_tier_immutable
    BEFORE UPDATE OR DELETE ON contingency_term_tier
    FOR EACH ROW EXECUTE FUNCTION reject_contingency_term_mutation();

-- Migration: 20261106010000_create_outcome_estimate.sql
-- A lawyer's Outcome Estimate for a matter: exactly three outcomes, each with
-- a probability in basis points and a gross recovery in integer cents. Rows
-- are only ever added to, like stage_event; the newest row is the current
-- estimate (docs/glossary/outcome-estimate.md). Firm work product: only a
-- firm-side participant reads or writes it.
CREATE TABLE outcome_estimate (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id),
    author_person_id UUID NOT NULL REFERENCES person(id),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    expected_resolution_on DATE NOT NULL,
    note TEXT CHECK (note IS NULL OR length(btrim(note)) BETWEEN 1 AND 2000),
    win_at_trial_probability_bps INTEGER NOT NULL CHECK (win_at_trial_probability_bps BETWEEN 0 AND 10000),
    win_at_trial_gross_recovery_cents BIGINT NOT NULL CHECK (win_at_trial_gross_recovery_cents >= 0),
    settle_probability_bps INTEGER NOT NULL CHECK (settle_probability_bps BETWEEN 0 AND 10000),
    settle_gross_recovery_cents BIGINT NOT NULL CHECK (settle_gross_recovery_cents >= 0),
    lose_probability_bps INTEGER NOT NULL CHECK (lose_probability_bps BETWEEN 0 AND 10000),
    lose_gross_recovery_cents BIGINT NOT NULL DEFAULT 0 CHECK (lose_gross_recovery_cents = 0),
    CHECK (win_at_trial_probability_bps + settle_probability_bps + lose_probability_bps = 10000)
);
CREATE INDEX outcome_estimate_project_recorded ON outcome_estimate (project_id, recorded_at, id);

CREATE FUNCTION reject_outcome_estimate_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Outcome Estimates are history; record a new estimate instead';
END;
$$;
CREATE TRIGGER outcome_estimate_immutable
    BEFORE UPDATE OR DELETE ON outcome_estimate
    FOR EACH ROW EXECUTE FUNCTION reject_outcome_estimate_mutation();

-- Migration: 20261106020000_create_matter_outcome.sql
-- A Matter Outcome: what actually happened when a matter resolved, and the
-- fee and costs the firm received (docs/glossary/matter-outcome.md). A matter
-- has one: the first row is the only one with no supersedes_id, and a
-- correction is a new row superseding the current one, never an edit. The
-- chain is the audit trail; its newest link is the outcome. Calibration
-- compares these actual figures against the matter's Outcome Estimates.
-- iolta_allocation_id names the IOLTA Allocation the recovery passed
-- through; allocations are mirrored from SurrealDB under text keys, so it
-- carries no foreign key.
CREATE TABLE matter_outcome (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id),
    result TEXT NOT NULL CHECK (result IN ('won', 'settled', 'lost', 'dismissed')),
    resolved_on DATE NOT NULL,
    gross_recovery_cents BIGINT NOT NULL CHECK (gross_recovery_cents >= 0),
    fee_received_cents BIGINT NOT NULL CHECK (fee_received_cents >= 0),
    costs_recovered_cents BIGINT NOT NULL CHECK (costs_recovered_cents >= 0),
    iolta_allocation_id TEXT CHECK (iolta_allocation_id IS NULL OR length(btrim(iolta_allocation_id)) BETWEEN 1 AND 200),
    author_person_id UUID NOT NULL REFERENCES person(id),
    supersedes_id UUID UNIQUE REFERENCES matter_outcome(id),
    correction_reason TEXT CHECK (correction_reason IS NULL OR length(btrim(correction_reason)) BETWEEN 1 AND 500),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    CHECK ((supersedes_id IS NULL) = (correction_reason IS NULL))
);
-- One original per matter; UNIQUE (supersedes_id) keeps each correction
-- chain linear, so a matter holds exactly one current outcome.
CREATE UNIQUE INDEX matter_outcome_one_per_matter ON matter_outcome (project_id) WHERE supersedes_id IS NULL;

-- A correction must supersede a row of the same matter.
CREATE FUNCTION enforce_matter_outcome_chain() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.supersedes_id IS NOT NULL AND NOT EXISTS (
        SELECT 1 FROM matter_outcome WHERE id = NEW.supersedes_id AND project_id = NEW.project_id
    ) THEN
        RAISE EXCEPTION 'A Matter Outcome correction must supersede an outcome of the same matter';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER matter_outcome_chain
    BEFORE INSERT ON matter_outcome
    FOR EACH ROW EXECUTE FUNCTION enforce_matter_outcome_chain();

CREATE FUNCTION reject_matter_outcome_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'A Matter Outcome is never edited; record a superseding correction instead';
END;
$$;
CREATE TRIGGER matter_outcome_immutable
    BEFORE UPDATE OR DELETE ON matter_outcome
    FOR EACH ROW EXECUTE FUNCTION reject_matter_outcome_mutation();

-- Migration: 20261106030000_add_stage_default_odds.sql
-- A Firm's default win/settle/lose odds per Case Stage, in basis points. The
-- current stage's defaults stand in when a matter with a Contingency Term has
-- no Outcome Estimate, always labeled a default so nobody reads a Firm
-- default as a lawyer's judgment. Defaults carry odds
-- only, never a recovery (docs/glossary/case-stage.md).
ALTER TABLE stage_definition ADD COLUMN default_win_at_trial_bps INTEGER CHECK (default_win_at_trial_bps BETWEEN 0 AND 10000);
ALTER TABLE stage_definition ADD COLUMN default_settle_bps INTEGER CHECK (default_settle_bps BETWEEN 0 AND 10000);
ALTER TABLE stage_definition ADD COLUMN default_lose_bps INTEGER CHECK (default_lose_bps BETWEEN 0 AND 10000);
ALTER TABLE stage_definition ADD CONSTRAINT stage_definition_default_odds CHECK ((default_win_at_trial_bps IS NULL AND default_settle_bps IS NULL AND default_lose_bps IS NULL) OR (default_win_at_trial_bps IS NOT NULL AND default_settle_bps IS NOT NULL AND default_lose_bps IS NOT NULL AND default_win_at_trial_bps + default_settle_bps + default_lose_bps = 10000));

-- Migration: 20261106120000_backfill_deadline_category.sql
-- Recover only categories determined by the stored facts. A hearing role
-- wins over internal authority; court and discovery require lawyer review.
DO $$
BEGIN
UPDATE project_deadlines
SET category = CASE WHEN calendar_role = 'hearing' THEN 'hearing' ELSE 'internal' END
WHERE category IS NULL AND (calendar_role = 'hearing' OR authority_kind = 'internal');
END $$;

-- Migration: 20261106130000_create_mail_signature.sql
-- Migration: mail_signature — the signature an attorney's mail drafts wear.
-- Born in PostgreSQL with no Surreal source. One row per Person, keyed by the
-- Person's id rather than their email, so a changed address never loses the
-- block that signs their mail. No foreign key on purpose: the Person row may
-- still be authoritative in SurrealDB, so the writer authorizes the actor as
-- the subject before it writes. The body is the signature text exactly as it
-- should appear above the `-- ` delimiter the draft command manages, so a
-- stray delimiter line of its own is refused here.
CREATE TABLE IF NOT EXISTS mail_signature (
    person_id UUID PRIMARY KEY,
    body TEXT NOT NULL
        CHECK (body = trim(body) AND body <> '' AND length(body) <= 2000 AND body !~ '(^|\n)--[[:space:]]*(\n|$)'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261107000000_create_legal_plan.sql
-- A Legal Plan: a panel program the Firm performs work for (ARAG,
-- LegalShield, …), one row per plan the Firm itself works. The vocabulary is
-- Firm data — two Firms on one deployment each hold their own ARAG row with
-- their own contact and service levels — never shared reference data
-- (docs/glossary/legal-plan.md).
CREATE TABLE legal_plan (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    contact TEXT,
    portal TEXT,
    acceptance_sla_hours INTEGER NOT NULL CHECK (acceptance_sla_hours > 0),
    turnaround_sla_days INTEGER NOT NULL CHECK (turnaround_sla_days > 0),
    reporting_requirements TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (firm_id, name)
);
CREATE INDEX legal_plan_firm ON legal_plan (firm_id);

-- Migration: 20261107010000_create_plan_fee_schedule.sql
-- A Legal Plan's fee schedule: what the plan pays for one covered benefit.
-- Rows are dated by effective_on and only ever added to; resolution takes
-- the latest row effective on or before the date asked, the attorney_rate
-- rule. Percentages never appear here — supplemental amounts are integer
-- cents, never floats. `matter_type` is a closed vocabulary shared with
-- project.plan_matter_type and the firm_assumption keys (ENG-1264);
-- `state` is a seeded jurisdiction code ('ny', 'nv', 'ca', 'wa'), the same
-- shape onboarding_jurisdiction stores.
CREATE TABLE plan_fee_schedule (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    legal_plan_id UUID NOT NULL REFERENCES legal_plan(id),
    matter_type TEXT NOT NULL CHECK (matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance')),
    state TEXT NOT NULL,
    covered_benefit TEXT NOT NULL,
    plan_fee_cents INTEGER NOT NULL CHECK (plan_fee_cents >= 0),
    supplemental_hourly_cents INTEGER CHECK (supplemental_hourly_cents IS NULL OR supplemental_hourly_cents >= 0),
    supplemental_flat_cents INTEGER CHECK (supplemental_flat_cents IS NULL OR supplemental_flat_cents >= 0),
    effective_on DATE NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (firm_id, legal_plan_id, matter_type, state, effective_on)
);
CREATE INDEX plan_fee_schedule_lookup ON plan_fee_schedule (legal_plan_id, matter_type, state, effective_on DESC);

-- A schedule row must belong to a Legal Plan of the same Firm; joining the
-- plan's firm_id proves it the way a Contingency Term tier proves its stage.
CREATE FUNCTION enforce_plan_fee_schedule_firm() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (
        SELECT 1 FROM legal_plan p
        WHERE p.id = NEW.legal_plan_id AND p.firm_id = NEW.firm_id
    ) THEN
        RAISE EXCEPTION 'A Plan Fee Schedule row must name a Legal Plan of the same Firm';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER plan_fee_schedule_firm
    BEFORE INSERT ON plan_fee_schedule
    FOR EACH ROW EXECUTE FUNCTION enforce_plan_fee_schedule_firm();

-- History: a change is a new effective_on, never an edit or a removal.
CREATE FUNCTION reject_plan_fee_schedule_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Plan Fee Schedule rows are dated history; record a new effective_on instead';
END;
$$;
CREATE TRIGGER plan_fee_schedule_immutable
    BEFORE UPDATE OR DELETE ON plan_fee_schedule
    FOR EACH ROW EXECUTE FUNCTION reject_plan_fee_schedule_mutation();
CREATE TRIGGER plan_fee_schedule_no_truncate
    BEFORE TRUNCATE ON plan_fee_schedule
    FOR EACH STATEMENT EXECUTE FUNCTION reject_plan_fee_schedule_mutation();

-- Migration: 20261107020000_add_project_plan_columns.sql
-- The legal-plan panel economics a plan matter carries (ENG-1269). Every
-- column is NULL until a plan assignment stages it, which is also how
-- reporting separates the Firm's three matter lines: commercial litigation
-- and pro bono leave all nine unset.
--
-- `legal_plan_id` points into the Firm's own `legal_plan` vocabulary. The
-- accessor ([`store::projects`]`::set_plan_columns`) proves the plan belongs
-- to the Project's Firm before writing; the foreign key is the backstop for
-- a writer that skips the accessor, the same role `contingency_term`'s
-- trigger plays for its tiers. The other plan columns are plain values by
-- design: a legacy or mirrored row always reads back.
--
-- `plan_matter_type` shares the closed vocabulary `plan_fee_schedule`
-- enforces and the assumption keys name, CHECKed here for any writer.
-- `plan_state` is a lowercase jurisdiction code as `plan_fee_schedule.state`
-- holds it. The three plan dates are DATE, and `kit_version` records the kit
-- version a matter applied (ENG-1271) for the digest's template-effect
-- comparison.
ALTER TABLE project ADD COLUMN legal_plan_id UUID REFERENCES legal_plan (id);
ALTER TABLE project ADD COLUMN plan_member_id TEXT;
ALTER TABLE project ADD COLUMN benefit_code TEXT;
ALTER TABLE project ADD COLUMN plan_matter_type TEXT CHECK (plan_matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance'));
ALTER TABLE project ADD COLUMN plan_state TEXT;
ALTER TABLE project ADD COLUMN plan_assigned_on DATE;
ALTER TABLE project ADD COLUMN plan_accepted_on DATE;
ALTER TABLE project ADD COLUMN plan_closed_on DATE;
ALTER TABLE project ADD COLUMN kit_version TEXT;

-- Migration: 20261107030000_add_time_entry_stage.sql
-- The Firm's stage vocabulary on captured time (ENG-1269): a Time Entry
-- carries which canonical step the minutes belong to, so plan reporting can
-- show where an hour went. Nullable — a captured entry keeps its minutes
-- while the nightly project update nags for the missing stage.
--
-- The stage comes from the Firm's own `stage_definition` vocabulary, never a
-- hardcoded enum, and it must be the matter Firm's vocabulary: the trigger
-- proves the same-Firm join the way `contingency_term` proves a tier's stage.

ALTER TABLE time_entry ADD COLUMN stage UUID REFERENCES stage_definition (id);

-- Reclassification is visible: the audit event vocabulary learns a kind, and
-- the update audit below journals every change. The constraint and the audit
-- allowlist extend the billing batch's list — the reservation kinds stay —
-- and the constraint is re-added under its auto-assigned name with the
-- extended list.
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed'));

-- A stage must belong to the entry's Project's own Firm.
CREATE FUNCTION enforce_time_entry_stage_firm() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    project_firm UUID;
BEGIN
    IF NEW.stage IS NULL THEN
        RETURN NEW;
    END IF;
    SELECT firm_id INTO project_firm FROM project WHERE id = NEW.project_id;
    IF NOT EXISTS (
        SELECT 1 FROM stage_definition s
        WHERE s.id = NEW.stage AND s.firm_id = project_firm
    ) THEN
        RAISE EXCEPTION 'A time entry stage must come from the matter Firm''s own vocabulary';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_stage_firm
    BEFORE INSERT OR UPDATE ON time_entry
    FOR EACH ROW EXECUTE FUNCTION enforce_time_entry_stage_firm();

-- The update audit extends to reclassification: `stage_changed` journals the
-- before and after states like an invoice or write-off, and refuses an event
-- that would record no change at all. Existing update rules are unchanged.
CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    actor_id UUID;
    event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF event_kind_value = 'stage_changed' AND OLD.stage IS NOT DISTINCT FROM NEW.stage THEN
        RAISE EXCEPTION 'A stage_changed audit event requires a stage change';
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

-- Migration: 20261107120000_person_directory_list_indexes.sql
-- The People directory reads one keyset page at a time (store::listing):
-- each sort walks a `(field, id)` index from the cursor, and the substring
-- filters (`ILIKE '%…%'`) ride trigram indexes instead of scanning every row.
--
-- `pg_trgm` is a trusted extension, so the migration login (the database
-- owner) may create it; `k8s/postgres/access/roles.sql` also creates it in
-- the superuser init path. The bootstrap is a DO block because the
-- canonical-SQL parser treats procedural blocks as opaque.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm') THEN
        CREATE EXTENSION pg_trgm;
    END IF;
END
$$;

CREATE INDEX person_name_id ON person (name, id);
CREATE INDEX person_email_id ON person (email, id);
CREATE INDEX person_name_trgm ON person USING gin (name gin_trgm_ops);
CREATE INDEX person_email_trgm ON person USING gin ((email::text) gin_trgm_ops);

-- Migration: 20261107130000_add_client_production_subfolder_slots.sql
-- LAW-215 declares the two Client Production subfolders — Agreements and
-- Screenshots — in the MatterFolder vocabulary. The project_folder slot check
-- still pins the pre-nested list, so reconciling a slot beneath Client
-- Production fails its insert. Widen the check in place; the slots are plain
-- text rows, so no data migration rides along.
ALTER TABLE project_folder DROP CONSTRAINT project_folder_slot_check;

ALTER TABLE project_folder ADD CONSTRAINT project_folder_slot_check CHECK (slot IN ( 'root', 'client_submissions', 'Client Production', 'Client Production/Agreements', 'Client Production/Screenshots', 'Correspondence (Served)', 'Discovery (Served)', 'Docket Filings', 'Court Rules', 'Engagement', 'Work Product', 'Work Product/Client Calls (Work Product)', 'Work Product/Correspondence (Work Product)', 'Work Product/Discovery (Work Product)', 'Work Product/Motions (Work Product)', 'Work Product/Pleadings (Work Product)', 'Work Product/Research (Work Product)', 'Work Product/Stipulations (Work Product)' ));

-- Migration: 20261107140000_add_asset_folder.sql
-- The matter folder a document is filed in (LAW-241): one of the Firm's
-- matter folders (`store::document_pointers::MatterFolder`), as the
-- pointer's `folder:` key spells it, persisted so the live matter files the
-- document where the pointer says. NULL for rows written before the field
-- existed and for rows whose placement is the kind's default; the write
-- seam (`store::assets::set_folder`) validates the value fails-closed.
ALTER TABLE asset ADD COLUMN folder TEXT;

-- Migration: 20261107150000_enable_postgis.sql
-- The privileged PostgreSQL roles Job provisions PostGIS for the ordinary migrator.
-- A fresh schema installed by the bootstrap superuser can create it directly.
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'postgis') THEN
        CREATE EXTENSION postgis WITH SCHEMA public;
    END IF;
END
$$;

-- Migration: 20261107160000_create_firm_assumption.sql
-- A Firm assumption: the stated premise the CEO digest checks actuals
-- against and a Kit resolves at run time (ENG-1264). `key` is a dotted path
-- from the repository's public `assumptions/schema.yaml` catalog, which
-- carries keys, types, and null defaults — never a Firm's values. The
-- values are Firm data, versioned and only ever added to: an assumption
-- change is a new version, so the history is the table
-- (docs/glossary/firm-assumption.md).
CREATE TABLE firm_assumption (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value JSONB NOT NULL,
    version INTEGER NOT NULL CHECK (version > 0),
    set_by UUID NOT NULL REFERENCES person(id),
    set_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    reason TEXT,
    UNIQUE (firm_id, key, version)
);
CREATE INDEX firm_assumption_current ON firm_assumption (firm_id, key, version DESC);

-- History: an assumption change is a new version, never an edit or a removal.
CREATE FUNCTION reject_firm_assumption_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Firm Assumption rows are versioned history; record a new version instead';
END;
$$;
CREATE TRIGGER firm_assumption_immutable
    BEFORE UPDATE OR DELETE ON firm_assumption
    FOR EACH ROW EXECUTE FUNCTION reject_firm_assumption_mutation();
CREATE TRIGGER firm_assumption_no_truncate
    BEFORE TRUNCATE ON firm_assumption
    FOR EACH STATEMENT EXECUTE FUNCTION reject_firm_assumption_mutation();

-- Migration: 20261107170000_create_astrocartography_reference_geometry.sql
CREATE TABLE astrocartography_reference_geometry (
    specimen_sha256 TEXT NOT NULL CHECK (specimen_sha256 ~ '^[0-9a-f]{64}$'),
    instant_utc TIMESTAMPTZ NOT NULL,
    body TEXT NOT NULL,
    angle TEXT NOT NULL,
    segments geometry(MultiLineString,4326) NOT NULL,
    PRIMARY KEY (specimen_sha256, body, angle),
    CHECK (NOT ST_IsEmpty(segments) AND ST_IsValid(segments))
);

CREATE INDEX astrocartography_reference_geometry_segments
    ON astrocartography_reference_geometry USING gist (segments);

-- Fixed Sun MC from webapp/src/assets/world-specimen-lines.json. Its 181
-- ordered vertices lie on one meridian, sampled at integer latitudes.
DO $$
BEGIN
    INSERT INTO astrocartography_reference_geometry (specimen_sha256, instant_utc, body, angle, segments)
    SELECT 'ab699abf3265459b1a9a25d46ab20211e4adf35610898fc7f165e9a28e6f496d',
           TIMESTAMPTZ '2000-01-01 12:00:00+00', 'sun', 'mc',
           ST_Multi(ST_SetSRID(ST_MakeLine(ST_MakePoint(0.8198348255188534, latitude) ORDER BY latitude), 4326))
    FROM generate_series(-90, 90) AS latitude;

    -- The migrator owns this immutable reference.
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'navigator_app') THEN
        GRANT SELECT ON astrocartography_reference_geometry TO navigator_app;
        REVOKE INSERT, UPDATE, DELETE ON astrocartography_reference_geometry FROM navigator_app;
    END IF;
END
$$;

-- Migration: 20261108000000_add_project_client_dri.sql
-- The Project's client DRI Person — the client a CLIENT_DRI special question
-- and a `project.client_dri` Clause binding resolve to. NULL until recorded;
-- the write seam (`store::projects::set_client_dri_person_id`) validates the
-- value fails-closed against the matter's own participation rows.
ALTER TABLE project ADD COLUMN client_dri_person_id UUID REFERENCES person(id);

-- Migration: 20261108120000_seed_sun_lower_meridian.sql
-- Fixed Sun IC from webapp/src/assets/world-specimen-lines.json.
-- Subtract 360 from the source longitude to store signed WGS84 coordinates.
DO $$
BEGIN
    INSERT INTO astrocartography_reference_geometry (specimen_sha256, instant_utc, body, angle, segments)
    SELECT 'ab699abf3265459b1a9a25d46ab20211e4adf35610898fc7f165e9a28e6f496d',
           TIMESTAMPTZ '2000-01-01 12:00:00+00', 'sun', 'ic',
           ST_Multi(ST_SetSRID(ST_MakeLine(ST_MakePoint(-179.18016517448115, latitude) ORDER BY latitude), 4326))
    FROM generate_series(-90, 90) AS latitude;
END
$$;

-- Migration: 20261108130000_add_notation_creation_attempt.sql
CREATE TABLE notation_creation_attempt (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    template_code text NOT NULL,
    respondent_id uuid NOT NULL,
    failed_at timestamptz NOT NULL DEFAULT now(),
    notation_id uuid
);

CREATE INDEX notation_creation_attempt_project_idx
    ON notation_creation_attempt (project_id, template_code, respondent_id)
    WHERE notation_id IS NULL;

-- Migration: 20261108140000_add_project_plan_case_number.sql
-- The Plan Case Number (docs/glossary/plan-case-number.md): the number a
-- Legal Plan gave one referral — ARAG's CaseAssist number, LegalEASE's
-- member case number — verbatim. Every plan email and claim cites it, so it
-- is the key that links a plan matter back to how it is paid. NULL for a
-- matter no plan referred. The accessor
-- ([`store::projects`]`::set_plan_columns`) checks its shape.
ALTER TABLE project ADD COLUMN plan_case_number TEXT;

-- Migration: 20261109120000_add_project_status_transition.sql
CREATE TABLE project_status_transition (
    sequence BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    from_status TEXT CHECK (from_status IN ('open', 'closed', 'archived')),
    to_status TEXT NOT NULL CHECK (to_status IN ('open', 'closed', 'archived')),
    effective_at TIMESTAMPTZ,
    recorded_at TIMESTAMPTZ,
    reason TEXT,
    attesting_person_id UUID,
    closed_at TEXT,
    closure_reason TEXT,
    CHECK (from_status IS NULL OR (effective_at IS NOT NULL AND recorded_at IS NOT NULL)),
    CHECK (to_status <> 'open' OR (closed_at IS NULL AND closure_reason IS NULL))
);

CREATE INDEX project_status_transition_project_sequence
    ON project_status_transition (project_id, sequence DESC);

-- The compatibility mirror may still supply a Project image. Once the ledger
-- owns its lifecycle, only a new transition can change these three columns.
CREATE FUNCTION project_status_project_lifecycle() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    latest project_status_transition;
BEGIN
    SELECT * INTO latest FROM project_status_transition
    WHERE project_id = NEW.id ORDER BY sequence DESC LIMIT 1;
    IF FOUND THEN
        NEW.status := latest.to_status;
        NEW.closed_at := latest.closed_at;
        NEW.closure_reason := latest.closure_reason;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER project_status_project_lifecycle
    BEFORE UPDATE ON project FOR EACH ROW EXECUTE FUNCTION project_status_project_lifecycle();

CREATE FUNCTION project_status_apply_transition() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    UPDATE project SET status = NEW.to_status, closed_at = NEW.closed_at,
        closure_reason = NEW.closure_reason WHERE id = NEW.project_id;
    RETURN NEW;
END;
$$;

CREATE TRIGGER project_status_apply_transition
    AFTER INSERT ON project_status_transition
    FOR EACH ROW EXECUTE FUNCTION project_status_apply_transition();

CREATE FUNCTION project_status_guard_transition() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    current_status TEXT;
    latest_sequence BIGINT;
BEGIN
    SELECT status INTO STRICT current_status FROM project WHERE id = NEW.project_id FOR UPDATE;
    SELECT max(sequence) INTO latest_sequence FROM project_status_transition WHERE project_id = NEW.project_id;
    IF NEW.from_status IS NULL THEN
        IF latest_sequence IS NOT NULL OR NEW.to_status <> current_status THEN
            RAISE EXCEPTION 'Project lifecycle baseline must reflect the current Project';
        END IF;
    ELSIF NEW.from_status <> current_status
        OR (current_status = 'archived' AND NEW.to_status <> 'archived')
        OR NEW.sequence <= latest_sequence THEN
        RAISE EXCEPTION 'Project lifecycle transition conflicts with the current Project';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER project_status_guard_transition
    BEFORE INSERT ON project_status_transition
    FOR EACH ROW EXECUTE FUNCTION project_status_guard_transition();

CREATE FUNCTION project_status_protect_history() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' AND NOT EXISTS (SELECT 1 FROM project WHERE id = OLD.project_id) THEN
        RETURN OLD;
    END IF;
    RAISE EXCEPTION 'Project lifecycle history is append-only';
END;
$$;

CREATE TRIGGER project_status_protect_history
    BEFORE UPDATE OR DELETE ON project_status_transition
    FOR EACH ROW EXECUTE FUNCTION project_status_protect_history();

-- Migration: 20261110000000_create_forgejo_push_webhook_journal.sql
-- The Forgejo push webhook journal: every verified push delivery journaled
-- before its consumption. Journal-first is what makes delivery recoverable —
-- a death mid-consumption leaves the receipt replayable, and the boot-time
-- replay sweep drains re-consumable receipts (pending or failed) oldest-first.
-- `delivered` and `skipped` are terminal; `failed` is re-consumable, and a
-- failed attempt names itself in `failure_detail`. The D2 analysis columns
-- stay NULL until the change analysis fills them, so a delivery crash after
-- analysis never re-reads the Forgejo API. A Forgejo redelivery re-sends the
-- same body under a new delivery id, so deduplication is content-based: the
-- unique event index is the (repository, ref updates) pair the store derives.
CREATE TABLE IF NOT EXISTS "forgejo_push_webhook_journal" (
    "id" UUID NOT NULL PRIMARY KEY,
    "delivered_at" TIMESTAMPTZ NOT NULL,
    "repo_full_name" TEXT NOT NULL,
    "ref_updates" JSONB NOT NULL,
    "event_key" TEXT NOT NULL,
    "payload" TEXT NOT NULL,
    "status" TEXT NOT NULL CHECK (status IN ('pending', 'analyzed', 'delivered', 'failed', 'skipped')),
    "failure_detail" TEXT,
    "change_id" TEXT,
    "author" TEXT,
    "description_summary" TEXT,
    "stats" JSONB,
    "conflict_signal" BOOLEAN,
    "inserted_at" TIMESTAMPTZ NOT NULL,
    "updated_at" TIMESTAMPTZ NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS forgejo_push_webhook_journal_event
    ON "forgejo_push_webhook_journal" ("event_key");
CREATE INDEX IF NOT EXISTS forgejo_push_webhook_journal_reconsumable
    ON "forgejo_push_webhook_journal" ("inserted_at")
    WHERE "status" IN ('pending', 'failed');

-- Migration: 20261110120000_add_lead_consent_call_opt_in.sql
-- The callback choice a Lead makes beside the SMS one
-- (docs/glossary/lead-consent.md): the exact wording shown and whether the
-- box was ticked. Rows captured before the choice existed carry no wording
-- and no consent to a call.
ALTER TABLE lead_consent ADD COLUMN call_consent_version TEXT;
ALTER TABLE lead_consent ADD COLUMN call_opt_in BOOLEAN NOT NULL DEFAULT false;

-- Migration: 20261110130000_inbox_conversation_trashed_at.sql
-- When a Conversation was moved to the Inbox trash; NULL while it is in the
-- Inbox. Trash hides the Conversation from the Inbox lists and nothing else:
-- no row is removed, and a new inbound Message clears the stamp. See the
-- `Inbox Trash` glossary term.
ALTER TABLE inbox_conversation ADD COLUMN trashed_at TIMESTAMPTZ;

-- Migration: 20261111120000_add_matter_caption_signed_on.sql
-- The signing date a pleading's date line prints, `Dated this <ordinal> day
-- of <Month>, <year>` (LAW-242). Sourced only from the matter manifest's
-- `signed_on:`; NULL while the lawyer has not set a signing date.
ALTER TABLE matter_caption ADD COLUMN signed_on TEXT;

-- Migration: 20261112000000_add_costs_project_folder_slot.sql
-- The fixed Costs folder is provisioned beside the other top-level Matter Folders.
ALTER TABLE project_folder DROP CONSTRAINT project_folder_slot_check;

ALTER TABLE project_folder ADD CONSTRAINT project_folder_slot_check CHECK (slot IN ( 'root', 'client_submissions', 'Client Production', 'Client Production/Agreements', 'Client Production/Screenshots', 'Correspondence (Served)', 'Costs', 'Discovery (Served)', 'Docket Filings', 'Court Rules', 'Engagement', 'Work Product', 'Work Product/Client Calls (Work Product)', 'Work Product/Correspondence (Work Product)', 'Work Product/Discovery (Work Product)', 'Work Product/Motions (Work Product)', 'Work Product/Pleadings (Work Product)', 'Work Product/Research (Work Product)', 'Work Product/Stipulations (Work Product)' ));

-- Migration: 20261114140000_matter_record_line_indexes.sql
-- Matter authority enforces in PostgreSQL the one-row-per-line rules the
-- SurrealDB schema enforces, under the same index names.
CREATE UNIQUE INDEX estate_asset_line ON estate_asset (project_id, category, description);
CREATE UNIQUE INDEX fiduciary_role_order ON fiduciary_role (project_id, role, successor_order);
CREATE UNIQUE INDEX cap_table_holding_line ON cap_table_holding (project_id, holder_id, share_class);

-- Migration: 20261114150000_identity_authority_constraints.sql
-- Uniqueness PostgreSQL enforces itself once People authority writes identity
-- detail. SurrealDB holds the same rules as UNIQUE indexes, so mirrored rows
-- already satisfy them.

-- One Entity per Firm anchor key: the claim a second anchor collides with.
CREATE UNIQUE INDEX entity_firm_anchor_key ON entity (firm_anchor_key)
    WHERE firm_anchor_key IS NOT NULL;

-- One row per number per Person.
CREATE UNIQUE INDEX person_phone_pair ON person_phone (person_id, e164);

-- Migration: 20261114170000_catalog_authority_jurisdiction_constraints.sql
-- Under the catalog authority a Jurisdiction's type stays in the closed set the
-- SurrealDB schema asserts.
ALTER TABLE jurisdiction ADD CONSTRAINT jurisdiction_type_closed CHECK (jurisdiction_type IN ('state', 'country', 'global'));

-- Migration: 20261114180000_create_plan_intake_and_upload_session_folder.sql
-- `plan_intake` and `document_upload_session` are born in PostgreSQL: whenever
-- `NAVIGATOR_POSTGRES_HOST` is set the application reads and writes them here,
-- with no write mirror.

-- The matter folder an Upload Session files into at completion (LAW-241).
ALTER TABLE document_upload_session ADD COLUMN folder text;

-- One staged plan-assignment notice per inbound provider email, held for an
-- attorney's attested acceptance; `accepted` rows name the opened Project and
-- `declined` rows keep their reason for the audit trail. Staging is idempotent
-- per `source_message_id`. The Firm, People, Entity, Project, and inbox
-- references are plain UUIDs: those rows' authority is still selected per
-- deployment, so a staged notice never waits on their PostgreSQL copy.
-- `conflict_summary` holds one conflict finding per line.
CREATE TABLE plan_intake (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL,
    conversation_id UUID NOT NULL,
    source_message_id UUID NOT NULL UNIQUE,
    provider TEXT NOT NULL,
    member_name TEXT,
    member_email TEXT,
    member_person_id UUID,
    member_entity_id UUID,
    plan_member_id TEXT,
    benefit_code TEXT,
    plan_number TEXT,
    plan_matter_type TEXT NOT NULL,
    plan_state TEXT,
    assigned_at TIMESTAMPTZ NOT NULL,
    legal_plan_id UUID,
    legal_plan_name TEXT,
    plan_portal_only BOOLEAN NOT NULL,
    fee_covered_benefit TEXT,
    fee_plan_fee_cents INTEGER,
    fee_supplemental_flat_cents INTEGER,
    fee_supplemental_hourly_cents INTEGER,
    fee_effective_on DATE,
    conflict_summary TEXT NOT NULL,
    conflict_blocking BOOLEAN NOT NULL,
    conflict_checked BOOLEAN NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('staged', 'accepted', 'declined')),
    project_id UUID,
    accepted_by UUID,
    decided_at TIMESTAMPTZ,
    decline_reason TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX plan_intake_firm ON plan_intake (firm_id, assigned_at DESC);

-- Migration: 20261114190000_add_firm_portal_theme_brand.sql
-- A Firm's Portal Theme Brand: the key of one Brand the Firm owns, whose look
-- every `/app` page reached through the Firm's hosts wears. NULL keeps each
-- host's own Brand. `store::firms::update` checks that the Firm owns the
-- Brand, and the `/app` resolver re-checks it, so a Brand later moved to
-- another Firm stops theming this one's portal.
ALTER TABLE firm ADD COLUMN portal_theme_brand_key TEXT;

-- Migration: 20261114210000_scope_manual_relationship_logs.sql
-- Manual entries have an owning Firm and a view scope. Other audit writers
-- retain their existing contract. The original Firm id survives Firm deletion.
ALTER TABLE relationship_log ADD COLUMN firm_id UUID;
ALTER TABLE relationship_log ADD COLUMN graph_scope TEXT;
ALTER TABLE relationship_log ADD CONSTRAINT relationship_log_firm_scope CHECK ((graph_scope IS NULL) = (firm_id IS NULL));
ALTER TABLE relationship_log ADD CONSTRAINT relationship_log_graph_scope CHECK (graph_scope IS NULL OR (actor_person_id IS NOT NULL AND subject_type IN ('person', 'entity') AND ((graph_scope = 'project' AND project_id IS NOT NULL) OR (graph_scope IN ('attorney', 'firm') AND project_id IS NULL))));

CREATE INDEX relationship_log_graph_firm
    ON relationship_log (firm_id, inserted_at DESC, id DESC)
    WHERE graph_scope IN ('project', 'firm');
CREATE INDEX relationship_log_graph_attorney
    ON relationship_log (actor_person_id, inserted_at DESC, id DESC)
    WHERE graph_scope IN ('project', 'attorney');
CREATE INDEX relationship_log_graph_project
    ON relationship_log (project_id, inserted_at DESC, id DESC)
    WHERE graph_scope = 'project';

-- Migration: 20261115150000_create_product_catalog_history.sql
-- Preserve historical billing catalog rows by their original UUID.
CREATE TABLE product (
    id UUID PRIMARY KEY,
    account_code TEXT NOT NULL,
    active BOOLEAN NOT NULL,
    billing_kind TEXT NOT NULL,
    cadence TEXT NOT NULL,
    code TEXT NOT NULL,
    currency TEXT NOT NULL,
    display_name TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL,
    list_price_cents BIGINT NOT NULL,
    matter_close_template_code TEXT,
    retainer_template_code TEXT,
    updated_at TIMESTAMPTZ NOT NULL,
    xero_item_code TEXT
);

-- Migration: 20261115160000_create_person_calendar.sql
-- An Attorney Calendar: a Google Calendar id recorded on a Person so the
-- Firm can read free/busy, and so that Person can read their own events.
-- `primary` is the one calendar whose event details the signed-in Person may
-- read. `freebusy` is an extra calendar they chose to share as busy time.
-- A Google OIDC subject is not a calendar id (docs/glossary/attorney-calendar.md).
CREATE TABLE person_calendar (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('primary', 'freebusy')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (person_id, calendar_id)
);
CREATE UNIQUE INDEX person_calendar_one_primary
    ON person_calendar (person_id)
    WHERE kind = 'primary';

-- Migration: 20261115170000_add_firm_calendar_settings.sql
CREATE TABLE firm_calendar_settings (
    firm_id uuid PRIMARY KEY REFERENCES firm(id) ON DELETE CASCADE,
    google_workspace_owner text
);

-- Migration: 20261116080000_create_inbox_attachment_filing.sql
CREATE TABLE inbox_attachment_filing (
    id UUID PRIMARY KEY,
    message_id UUID NOT NULL REFERENCES message(id),
    project_id UUID NOT NULL REFERENCES project(id),
    attachment_asset_id UUID NOT NULL REFERENCES asset(id),
    approval JSONB NOT NULL UNIQUE,
    attempt INTEGER NOT NULL DEFAULT 1 CHECK (attempt > 0),
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'filed', 'failed')),
    result_asset_id UUID REFERENCES asset(id),
    failure_code TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((state = 'filed') = (result_asset_id IS NOT NULL)),
    CHECK ((state = 'failed') = (failure_code IS NOT NULL))
);
CREATE INDEX inbox_attachment_filing_pending
    ON inbox_attachment_filing (inserted_at, id) WHERE state = 'pending';

-- Migration: 20261116120000_add_clause_heading_and_aliases.sql
-- Reserved-heading data on the shared Clause read model (ENG-1091 · LAW-142).
-- `rules/clauses/library.yaml` is the source of truth; these columns mirror
-- the optional `heading:` and `aliases:` keys a library version may declare.
ALTER TABLE clause ADD COLUMN heading TEXT;

ALTER TABLE clause ADD COLUMN aliases JSONB;

-- Migration: 20261116190000_create_project_calendar_grant.sql
-- Direct reader grants managed by Project Calendar reconciliation.
CREATE TABLE project_calendar_grant (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    firm_id UUID NOT NULL REFERENCES firm(id),
    calendar_id TEXT NOT NULL,
    email TEXT NOT NULL,
    notified BOOLEAN NOT NULL DEFAULT false,
    PRIMARY KEY (project_id, firm_id, calendar_id, email)
);

-- Migration: 20261116200000_add_task_handoff.sql
ALTER TABLE project_task ADD COLUMN handoff JSONB;

-- Migration: 20261116210000_matter_page_document_revision.sql
ALTER TABLE matter_page ADD COLUMN document_revision TEXT;

-- Migration: 20261116220000_create_evidence_share.sql
CREATE TABLE evidence_share (
    id uuid PRIMARY KEY,
    project_id uuid NOT NULL,
    asset_id uuid NOT NULL,
    sha256 text NOT NULL,
    recipient_email text NOT NULL,
    created_by uuid NOT NULL,
    terms text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '14 days',
    revoked_at timestamptz,
    accepted_by uuid,
    accepted_at timestamptz,
    opens bigint NOT NULL DEFAULT 0,
    downloads bigint NOT NULL DEFAULT 0,
    CHECK ((accepted_by IS NULL) = (accepted_at IS NULL))
);

CREATE INDEX evidence_share_document ON evidence_share (project_id, asset_id, created_at DESC);

CREATE TABLE evidence_share_usage (
    day date PRIMARY KEY,
    opens bigint NOT NULL,
    downloads bigint NOT NULL
);

-- Migration: 20261116230000_add_matter_page_media.sql
ALTER TABLE matter_page ADD COLUMN media JSONB;
ALTER TABLE evidence_share ADD COLUMN media JSONB NOT NULL DEFAULT '[]'::jsonb;

-- Migration: 20261117000000_create_docusign_completion.sql
CREATE TABLE docusign_completion (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    account_id UUID NOT NULL,
    envelope_id UUID NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'review', 'filed')),
    review_reason TEXT,
    notified_at TIMESTAMPTZ,
    project_id UUID REFERENCES project(id) ON DELETE SET NULL,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (firm_id, account_id, envelope_id)
);

CREATE INDEX docusign_completion_pending
    ON docusign_completion (next_attempt_at)
    WHERE status = 'pending';

CREATE TABLE docusign_completion_cursor (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    account_id UUID NOT NULL,
    checked_through TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (firm_id, account_id)
);

-- Migration: 20261117000100_add_stripe_draft_to_billing_batch.sql
ALTER TABLE matter_billing_batch ALTER COLUMN xero_contact_id DROP NOT NULL;
ALTER TABLE matter_billing_batch ADD COLUMN stripe_account_id TEXT;
ALTER TABLE matter_billing_batch ADD COLUMN stripe_iolta BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE matter_billing_batch ADD COLUMN stripe_invoice_id TEXT;
ALTER TABLE matter_billing_batch ADD CONSTRAINT matter_billing_batch_issuer CHECK ((stripe_account_id IS NULL AND NOT stripe_iolta AND stripe_invoice_id IS NULL AND xero_contact_id IS NOT NULL) OR (stripe_account_id IS NOT NULL AND xero_contact_id IS NULL AND xero_invoice_id IS NULL));

-- Migration: 20261117120000_add_accounting_authority_constraints.sql
-- The accounting tables hold the application's authority for these rows once
-- NAVIGATOR_POSTGRES_HOST is set, so the unique semantics SurrealDB's schema
-- enforces on the same tables must hold here too: one pooled IOLTA account
-- per state, and one allocation line per (withdrawal, invoice) pair.
CREATE UNIQUE INDEX iolta_account_jurisdiction_key ON iolta_account (jurisdiction_id);
CREATE UNIQUE INDEX iolta_allocation_withdrawal_invoice_key
    ON iolta_allocation (withdrawal_id, xero_invoice_id);

-- Migration: 20261117130000_add_case_authority_constraints.sql
-- The litigation tables hold the application's authority for these rows once
-- NAVIGATOR_POSTGRES_HOST is set, so the unique semantics SurrealDB's schema
-- enforces on the same tables must hold here too: one docket entry per
-- (case, entry number), one discovery set per (case, device, set number),
-- and one discovery item per (request, item number).
CREATE UNIQUE INDEX case_docket_entry_case_number
    ON case_docket_entry (case_id, entry_number);
CREATE UNIQUE INDEX discovery_request_case_device_set
    ON discovery_request (case_id, device, set_number);
CREATE UNIQUE INDEX discovery_item_request_number
    ON discovery_item (discovery_request_id, item_number);

-- Migration: 20261117140000_add_review_authority_constraints.sql
-- The review tables hold the application's authority for these rows once
-- NAVIGATOR_POSTGRES_HOST is set, so the unique semantics SurrealDB's schema
-- enforces on the same tables must hold here too: one review document per
-- (notation, kind) — the slot `store::review_documents::upsert_draft` races
-- through — and the index the sidebar's per-document comment read uses.
CREATE UNIQUE INDEX review_document_notation_kind
    ON review_document (notation_id, kind);
CREATE INDEX document_comment_review_document
    ON document_comment (review_document_id);

-- Migration: 20261117150000_add_signature_authority_constraints.sql
-- The signature, verification, and notarization tables hold the application's
-- authority for these rows once NAVIGATOR_POSTGRES_HOST is set, so the unique
-- semantics SurrealDB's schema enforces on the same tables must hold here too:
-- one envelope per (provider, provider_id) — the correlation key
-- `store::signatures::record_request` and `store::notarizations::record_request`
-- lose races through — and the notation and citation indexes the modules'
-- ordered reads use.
CREATE UNIQUE INDEX signature_provider_request
    ON "signature" (provider, provider_id);
CREATE INDEX signature_notation
    ON "signature" (notation_id, inserted_at);
CREATE UNIQUE INDEX notarization_provider_request
    ON "notarization" (provider, provider_id);
CREATE INDEX notarization_notation
    ON "notarization" (notation_id, inserted_at);
CREATE INDEX verification_citation
    ON "verification" (citation_id, id);

-- Migration: 20261117160000_signature_notation_reference.sql
ALTER TABLE signature ADD CONSTRAINT signature_notation_id_fkey FOREIGN KEY (notation_id) REFERENCES notation(id) NOT VALID;

-- Migration: 20261117170000_notation_document_authority.sql
-- Canonical writers serialize with reset through the Notation parent.
-- Imported historical orphans remain representable; physical reference
-- validation follows the scoped import's reference proof.
CREATE UNIQUE INDEX notation_document_notation ON notation_document (notation_id);
CREATE INDEX notation_document_version_document
    ON notation_document_version (document_id, inserted_at, id);

-- Migration: 20261117190000_add_satellite_authority_constraints.sql
-- Preserve source uniqueness at the PostgreSQL command boundary. Historical
-- record links remain importable without requiring their parent to exist.
ALTER TABLE expunge_record ADD CONSTRAINT expunge_record_category CHECK (category IN ('privilege', 'sealing', 'client_request', 'retention'));
ALTER TABLE expunge_request ADD CONSTRAINT expunge_request_status CHECK (status IN ('pending', 'authorized', 'denied'));
CREATE UNIQUE INDEX efiling_transaction_id ON efiling_transactions(project_id, transaction_id);
ALTER TABLE efiling_transactions ADD CONSTRAINT efiling_transaction_status CHECK (status IN ('submitted', 'accepted', 'rejected', 'unknown'));
CREATE UNIQUE INDEX social_oauth_attempt_state ON social_oauth_attempt(state_hash);
ALTER TABLE social_oauth_attempt ADD CONSTRAINT social_oauth_provider CHECK (provider IN ('facebook', 'instagram', 'threads', 'youtube', 'linkedin', 'x', 'tiktok'));
-- Optional citation pins preserve absent SQL NULL separately from explicit JSON null.
ALTER TABLE citation ALTER COLUMN source_pin DROP NOT NULL;
ALTER TABLE citation ALTER COLUMN draft_pin DROP NOT NULL;

-- Migration: 20261117200000_scope_mirror_backfill_runs.sql
-- Scoped enrollments share the existing run/checkpoint ledger and importer lock.
-- Global completion is deliberately distinct from family activation.
ALTER TABLE mirror_backfill_run ADD COLUMN scope TEXT NOT NULL DEFAULT 'global' CHECK (scope <> '');
ALTER TABLE mirror_backfill_run ADD COLUMN source_receipt JSONB;
ALTER TABLE mirror_backfill_run ADD COLUMN source_receipt_history JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(source_receipt_history) = 'array');
ALTER TABLE mirror_backfill_run ADD CONSTRAINT mirror_backfill_scope_receipt CHECK ((scope = 'global' AND source_receipt IS NULL) OR (scope <> 'global' AND source_receipt IS NOT NULL AND jsonb_typeof(source_receipt) = 'object'));
ALTER TABLE mirror_backfill_checkpoint ADD COLUMN verification JSONB CHECK (verification IS NULL OR jsonb_typeof(verification) = 'object');
CREATE INDEX mirror_backfill_run_scope ON mirror_backfill_run (scope, status);

-- Migration: 20261118160000_purchase_stripe.sql
-- Hosted subscription checkout retains the accepted terms and the account
-- whose customer and subscription identifiers the application may manage.
ALTER TABLE purchase ADD COLUMN stripe_firm_id UUID;
ALTER TABLE purchase ADD COLUMN stripe_account_id TEXT;
ALTER TABLE purchase ADD COLUMN stripe_checkout_session_id TEXT UNIQUE;
ALTER TABLE purchase ADD COLUMN stripe_customer_id TEXT;
ALTER TABLE purchase ADD COLUMN stripe_subscription_id TEXT UNIQUE;
ALTER TABLE purchase ADD COLUMN stripe_period_end TIMESTAMPTZ;
ALTER TABLE purchase ADD COLUMN stripe_cancel_at_period_end BOOLEAN NOT NULL DEFAULT FALSE;
ALTER TABLE purchase ADD COLUMN renewal_terms TEXT;
ALTER TABLE purchase ADD COLUMN renewal_consented_at TIMESTAMPTZ;
ALTER TABLE purchase ADD COLUMN renewal_cancelled_at TIMESTAMPTZ;
ALTER TABLE purchase ADD COLUMN access_ends_at TIMESTAMPTZ;

ALTER TABLE purchase DROP CONSTRAINT purchase_state_check;
ALTER TABLE purchase ADD CONSTRAINT purchase_state_check CHECK ( state IN ('complimentary', 'invoicing', 'invoiced', 'active', 'expired') );
ALTER TABLE purchase DROP CONSTRAINT purchase_check1;
ALTER TABLE purchase ADD CONSTRAINT purchase_provider_receipt CHECK ( state NOT IN ('invoiced', 'active') OR ((xero_invoice_id IS NOT NULL) <> (stripe_checkout_session_id IS NOT NULL)) );
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_admission CHECK ( (stripe_account_id IS NULL AND stripe_firm_id IS NULL) OR (stripe_account_id IS NOT NULL AND stripe_firm_id IS NOT NULL AND cadence <> 'once' AND renewal_terms IS NOT NULL AND btrim(renewal_terms) <> '' AND renewal_consented_at IS NOT NULL AND xero_invoice_id IS NULL) );
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_activation CHECK ( stripe_account_id IS NULL OR state <> 'active' OR (stripe_customer_id IS NOT NULL AND stripe_subscription_id IS NOT NULL AND stripe_period_end IS NOT NULL) );

-- A Client cannot open monthly and yearly Stripe checkout concurrently.
CREATE UNIQUE INDEX purchase_one_stripe_subscription ON purchase (person_id)
    WHERE stripe_account_id IS NOT NULL AND renewal_cancelled_at IS NULL AND state <> 'expired';

-- Migration: 20261118210000_preserve_deployment_change_context.sql
-- The authenticated envelope includes the exact timestamp spelling, not its instant.
ALTER TABLE deployment_secret_change ADD COLUMN inserted_at_text TEXT;

-- Migration: 20261119010000_create_project_pull_request_notice.sql
-- One Slack message per Project pull request: where the notice was posted, so
-- each later report of the same pull request edits that message in place.
CREATE TABLE project_pull_request_notice (
    project_id UUID NOT NULL,
    number INTEGER NOT NULL CHECK (number > 0),
    channel_id TEXT NOT NULL CHECK (channel_id <> ''),
    message_ts TEXT NOT NULL CHECK (message_ts <> ''),
    inserted_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (project_id, number)
);

-- Migration: 20261119020000_email_summary_recovery.sql
-- A receipt has one durable recovery owner across admission, delivery reopening and child completion.
ALTER TABLE email_receipt ADD COLUMN summary_recovery_operation UUID;

-- Migration: 20261119030000_project_slack_delivery.sql
-- A captured posted-event history is not permission to activate native callers.
CREATE TABLE durable_object_handover (
    capture_id UUID PRIMARY KEY,
    capture_version INTEGER NOT NULL CHECK (capture_version = 1),
    origin TEXT NOT NULL DEFAULT 'captured_source' CHECK (origin IN ('captured_source', 'fresh_native')),
    source_environment TEXT CHECK (length(source_environment) BETWEEN 1 AND 128),
    capture_sha256 TEXT CHECK (capture_sha256 ~ '^[0-9a-f]{64}$'),
    notation_machines INTEGER NOT NULL CHECK (notation_machines >= 0),
    slack_projects INTEGER NOT NULL CHECK (slack_projects >= 0),
    slack_posted_events INTEGER NOT NULL CHECK (slack_posted_events >= 0),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK ((origin = 'captured_source' AND source_environment IS NOT NULL AND capture_sha256 IS NOT NULL) OR
           (origin = 'fresh_native' AND source_environment IS NULL AND capture_sha256 IS NULL AND
            notation_machines = 0 AND slack_projects = 0 AND slack_posted_events = 0))
);

CREATE TABLE durable_object_ownership (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    ownership_epoch UUID NOT NULL UNIQUE,
    capture_id UUID NOT NULL REFERENCES durable_object_handover(capture_id),
    activated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE project_slack_handover (
    project_id UUID PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    ownership_epoch UUID NOT NULL,
    capture_id UUID REFERENCES durable_object_handover(capture_id),
    native_active BOOLEAN NOT NULL DEFAULT false,
    client_view_disposition TEXT NOT NULL
        CHECK (client_view_disposition IN ('posted', 'not_posted', 'unresolved')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (capture_id IS NOT NULL OR native_active)
);

CREATE TABLE project_slack_delivery (
    project_id UUID NOT NULL REFERENCES project_slack_handover(project_id) ON DELETE CASCADE,
    event_kind TEXT NOT NULL CHECK (event_kind IN ('main_push', 'client_view')),
    event_key TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, event_kind, event_key),
    CHECK ((event_kind = 'client_view' AND event_key = 'client-view') OR
           (event_kind = 'main_push' AND event_key ~ '^[0-9a-f]{7,40}:[1-9][0-9]*$'))
);

-- Migration: 20261119040000_project_slack_delivery_reconciliation.sql
-- Operator attribution and private evidence are distinct from captured Source evidence.
CREATE TABLE project_slack_delivery_reconciliation (
    operation_id UUID PRIMARY KEY,
    -- Historical attribution survives canonical deletion of an empty Project.
    project_id UUID NOT NULL,
    ownership_epoch UUID NOT NULL REFERENCES durable_object_ownership(ownership_epoch),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    evidence_reference UUID NOT NULL,
    decision TEXT NOT NULL CHECK (decision IN ('posted', 'verified_not_posted')),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (project_id, ownership_epoch),
    CHECK (operation_id <> '00000000-0000-0000-0000-000000000000'::uuid),
    CHECK (evidence_reference <> '00000000-0000-0000-0000-000000000000'::uuid)
);

CREATE FUNCTION preserve_project_slack_delivery_reconciliation() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Project Slack delivery reconciliation is immutable';
END;
$$;

CREATE TRIGGER project_slack_delivery_reconciliation_immutable
BEFORE UPDATE OR DELETE ON project_slack_delivery_reconciliation
FOR EACH ROW EXECUTE FUNCTION preserve_project_slack_delivery_reconciliation();

-- Migration: 20261119050000_create_database_origin.sql
-- Initial authority of an actually newly created application database.
-- Captured-source enrollment remains on its existing independently verified ledger.
CREATE TABLE database_origin (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    format_version INTEGER NOT NULL CHECK (format_version = 1),
    origin TEXT NOT NULL CHECK (origin = 'fresh_native'),
    creation_operation UUID NOT NULL UNIQUE,
    database_name TEXT NOT NULL,
    database_oid BIGINT NOT NULL CHECK (database_oid > 0),
    tier_id UUID NOT NULL,
    namespace_uid UUID NOT NULL,
    cluster_name TEXT NOT NULL CHECK (length(cluster_name) BETWEEN 1 AND 63),
    schema_contract JSONB NOT NULL CHECK (jsonb_typeof(schema_contract) = 'array'),
    authority_contract JSONB NOT NULL CHECK (jsonb_typeof(authority_contract) = 'array'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE FUNCTION protect_database_origin() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Database Origin is immutable';
END;
$$;
CREATE TRIGGER database_origin_immutable BEFORE UPDATE OR DELETE ON database_origin
    FOR EACH ROW EXECUTE FUNCTION protect_database_origin();

-- A durable intent binds a real schema upgrade before SQLx commits its DDL.
-- Only completion may change; interruption never licenses an unknown schema.
CREATE TABLE database_origin_upgrade (
    upgrade_operation UUID PRIMARY KEY,
    creation_operation UUID NOT NULL REFERENCES database_origin(creation_operation),
    predecessor_operation UUID NOT NULL UNIQUE,
    from_schema_contract JSONB NOT NULL CHECK (jsonb_typeof(from_schema_contract) = 'array'),
    to_schema_contract JSONB NOT NULL CHECK (jsonb_typeof(to_schema_contract) = 'array'),
    authority_contract JSONB NOT NULL CHECK (jsonb_typeof(authority_contract) = 'array'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    CHECK (upgrade_operation <> '00000000-0000-0000-0000-000000000000'::uuid),
    CHECK (predecessor_operation <> '00000000-0000-0000-0000-000000000000'::uuid),
    CHECK (upgrade_operation <> creation_operation),
    CHECK (upgrade_operation <> predecessor_operation)
);
CREATE FUNCTION protect_database_origin_upgrade() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL AND
       (to_jsonb(OLD) - 'completed_at') = (to_jsonb(NEW) - 'completed_at') THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Database Origin upgrade intent is immutable';
END;
$$;
CREATE TRIGGER database_origin_upgrade_immutable BEFORE UPDATE OR DELETE ON database_origin_upgrade
    FOR EACH ROW EXECUTE FUNCTION protect_database_origin_upgrade();
REVOKE ALL ON database_origin_upgrade FROM PUBLIC;

-- The runtime cannot SELECT the migration ledger. This fixed readonly attestation
-- exposes only schema versions/checksums, with no caller-selected SQL or relation.
CREATE FUNCTION database_origin_schema_contract() RETURNS JSONB
LANGUAGE plpgsql STABLE SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    RETURN (SELECT CASE WHEN bool_and(success)
        THEN jsonb_agg(jsonb_build_array(version, encode(checksum, 'hex')) ORDER BY version)
        ELSE NULL END
        FROM public._sqlx_migrations);
END;
$$;
REVOKE ALL ON FUNCTION database_origin_schema_contract() FROM PUBLIC;
REVOKE ALL ON database_origin FROM PUBLIC;

-- One policy is used after the operator's general runtime grants and by the
-- isolated least-privilege test. It confers no rights on its own caller.
CREATE FUNCTION protect_database_origin_runtime(runtime_role REGROLE) RETURNS VOID
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
DECLARE
    role_name TEXT;
BEGIN
    SELECT rolname INTO STRICT role_name FROM pg_catalog.pg_roles WHERE oid = runtime_role;
    EXECUTE format('REVOKE ALL ON TABLE public.database_origin, public.database_origin_upgrade FROM %I', role_name);
    EXECUTE format('GRANT SELECT ON TABLE public.database_origin, public.database_origin_upgrade TO %I', role_name);
    EXECUTE format('REVOKE ALL ON TABLE public.durable_object_handover, public.durable_object_ownership FROM %I', role_name);
    EXECUTE format('GRANT SELECT ON TABLE public.durable_object_handover, public.durable_object_ownership TO %I', role_name);
    EXECUTE format('GRANT EXECUTE ON FUNCTION public.database_origin_schema_contract() TO %I', role_name);
    EXECUTE format('REVOKE ALL ON FUNCTION public.protect_database_origin_runtime(regrole) FROM %I', role_name);
END;
$$;
REVOKE ALL ON FUNCTION protect_database_origin_runtime(REGROLE) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = 'navigator_app') THEN
        PERFORM public.protect_database_origin_runtime('navigator_app'::regrole);
    END IF;
END;
$$;

-- Migration: 20261119180000_add_firm_esign_provider.sql
-- The e-signature provider a Firm sends its signature requests through. NULL means DocuSign, the
-- provider every Firm used before this column. A Brand reaches its provider through `brand.firm_id`.
-- `store::signatures::SignatureProvider` is the registry that validates the value.
ALTER TABLE firm ADD COLUMN esign_provider TEXT;

-- Migration: 20261121000000_create_database_recovery.sql
-- A native restore retains its own creation identity and unverified source bytes.
-- Completion follows independent exact target validation behind the connection fence.
CREATE TABLE database_recovery (
    singleton BOOLEAN PRIMARY KEY DEFAULT true CHECK (singleton),
    recovery_operation UUID NOT NULL UNIQUE CHECK (recovery_operation <> '00000000-0000-0000-0000-000000000000'::uuid),
    creation_operation UUID NOT NULL REFERENCES database_origin(creation_operation),
    manifest_sha256 TEXT NOT NULL CHECK (manifest_sha256 ~ '^[0-9a-f]{64}$'),
    manifest_bytes BYTEA NOT NULL CHECK (octet_length(manifest_bytes) BETWEEN 1 AND 16777216),
    source_identity_bytes BYTEA NOT NULL CHECK (octet_length(source_identity_bytes) BETWEEN 1 AND 1048576),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    verified_plan_sha256 TEXT CHECK (verified_plan_sha256 ~ '^[0-9a-f]{64}$'),
    CHECK ((completed_at IS NULL) = (verified_plan_sha256 IS NULL)),
    CHECK (recovery_operation <> creation_operation)
);
CREATE FUNCTION protect_database_recovery() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.completed_at IS NULL AND NEW.completed_at IS NOT NULL AND
       NEW.verified_plan_sha256 IS NOT NULL AND
       (to_jsonb(OLD) - 'completed_at' - 'verified_plan_sha256') =
       (to_jsonb(NEW) - 'completed_at' - 'verified_plan_sha256') THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Database Recovery intent is immutable';
END;
$$;
CREATE TRIGGER database_recovery_immutable BEFORE UPDATE OR DELETE ON database_recovery
    FOR EACH ROW EXECUTE FUNCTION protect_database_recovery();
CREATE TRIGGER database_recovery_no_truncate BEFORE TRUNCATE ON database_recovery
    FOR EACH STATEMENT EXECUTE FUNCTION protect_database_recovery();
REVOKE ALL ON database_recovery FROM PUBLIC;
CREATE FUNCTION database_recovery_pending() RETURNS BOOLEAN
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog AS $$
    WITH actual AS (
        SELECT datname::text AS name,oid::bigint AS oid,shobj_description(oid,'pg_database') AS marker
        FROM pg_catalog.pg_database WHERE datname=current_database()
    )
    SELECT CASE WHEN EXISTS(SELECT 1 FROM public.database_recovery) THEN NOT EXISTS (
        SELECT 1 FROM public.database_recovery r JOIN public.database_origin o USING(creation_operation),actual a
        WHERE r.completed_at IS NOT NULL AND r.verified_plan_sha256 IS NOT NULL
        AND o.database_name=a.name AND o.database_oid=a.oid
        AND a.marker='navigator-native-origin-v1:'||r.creation_operation::text||':recovery:'||r.recovery_operation::text
    ) ELSE EXISTS(SELECT 1 FROM actual WHERE marker LIKE 'navigator-native-origin-v1:%:recovery:%') END;
$$;
REVOKE ALL ON FUNCTION database_recovery_pending() FROM PUBLIC;

CREATE OR REPLACE FUNCTION protect_database_origin_runtime(runtime_role REGROLE) RETURNS VOID
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
DECLARE
    role_name TEXT;
BEGIN
    SELECT rolname INTO STRICT role_name FROM pg_catalog.pg_roles WHERE oid = runtime_role;
    EXECUTE format('REVOKE ALL ON TABLE public.database_origin, public.database_origin_upgrade FROM %I', role_name);
    EXECUTE format('GRANT SELECT ON TABLE public.database_origin, public.database_origin_upgrade TO %I', role_name);
    EXECUTE format('REVOKE ALL ON TABLE public.durable_object_handover, public.durable_object_ownership FROM %I', role_name);
    EXECUTE format('GRANT SELECT ON TABLE public.durable_object_handover, public.durable_object_ownership TO %I', role_name);
    EXECUTE format('GRANT EXECUTE ON FUNCTION public.database_origin_schema_contract() TO %I', role_name);
    EXECUTE format('REVOKE ALL ON TABLE public.database_recovery FROM %I', role_name);
    EXECUTE format('GRANT EXECUTE ON FUNCTION public.database_recovery_pending() TO %I', role_name);
    EXECUTE format('REVOKE ALL ON FUNCTION public.protect_database_origin_runtime(regrole) FROM %I', role_name);
END;
$$;
REVOKE ALL ON FUNCTION protect_database_origin_runtime(REGROLE) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_catalog.pg_roles WHERE rolname = 'navigator_app') THEN
        PERFORM public.protect_database_origin_runtime('navigator_app'::regrole);
    END IF;
END;
$$;

-- Migration: 20261121100000_create_billing_annotation.sql
ALTER TABLE time_entry DROP CONSTRAINT time_entry_source_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_source_check CHECK (source IN ('timer', 'manual', 'jujutsu'));

CREATE TABLE billing_annotation (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    attorney_id UUID NOT NULL REFERENCES person(id),
    change_id TEXT NOT NULL CHECK (change_id ~ '^[k-z]{32}$'),
    commit_id TEXT NOT NULL CHECK (commit_id ~ '^([0-9a-f]{40}|[0-9a-f]{64})$'),
    performed_on DATE NOT NULL,
    tenths INTEGER NOT NULL CHECK (tenths BETWEEN 1 AND 240),
    staged_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    reviewed_by UUID REFERENCES person(id),
    reviewed_at TIMESTAMPTZ,
    review_note TEXT CHECK (length(btrim(review_note)) BETWEEN 1 AND 2000),
    entry_id UUID UNIQUE REFERENCES time_entry(id),
    UNIQUE (project_id, change_id),
    FOREIGN KEY (project_id, attorney_id) REFERENCES person_project_role (project_id, person_id),
    CONSTRAINT billing_annotation_review_evidence CHECK (
        (reviewed_by IS NULL AND reviewed_at IS NULL AND review_note IS NULL AND entry_id IS NULL) OR (reviewed_by IS NOT NULL AND reviewed_at IS NOT NULL AND review_note IS NOT NULL)
    )
);
CREATE FUNCTION protect_billing_annotation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.reviewed_at IS NULL AND NEW.reviewed_at IS NOT NULL AND
       (to_jsonb(OLD) - ARRAY['reviewed_at','reviewed_by','review_note','entry_id']) =
       (to_jsonb(NEW) - ARRAY['reviewed_at','reviewed_by','review_note','entry_id']) THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Billing annotations retain their source and review decision';
END;
$$;
CREATE TRIGGER billing_annotation_review BEFORE UPDATE OR DELETE ON billing_annotation
    FOR EACH ROW EXECUTE FUNCTION protect_billing_annotation();

ALTER TABLE matter_billing_batch ADD COLUMN trust_state TEXT CHECK (trust_state IS NULL OR (stripe_iolta AND trust_state ~ '^[A-Z]{2}$'));

-- Migration: 20261121220000_admit_government_official_reference.sql
ALTER TABLE project_reference DROP CONSTRAINT project_reference_reason;
ALTER TABLE project_reference ADD CONSTRAINT project_reference_reason CHECK (reason IN ('counterparty_officer', 'registered_agent', 'signatory', 'adverse_party', 'counterparty_entity', 'government_official'));

-- Migration: 20261122000200_create_legal_plan_claims.sql
CREATE TABLE legal_plan_claim (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    legal_plan_id UUID NOT NULL REFERENCES legal_plan(id),
    plan_case_number TEXT NOT NULL CHECK (length(btrim(plan_case_number)) > 0),
    state JSONB NOT NULL,
    UNIQUE (id, legal_plan_id)
);
CREATE INDEX legal_plan_claim_project ON legal_plan_claim (project_id, id);
CREATE INDEX legal_plan_claim_plan ON legal_plan_claim (legal_plan_id, id);

CREATE TABLE legal_plan_claim_event (
    id UUID PRIMARY KEY,
    claim_id UUID NOT NULL,
    legal_plan_id UUID NOT NULL,
    actor_id UUID NOT NULL REFERENCES person(id),
    occurred_on DATE NOT NULL,
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    event JSONB NOT NULL,
    reference_kind TEXT CHECK (reference_kind IN ('claim', 'payment')),
    reference TEXT,
    CHECK ((reference_kind IS NULL) = (reference IS NULL)),
    FOREIGN KEY (claim_id, legal_plan_id) REFERENCES legal_plan_claim (id, legal_plan_id),
    UNIQUE (legal_plan_id, reference_kind, reference)
);
CREATE INDEX legal_plan_claim_event_claim ON legal_plan_claim_event (claim_id, recorded_at, id);

CREATE FUNCTION protect_legal_plan_claim_evidence() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Legal Plan Claim evidence is append-only';
END;
$$;
CREATE TRIGGER legal_plan_claim_evidence_immutable BEFORE UPDATE OR DELETE ON legal_plan_claim_event
    FOR EACH ROW EXECUTE FUNCTION protect_legal_plan_claim_evidence();

-- Migration: 20261122000300_close_native_graph_writers.sql
-- Runtime graph maintenance derives every property from authoritative rows.
-- Raw Cypher loaders remain available only to their migration owner.
DO $$
BEGIN
    ALTER FUNCTION public.graph_load_edges(text,text) RENAME TO graph_load_edges_raw;
    ALTER FUNCTION public.graph_ensure_vertices(text,text) RENAME TO graph_ensure_vertices_raw;
    REVOKE ALL ON FUNCTION public.graph_load_edges_raw(text,text), public.graph_ensure_vertices_raw(text,text),
        public.graph_load_vertices(text,text), public.graph_clear_navigator() FROM PUBLIC;
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname='navigator_app') THEN
        REVOKE ALL ON FUNCTION public.graph_load_edges_raw(text,text), public.graph_ensure_vertices_raw(text,text), public.graph_clear_navigator() FROM navigator_app;
    END IF;
END;
$$;

-- A privileged projection must never bypass caller-visible row policies.
-- Current canonical sources have no RLS; a future policy needs an explicit
-- compatible projector rather than implicitly reading around that policy.
CREATE FUNCTION graph_require_unfiltered_sources() RETURNS VOID
LANGUAGE plpgsql SET search_path=pg_catalog AS $fn$
BEGIN
    IF EXISTS(SELECT 1 FROM pg_catalog.pg_class WHERE oid=ANY(ARRAY[
        'public.person'::regclass,'public.entity'::regclass,'public.project'::regclass,'public.firm'::regclass,
        'public.entity_role'::regclass,'public.relationship'::regclass,
        'public.person_project_role'::regclass,'public.person_firm_role'::regclass])
        AND (relrowsecurity OR relforcerowsecurity)) THEN
        RAISE EXCEPTION 'canonical graph row policies require an explicit compatible projector' USING ERRCODE='42501';
    END IF;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_require_unfiltered_sources() FROM PUBLIC;

CREATE FUNCTION graph_canonical_edge(kind TEXT, requested JSONB) RETURNS JSONB
LANGUAGE plpgsql SET search_path=pg_catalog,public,ag_catalog AS $fn$
DECLARE actual JSONB;
BEGIN
    IF kind='has_role' THEN
        SELECT jsonb_build_object('from_id',person_id::text,'to_id',entity_id::text,'role',role)
        INTO actual FROM public.entity_role
        WHERE person_id=(requested->>'from_id')::uuid AND entity_id=(requested->>'to_id')::uuid
          AND role=requested->>'role' LIMIT 1;
    ELSIF kind='relationship' THEN
        SELECT jsonb_build_object('from_id',r."in"->'id'->>'Uuid','to_id',r."out"->'id'->>'Uuid',
            'from_label',CASE r."in"->>'tb' WHEN 'person' THEN 'Person' ELSE 'Entity' END,
            'to_label',CASE r."out"->>'tb' WHEN 'person' THEN 'Person' ELSE 'Entity' END,
            'kind',r.kind,'confidence_pct',r.confidence_pct,'source_kind',r.source_kind,
            'source_id',(CASE WHEN jsonb_typeof(r.source_id)='string' THEN r.source_id#>>'{}' WHEN jsonb_typeof(r.source_id->'id'->'Uuid')='string' THEN r.source_id->'id'->>'Uuid' ELSE NULL END),'detail',r.detail)
        INTO actual FROM public.relationship r
        WHERE r."in"->>'tb' IN ('person','entity') AND r."out"->>'tb' IN ('person','entity')
          AND r."in"->>'tb'=requested->>'from_kind' AND r."out"->>'tb'=requested->>'to_kind'
          AND r."in"->'id'->>'Uuid'=requested->>'from_id' AND r."out"->'id'->>'Uuid'=requested->>'to_id'
          AND r.kind=requested->>'kind' AND to_jsonb(r.confidence_pct)=requested->'confidence_pct'
          AND r.source_kind=requested->>'source_kind'
          AND (CASE WHEN jsonb_typeof(r.source_id)='string' THEN r.source_id#>>'{}' WHEN jsonb_typeof(r.source_id->'id'->'Uuid')='string' THEN r.source_id->'id'->>'Uuid' ELSE NULL END) IS NOT DISTINCT FROM requested->>'source_id'
          AND r.detail IS NOT DISTINCT FROM requested->>'detail' LIMIT 1;
    ELSIF kind='works_on' THEN
        SELECT jsonb_build_object('from_id',person_id::text,'to_id',project_id::text,'role',participation)
        INTO actual FROM public.person_project_role
        WHERE person_id=(requested->>'from_id')::uuid AND project_id=(requested->>'to_id')::uuid
          AND participation=requested->>'role' LIMIT 1;
    ELSIF kind='member_of' THEN
        SELECT jsonb_build_object('from_id',person_id::text,'to_id',firm_id::text)
        INTO actual FROM public.person_firm_role
        WHERE person_id=(requested->>'from_id')::uuid AND firm_id=(requested->>'to_id')::uuid LIMIT 1;
    ELSIF kind='handles' THEN
        SELECT jsonb_build_object('from_id',f.firm_id::text,'to_id',p.project_id::text)
        INTO actual FROM public.person_firm_role f JOIN public.person_project_role p USING(person_id)
        WHERE f.firm_id=(requested->>'from_id')::uuid AND p.project_id=(requested->>'to_id')::uuid LIMIT 1;
    ELSE
        RAISE EXCEPTION 'unsupported canonical graph edge' USING ERRCODE='22023';
    END IF;
    IF actual IS NULL THEN
        RAISE EXCEPTION 'graph edge has no matching authoritative row' USING ERRCODE='23514';
    END IF;
    RETURN actual;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_canonical_edge(TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION graph_canonical_vertex(vertex_kind TEXT, requested JSONB) RETURNS JSONB
LANGUAGE plpgsql SET search_path=pg_catalog,public,ag_catalog AS $fn$
DECLARE identifier UUID := (requested->>'id')::uuid; display_name TEXT; present BOOLEAN;
BEGIN
    IF vertex_kind='person' THEN SELECT name INTO display_name FROM public.person WHERE id=identifier;
    ELSIF vertex_kind='entity' THEN SELECT name INTO display_name FROM public.entity WHERE id=identifier;
    ELSIF vertex_kind='project' THEN SELECT name INTO display_name FROM public.project WHERE id=identifier;
    ELSIF vertex_kind='firm' THEN SELECT name INTO display_name FROM public.firm WHERE id=identifier;
    ELSE RAISE EXCEPTION 'unsupported canonical graph vertex' USING ERRCODE='22023';
    END IF;
    present := FOUND;
    -- Historical orphan links retain a nameless vertex only while an actual
    -- canonical graph row still names them. No caller can invent that evidence.
    IF NOT present AND NOT (
        EXISTS(SELECT 1 FROM public.relationship r WHERE
            (r."in"->>'tb'=vertex_kind AND r."in"->'id'->>'Uuid'=identifier::text) OR
            (r."out"->>'tb'=vertex_kind AND r."out"->'id'->>'Uuid'=identifier::text)) OR
        EXISTS(SELECT 1 FROM public.entity_role WHERE
            (vertex_kind='person' AND person_id=identifier) OR (vertex_kind='entity' AND entity_id=identifier)) OR
        EXISTS(SELECT 1 FROM public.person_project_role WHERE
            (vertex_kind='person' AND person_id=identifier) OR (vertex_kind='project' AND project_id=identifier)) OR
        EXISTS(SELECT 1 FROM public.person_firm_role WHERE
            (vertex_kind='person' AND person_id=identifier) OR (vertex_kind='firm' AND firm_id=identifier))
    ) THEN
        RAISE EXCEPTION 'graph vertex has no authoritative row or retained link' USING ERRCODE='23503';
    END IF;
    RETURN jsonb_build_object('id',identifier::text,'name',display_name);
END;
$fn$;
REVOKE ALL ON FUNCTION graph_canonical_vertex(TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION graph_ensure_vertices(kind TEXT, rows TEXT) RETURNS INTEGER
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,ag_catalog,pg_temp SET row_security=on AS $fn$
DECLARE requested JSONB; canonical JSONB; payload ag_catalog.agtype; label_name TEXT; matches BIGINT; created INTEGER := 0;
BEGIN
    PERFORM public.graph_require_unfiltered_sources();
    label_name := CASE kind WHEN 'person' THEN 'Person' WHEN 'entity' THEN 'Entity'
        WHEN 'project' THEN 'Project' WHEN 'firm' THEN 'Firm' ELSE NULL END;
    IF label_name IS NULL THEN
        RAISE EXCEPTION 'unsupported canonical graph kind' USING ERRCODE='22023';
    END IF;
    -- All runtime graph writers share the same transaction-scoped projection lock.
    PERFORM pg_advisory_xact_lock(1312902737,1);
    FOR requested IN SELECT * FROM jsonb_array_elements(rows::jsonb->'rows') LOOP
        canonical := public.graph_canonical_vertex(kind,requested);
        payload := jsonb_build_object('id',canonical->>'id','label',label_name)::text::ag_catalog.agtype;
        SELECT count(*) INTO matches FROM ag_catalog.cypher('navigator_graph',$Q$
            MATCH (v) WHERE v.id=$id AND label(v)=$label RETURN v
        $Q$,payload) AS t(v ag_catalog.agtype);
        IF matches=0 THEN
            PERFORM * FROM public.graph_load_vertices(kind,jsonb_build_object('rows',jsonb_build_array(canonical))::text);
            created := created+1;
        END IF;
    END LOOP;
    RETURN created;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_ensure_vertices(TEXT,TEXT) FROM PUBLIC;

-- Fixed typed endpoints prevent equal UUIDs in different tables from crossing.
CREATE FUNCTION graph_insert_canonical_edge(kind TEXT, item JSONB) RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql SET search_path=pg_catalog,public,ag_catalog AS $fn$
DECLARE payload ag_catalog.agtype := jsonb_build_object('rows',jsonb_build_array(item))::text::ag_catalog.agtype;
BEGIN
    IF kind='has_role' THEN
        RETURN QUERY SELECT * FROM ag_catalog.cypher('navigator_graph',$Q$
            UNWIND $rows AS row MATCH (a:Person),(b:Entity)
            WHERE a.id=row.from_id AND b.id=row.to_id
            CREATE (a)-[:HAS_ROLE {role:row.role}]->(b)
        $Q$,payload) AS t(v ag_catalog.agtype);
    ELSIF kind='relationship' THEN
        RETURN QUERY SELECT * FROM ag_catalog.cypher('navigator_graph',$Q$
            UNWIND $rows AS row MATCH (a),(b)
            WHERE a.id=row.from_id AND label(a)=row.from_label AND b.id=row.to_id AND label(b)=row.to_label
            CREATE (a)-[:RELATIONSHIP {kind:row.kind,confidence_pct:row.confidence_pct,
                source_kind:row.source_kind,source_id:row.source_id,detail:row.detail}]->(b)
        $Q$,payload) AS t(v ag_catalog.agtype);
    ELSIF kind='works_on' THEN
        RETURN QUERY SELECT * FROM ag_catalog.cypher('navigator_graph',$Q$
            UNWIND $rows AS row MATCH (a:Person),(b:Project)
            WHERE a.id=row.from_id AND b.id=row.to_id CREATE (a)-[:WORKS_ON {role:row.role}]->(b)
        $Q$,payload) AS t(v ag_catalog.agtype);
    ELSIF kind='member_of' THEN
        RETURN QUERY SELECT * FROM ag_catalog.cypher('navigator_graph',$Q$
            UNWIND $rows AS row MATCH (a:Person),(b:Firm)
            WHERE a.id=row.from_id AND b.id=row.to_id CREATE (a)-[:MEMBER_OF]->(b)
        $Q$,payload) AS t(v ag_catalog.agtype);
    ELSIF kind='handles' THEN
        RETURN QUERY SELECT * FROM ag_catalog.cypher('navigator_graph',$Q$
            UNWIND $rows AS row MATCH (a:Firm),(b:Project)
            WHERE a.id=row.from_id AND b.id=row.to_id CREATE (a)-[:HANDLES]->(b)
        $Q$,payload) AS t(v ag_catalog.agtype);
    ELSE
        RAISE EXCEPTION 'unsupported canonical graph kind' USING ERRCODE='22023';
    END IF;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_insert_canonical_edge(TEXT,JSONB) FROM PUBLIC;

CREATE FUNCTION graph_load_edges(kind TEXT, rows TEXT) RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,ag_catalog,pg_temp SET row_security=on AS $fn$
DECLARE requested JSONB; canonical JSONB;
BEGIN
    PERFORM public.graph_require_unfiltered_sources();
    IF kind IS NULL OR kind NOT IN ('has_role','relationship','works_on','member_of','handles') THEN
        RAISE EXCEPTION 'unsupported canonical graph kind' USING ERRCODE='22023';
    END IF;
    PERFORM pg_advisory_xact_lock(1312902737,1);
    FOR requested IN SELECT * FROM jsonb_array_elements(rows::jsonb->'rows') LOOP
        canonical := public.graph_canonical_edge(kind,requested);
        RETURN QUERY SELECT * FROM public.graph_insert_canonical_edge(kind,canonical);
    END LOOP;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_load_edges(TEXT,TEXT) FROM PUBLIC;

DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname='navigator_app') THEN
        REVOKE ALL ON FUNCTION public.graph_load_vertices(TEXT,TEXT), public.graph_clear_navigator(),
            public.graph_canonical_edge(TEXT,JSONB), public.graph_canonical_vertex(TEXT,JSONB),
            public.graph_require_unfiltered_sources(), public.graph_insert_canonical_edge(TEXT,JSONB),
            public.graph_load_edges_raw(TEXT,TEXT), public.graph_ensure_vertices_raw(TEXT,TEXT) FROM navigator_app;
        GRANT EXECUTE ON FUNCTION public.graph_ensure_vertices(TEXT,TEXT), public.graph_load_edges(TEXT,TEXT) TO navigator_app;
    END IF;
END;
$$;

-- Migration: 20261122000400_preserve_plan_intake_case_number.sql
-- A provider case identifies a referral. A certificate identifies coverage.
ALTER TABLE plan_intake ADD COLUMN plan_case_number TEXT;
ALTER TABLE plan_intake ADD COLUMN notice_matter_type TEXT;
ALTER TABLE plan_intake ADD COLUMN take_started_at TIMESTAMPTZ;

CREATE INDEX plan_intake_case
    ON plan_intake (firm_id, provider, lower(plan_case_number))
    WHERE plan_case_number IS NOT NULL;

-- Migration: 20261122021314_converge_native_person_merge.sql
-- This projection change is legal only after the relational merge has deleted
-- the dropped Person in the same uncommitted transaction. Existing row/actor
-- authorization remains at the Person command boundary.
CREATE FUNCTION graph_merge_person(kept UUID, dropped UUID) RETURNS VOID
LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog,public,ag_catalog,pg_temp SET row_security=on AS $fn$
DECLARE payload ag_catalog.agtype; item JSONB; edge_count BIGINT; name TEXT; identifier UUID;
BEGIN
    PERFORM public.graph_require_unfiltered_sources();
    IF kept IS NULL OR dropped IS NULL OR kept=dropped THEN
        RAISE EXCEPTION 'distinct Person identities required' USING ERRCODE='22023';
    END IF;
    FOR identifier IN SELECT unnest(ARRAY[kept,dropped]) ORDER BY 1 LOOP
        PERFORM pg_advisory_xact_lock(1312902736,hashtext(identifier::text));
    END LOOP;
    PERFORM pg_advisory_xact_lock(1312902737,1);
    SELECT p.name INTO STRICT name FROM public.person p WHERE p.id=kept FOR UPDATE;
    IF EXISTS(SELECT 1 FROM public.person WHERE id=dropped) OR
       EXISTS(SELECT 1 FROM public.entity_role WHERE person_id=dropped) OR
       EXISTS(SELECT 1 FROM public.person_project_role WHERE person_id=dropped) OR
       EXISTS(SELECT 1 FROM public.person_firm_role WHERE person_id=dropped) OR
       EXISTS(SELECT 1 FROM public.relationship r WHERE
           (r."in"->>'tb'='person' AND r."in"->'id'->>'Uuid'=dropped::text) OR
           (r."out"->>'tb'='person' AND r."out"->'id'->>'Uuid'=dropped::text)) THEN
        RAISE EXCEPTION 'relational Person merge is incomplete' USING ERRCODE='23514';
    END IF;
    payload := jsonb_build_object('keep',kept::text,'drop',dropped::text,'name',name)::text::ag_catalog.agtype;
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (p:Person)-[r:HAS_ROLE]->() WHERE p.id=$keep OR p.id=$drop DELETE r $Q$,payload) AS t(v ag_catalog.agtype);
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (a)-[r:RELATIONSHIP]->(b) WHERE (label(a)='Person' AND (a.id=$keep OR a.id=$drop)) OR (label(b)='Person' AND (b.id=$keep OR b.id=$drop)) DELETE r $Q$,payload) AS t(v ag_catalog.agtype);
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (p:Person)-[r:WORKS_ON]->() WHERE p.id=$keep OR p.id=$drop DELETE r $Q$,payload) AS t(v ag_catalog.agtype);
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (p:Person)-[r:MEMBER_OF]->() WHERE p.id=$keep OR p.id=$drop DELETE r $Q$,payload) AS t(v ag_catalog.agtype);
    -- DELETE (not DETACH DELETE) refuses any unexpected edge rather than losing it.
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (p:Person) WHERE p.id=$drop DELETE p $Q$,payload) AS t(v ag_catalog.agtype);
    PERFORM public.graph_ensure_vertices('person',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',kept)))::text);
    PERFORM v FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (p:Person) WHERE p.id=$keep SET p.name=$name $Q$,payload) AS t(v ag_catalog.agtype);
    FOR item IN SELECT jsonb_build_object('from_id',person_id::text,'to_id',entity_id::text,'role',role) FROM public.entity_role WHERE person_id=kept LOOP
        PERFORM public.graph_ensure_vertices('entity',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',item->>'to_id')))::text);
        PERFORM * FROM public.graph_load_edges('has_role',jsonb_build_object('rows',jsonb_build_array(item))::text);
    END LOOP;
    FOR item IN SELECT jsonb_build_object('from_id',r."in"->'id'->>'Uuid','to_id',r."out"->'id'->>'Uuid',
        'from_kind',r."in"->>'tb','to_kind',r."out"->>'tb','kind',r.kind,'confidence_pct',r.confidence_pct,
        'source_kind',r.source_kind,'source_id',(CASE WHEN jsonb_typeof(r.source_id)='string' THEN r.source_id#>>'{}' WHEN jsonb_typeof(r.source_id->'id'->'Uuid')='string' THEN r.source_id->'id'->>'Uuid' ELSE NULL END),'detail',r.detail)
        FROM public.relationship r WHERE
        (r."in"->>'tb'='person' AND r."in"->'id'->>'Uuid'=kept::text) OR
        (r."out"->>'tb'='person' AND r."out"->'id'->>'Uuid'=kept::text) LOOP
        PERFORM public.graph_ensure_vertices(item->>'from_kind',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',item->>'from_id')))::text);
        PERFORM public.graph_ensure_vertices(item->>'to_kind',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',item->>'to_id')))::text);
        PERFORM * FROM public.graph_load_edges('relationship',jsonb_build_object('rows',jsonb_build_array(item))::text);
    END LOOP;
    FOR item IN SELECT jsonb_build_object('from_id',person_id::text,'to_id',project_id::text,'role',participation) FROM public.person_project_role WHERE person_id=kept LOOP
        PERFORM public.graph_ensure_vertices('project',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',item->>'to_id')))::text);
        PERFORM * FROM public.graph_load_edges('works_on',jsonb_build_object('rows',jsonb_build_array(item))::text);
    END LOOP;
    FOR item IN SELECT jsonb_build_object('from_id',person_id::text,'to_id',firm_id::text) FROM public.person_firm_role WHERE person_id=kept LOOP
        PERFORM public.graph_ensure_vertices('firm',jsonb_build_object('rows',jsonb_build_array(jsonb_build_object('id',item->>'to_id')))::text);
        PERFORM * FROM public.graph_load_edges('member_of',jsonb_build_object('rows',jsonb_build_array(item))::text);
    END LOOP;
    FOR item IN SELECT DISTINCT jsonb_build_object('from_id',f.firm_id::text,'to_id',p.project_id::text)
        FROM public.person_firm_role f JOIN public.person_project_role p USING(person_id) WHERE f.person_id=kept LOOP
        payload := item::text::ag_catalog.agtype;
        SELECT count(*) INTO edge_count FROM ag_catalog.cypher('navigator_graph',$Q$ MATCH (f:Firm)-[r:HANDLES]->(p:Project) WHERE f.id=$from_id AND p.id=$to_id RETURN r $Q$,payload) AS t(v ag_catalog.agtype);
        IF edge_count=0 THEN
            PERFORM * FROM public.graph_load_edges('handles',jsonb_build_object('rows',jsonb_build_array(item))::text);
        END IF;
    END LOOP;
END;
$fn$;
REVOKE ALL ON FUNCTION graph_merge_person(UUID,UUID) FROM PUBLIC;
DO $$
BEGIN
    IF EXISTS (SELECT 1 FROM pg_roles WHERE rolname='navigator_app') THEN
        GRANT EXECUTE ON FUNCTION public.graph_merge_person(UUID,UUID) TO navigator_app;
    END IF;
END;
$$;

-- Migration: 20261122140000_firm_namespace_move.sql
-- A deployment operator records the existing organization and its bound
-- repositories before calling Forgejo. The receipt survives an interrupted call.
CREATE TABLE firm_namespace_move (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    forge_origin TEXT NOT NULL,
    forgejo_id BIGINT NOT NULL CHECK (forgejo_id > 0),
    old_slug TEXT NOT NULL,
    new_slug TEXT NOT NULL,
    repositories JSONB NOT NULL CHECK (jsonb_typeof(repositories) = 'object'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    completed_at TIMESTAMPTZ,
    CHECK (old_slug <> new_slug)
);
CREATE UNIQUE INDEX firm_namespace_move_pending ON firm_namespace_move (firm_id) WHERE completed_at IS NULL;

-- An otherwise removable Firm may be deleted once its move is complete.
-- While Forgejo can be ahead of PostgreSQL, the recovery receipt must survive.
CREATE FUNCTION protect_pending_firm_namespace_move() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Firm namespace move is pending' USING ERRCODE = 'check_violation';
END;
$$;
CREATE TRIGGER protect_pending_firm_namespace_move BEFORE DELETE ON firm_namespace_move
    FOR EACH ROW WHEN (OLD.completed_at IS NULL) EXECUTE FUNCTION protect_pending_firm_namespace_move();

-- Default privileges may have granted runtime writes to newly created tables.
DO $$
BEGIN
    IF to_regrole('navigator_app') IS NOT NULL THEN
        REVOKE ALL ON firm_namespace_move FROM navigator_app;
    END IF;
END;
$$;

CREATE OR REPLACE FUNCTION firm_slug_immutable() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog AS $$
BEGIN
    IF NEW.slug IS NOT DISTINCT FROM OLD.slug THEN
        RETURN NEW;
    END IF;
    -- Only the table owner acting on one recorded intent can change the slug.
    -- A transaction-local setting alone confers no authority.
    IF pg_has_role(current_user, (SELECT relowner FROM pg_class WHERE oid = TG_RELID), 'USAGE') THEN
        IF EXISTS (SELECT 1 FROM public.firm_namespace_move
                   WHERE id::text = current_setting('navigator.firm_namespace_move', true)
                     AND firm_id = OLD.id AND old_slug = OLD.slug AND new_slug = NEW.slug AND completed_at IS NULL) THEN
            RETURN NEW;
        END IF;
    END IF;
    RAISE EXCEPTION 'firm.slug is immutable' USING ERRCODE = 'check_violation';
END;
$$;

-- Old checkout coordinates can arrive after maintenance ends. Refuse an old
-- path for every tenant, including writes replayed by an importer. A completed
-- reverse move makes its current slug admissible again for its own Firm.
CREATE FUNCTION project_namespace_current() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM public.firm_namespace_move m JOIN public.firm f ON f.id = m.firm_id
               WHERE m.completed_at IS NOT NULL
                 AND starts_with(lower(NEW.repository_url), lower(m.forge_origin || '/' || m.old_slug || '/'))
                 AND (NEW.firm_id IS DISTINCT FROM m.firm_id OR f.slug <> m.old_slug)) THEN
        RAISE EXCEPTION 'Project repository uses a retired Firm namespace' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER project_namespace_current BEFORE INSERT OR UPDATE OF repository_url, firm_id ON project
    FOR EACH ROW WHEN (NEW.repository_url IS NOT NULL) EXECUTE FUNCTION project_namespace_current();

-- Migration: 20261122150000_optional_plan_terms.sql
ALTER TABLE legal_plan ALTER COLUMN acceptance_sla_hours DROP NOT NULL;
ALTER TABLE legal_plan ALTER COLUMN turnaround_sla_days DROP NOT NULL;

-- Migration: 20261122180000_personal_project.sql
-- A personal Project belongs to its self-serve owner. Existing firm matters retain their opening rules.
ALTER TABLE project ADD COLUMN self_serve BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE project ADD CONSTRAINT personal_project_owner CHECK (NOT self_serve OR client_dri_person_id IS NOT NULL);

-- Adding another participant to the owner's personal Project would expose every business in it.
CREATE FUNCTION personal_project_participant() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM project p WHERE p.id=NEW.project_id AND p.self_serve
        AND (p.client_dri_person_id<>NEW.person_id OR NEW.participation<>'client' OR NEW.is_lawyer_dri OR NOT NEW.is_client_dri)) THEN
        RAISE EXCEPTION 'personal Project requires owner participation' USING ERRCODE='check_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER personal_project_participant BEFORE INSERT OR UPDATE ON person_project_role
    FOR EACH ROW EXECUTE FUNCTION personal_project_participant();

CREATE TABLE notation_project_transfer (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    notation_id UUID NOT NULL REFERENCES notation(id) ON DELETE CASCADE,
    source_project_id UUID NOT NULL REFERENCES project(id),
    destination_project_id UUID NOT NULL REFERENCES project(id),
    person_id UUID NOT NULL REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (notation_id, destination_project_id),
    CHECK (source_project_id <> destination_project_id)
);

-- Migration: 20261123003000_project_envelope.sql
CREATE TABLE project_envelope (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    account_id UUID NOT NULL,
    envelope_id UUID NOT NULL,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    observed_at TIMESTAMPTZ NOT NULL,
    evidence JSONB NOT NULL,
    PRIMARY KEY (firm_id, account_id, envelope_id)
);

CREATE INDEX project_envelope_project ON project_envelope (project_id, observed_at DESC);

-- Migration: 20261123010000_firm_secret_mode.sql
ALTER TABLE firm_integration_secret ADD COLUMN stripe_mode TEXT CHECK (stripe_mode IS NULL OR (provider = 'stripe' AND stripe_mode IN ('sandbox', 'live')));

-- Migration: 20261123054600_add_mail_project_folder_slot.sql
-- The Mail (Correspondence) folder is provisioned beside the other top-level Matter Folders.
ALTER TABLE project_folder DROP CONSTRAINT project_folder_slot_check;

ALTER TABLE project_folder ADD CONSTRAINT project_folder_slot_check CHECK (slot IN ( 'root', 'client_submissions', 'Client Production', 'Client Production/Agreements', 'Client Production/Screenshots', 'Correspondence (Served)', 'Costs', 'Mail (Correspondence)', 'Discovery (Served)', 'Docket Filings', 'Court Rules', 'Engagement', 'Work Product', 'Work Product/Client Calls (Work Product)', 'Work Product/Correspondence (Work Product)', 'Work Product/Discovery (Work Product)', 'Work Product/Motions (Work Product)', 'Work Product/Pleadings (Work Product)', 'Work Product/Research (Work Product)', 'Work Product/Stipulations (Work Product)' ));

-- Migration: 20261123131000_create_project_list.sql
-- Keep the Project as a composite so the directory reads the current Project row type.
CREATE VIEW project_list WITH (security_invoker = true) AS
SELECT membership.person_id, membership.participation, membership.is_client_dri, p AS project
FROM person_project_role AS membership
JOIN project AS p ON p.id = membership.project_id;

-- Migration: 20261123190000_create_project_calendar_event_backup.sql
CREATE TABLE project_calendar_event_backup (
    project_id UUID NOT NULL REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    calendar_id TEXT NOT NULL,
    resource_href TEXT NOT NULL,
    etag TEXT NOT NULL,
    ics TEXT NOT NULL,
    backed_up_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, firm_id, calendar_id, resource_href, etag)
);

CREATE TABLE project_calendar_retirement (
    project_id UUID NOT NULL REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    calendar_id TEXT NOT NULL,
    owner_mailbox TEXT NOT NULL,
    event_versions JSONB NOT NULL,
    content_sha256 TEXT NOT NULL,
    capture_xid TEXT NOT NULL DEFAULT pg_current_xact_id()::text,
    archive_generation UUID,
    delete_etag TEXT,
    deleted_at TIMESTAMPTZ,
    PRIMARY KEY (project_id, firm_id, calendar_id)
);

-- Migration: 20261123200000_widen_plan_matter_type.sql
-- ARAG also refers contested divorce (with or without custody), custody, and
-- probate matters, so the closed Plan Matter Type vocabulary widens in both
-- tables that CHECK it.
ALTER TABLE plan_fee_schedule DROP CONSTRAINT plan_fee_schedule_matter_type_check;
ALTER TABLE plan_fee_schedule ADD CONSTRAINT plan_fee_schedule_matter_type_check CHECK (matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance', 'contested_divorce', 'custody', 'probate'));
ALTER TABLE project DROP CONSTRAINT project_plan_matter_type_check;
ALTER TABLE project ADD CONSTRAINT project_plan_matter_type_check CHECK (plan_matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance', 'contested_divorce', 'custody', 'probate'));

-- Migration: 20261124030000_create_lead_intake.sql
CREATE TABLE lead_intake (
    id TEXT PRIMARY KEY,
    lead_id UUID NOT NULL REFERENCES lead(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    submitted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    school_district TEXT NOT NULL,
    relationship TEXT NOT NULL,
    concern TEXT NOT NULL,
    next_date DATE
);
CREATE INDEX lead_intake_history ON lead_intake (lead_id, submitted_at);

-- Migration: 20261124150000_deadline_civil_date.sql
ALTER TABLE project_deadlines ADD COLUMN due_on JSONB;
ALTER TABLE project_deadlines ADD COLUMN hearing JSONB;
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_category_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_category_check CHECK (category IN ('court', 'hearing', 'discovery', 'internal', 'tickler'));

-- Migration: 20261124150100_project_calendar_timezone.sql
ALTER TABLE project ADD COLUMN calendar_timezone TEXT;

-- Migration: 20261124150200_deadline_proposals.sql
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_authority_kind_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_authority_kind_check CHECK (authority_kind IN ('statute','court_rule','case_law','court_order','contract','internal'));

CREATE TABLE deadline_proposal (
    project_id UUID NOT NULL REFERENCES project(id),
    id UUID NOT NULL,
    revision BIGINT NOT NULL CHECK (revision > 0),
    draft JSONB NOT NULL,
    target_deadline_id UUID REFERENCES project_deadlines(id),
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending','approved','published','returned')),
    reviewer_id UUID REFERENCES person(id),
    reviewed_at TIMESTAMPTZ,
    deadline_id UUID REFERENCES project_deadlines(id),
    reason TEXT,
    attempt INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    worker_settled BOOLEAN NOT NULL DEFAULT false,
    PRIMARY KEY (project_id,id,revision),
    CHECK ((reviewer_id IS NULL) = (reviewed_at IS NULL)),
    CHECK ((status = 'pending') = (reviewer_id IS NULL)),
    CHECK (status <> 'published' OR deadline_id IS NOT NULL),
    CHECK ((status = 'returned') = (reason IS NOT NULL))
);
CREATE INDEX deadline_proposal_dispatch ON deadline_proposal(next_attempt_at) WHERE NOT worker_settled;
ALTER TABLE project_deadlines ADD COLUMN calendar_review_pending BOOLEAN NOT NULL DEFAULT false;
CREATE UNIQUE INDEX deadline_proposal_first_deadline ON deadline_proposal(deadline_id) WHERE revision=1 AND deadline_id IS NOT NULL;

-- Migration: 20261124150300_deadline_proposal_source_receipts.sql
-- Historical proposals predate immutable archive receipts.
ALTER TABLE deadline_proposal ADD COLUMN source_receipts JSONB;
ALTER TABLE deadline_proposal ADD CONSTRAINT deadline_proposal_source_receipts_check CHECK (source_receipts IS NULL OR (jsonb_typeof(source_receipts) = 'array' AND jsonb_array_length(source_receipts) = COALESCE(jsonb_array_length(draft->'evidence'),0)));

CREATE FUNCTION protect_deadline_proposal_revision() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'a saved court-date proposal revision is immutable';
END;
$$;
CREATE TRIGGER deadline_proposal_revision_immutable
    BEFORE UPDATE OF project_id, id, revision, draft, target_deadline_id, source_receipts ON deadline_proposal
    FOR EACH ROW WHEN ((OLD.project_id, OLD.id, OLD.revision, OLD.draft, OLD.target_deadline_id, OLD.source_receipts)
                       IS DISTINCT FROM (NEW.project_id, NEW.id, NEW.revision, NEW.draft, NEW.target_deadline_id, NEW.source_receipts))
    EXECUTE FUNCTION protect_deadline_proposal_revision();

-- Migration: 20261124180000_firm_namespace_provider_source.sql
-- Preserve the independently verified provider name when a Firm and its existing
-- Forgejo organization start with different names. Earlier receipts used old_slug for both.
ALTER TABLE firm_namespace_move ADD COLUMN old_organization TEXT CHECK (old_organization ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND length(old_organization) <= 40 AND old_organization <> new_slug);

CREATE OR REPLACE FUNCTION project_namespace_current() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog AS $$
BEGIN
    IF EXISTS (SELECT 1 FROM public.firm_namespace_move m JOIN public.firm f ON f.id = m.firm_id
               WHERE m.completed_at IS NOT NULL
                 AND (starts_with(lower(NEW.repository_url), lower(m.forge_origin || '/' || m.old_slug || '/'))
                      OR starts_with(lower(NEW.repository_url), lower(m.forge_origin || '/' || COALESCE(m.old_organization,m.old_slug) || '/')))
                 AND (NEW.firm_id IS DISTINCT FROM m.firm_id OR NOT starts_with(lower(NEW.repository_url), lower(m.forge_origin || '/' || f.slug || '/')))) THEN
        RAISE EXCEPTION 'Project repository uses a retired Firm namespace' USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END;
$$;

-- Migration: 20261124210000_create_project_labels.sql
CREATE TABLE project_label (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    key TEXT NOT NULL CHECK (length(key) <= 64 AND key ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    name TEXT NOT NULL CHECK (length(btrim(name)) BETWEEN 1 AND 80),
    category TEXT NOT NULL CHECK (length(btrim(category)) BETWEEN 1 AND 80),
    retired_at TIMESTAMPTZ,
    UNIQUE (firm_id, key)
);

CREATE TABLE project_label_assignment (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    label_id UUID NOT NULL REFERENCES project_label(id) ON DELETE CASCADE,
    assigned_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (project_id, label_id)
);

CREATE INDEX project_label_assignment_label ON project_label_assignment (label_id, project_id);

-- Migration: 20261125010000_make_attorney_rates_insert_only.sql
-- Attorney Rate rows are the effective-dated price history for captured work.
-- Keep rows immutable, including deletes cascaded from their references.

CREATE FUNCTION reject_attorney_rate_delete() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Attorney rates are effective-dated history and cannot be deleted';
END;
$$;

CREATE TRIGGER attorney_rate_delete_immutable
    BEFORE DELETE ON attorney_rate
    FOR EACH ROW EXECUTE FUNCTION reject_attorney_rate_delete();

-- Migration: 20261125020000_index_upcoming_project_deadlines.sql
CREATE INDEX project_deadlines_open_due_at
    ON project_deadlines (project_id, due_at, id)
    WHERE status = 'open';

-- Migration: 20261125120000_public_contact_lead_intake.sql
ALTER TABLE lead_intake ADD COLUMN contact_name TEXT;
ALTER TABLE lead_intake ALTER COLUMN school_district DROP NOT NULL;
ALTER TABLE lead_intake ALTER COLUMN relationship DROP NOT NULL;
ALTER TABLE lead_intake ADD CONSTRAINT lead_intake_answer_shape CHECK ((contact_name IS NULL AND school_district IS NOT NULL AND relationship IS NOT NULL) OR (contact_name IS NOT NULL AND school_district IS NULL AND relationship IS NULL AND next_date IS NULL));

-- Migration: 20261125200000_attorney_booking_calendar.sql
-- One dedicated booking availability calendar per attorney.
ALTER TABLE person_calendar DROP CONSTRAINT person_calendar_kind_check;
ALTER TABLE person_calendar ADD CONSTRAINT person_calendar_kind_check CHECK (kind IN ('primary', 'freebusy', 'booking'));
CREATE UNIQUE INDEX person_calendar_one_booking ON person_calendar (person_id)
    WHERE kind = 'booking';
CREATE UNIQUE INDEX person_calendar_booking_owner ON person_calendar (calendar_id)
    WHERE kind = 'booking';

-- Migration: 20261126033000_project_plan_benefit_terms.sql
ALTER TABLE project ADD COLUMN plan_cap_shape TEXT;
ALTER TABLE project ADD COLUMN plan_cap_cents INTEGER;
ALTER TABLE project ADD COLUMN plan_cap_minutes INTEGER;
ALTER TABLE project ADD COLUMN plan_contested_cap_cents INTEGER;
ALTER TABLE project ADD COLUMN plan_rate_cents_per_hour INTEGER;
ALTER TABLE project ADD COLUMN plan_paralegal_rate_cents_per_hour INTEGER;

-- A recorded shape belongs to one linked plan and benefit code.
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_shape_check CHECK (plan_cap_shape IN ('hourly_cap', 'dollar_cap', 'contested_uncontested', 'consult_only', 'flat_fee'));
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_link_check CHECK (plan_cap_shape IS NULL OR (legal_plan_id IS NOT NULL AND benefit_code IS NOT NULL));

-- Each shape requires its corresponding cap units and keeps other caps absent.
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_hourly_cap_check CHECK ((plan_cap_minutes IS NOT NULL) = COALESCE(plan_cap_shape = 'hourly_cap', FALSE) AND COALESCE(plan_cap_minutes, 1) > 0);
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_dollar_cap_check CHECK ((plan_cap_cents IS NOT NULL) = COALESCE(plan_cap_shape IN ('dollar_cap', 'flat_fee', 'contested_uncontested'), FALSE) AND COALESCE(plan_cap_cents, 1) > 0);
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_contested_cap_check CHECK ((plan_contested_cap_cents IS NOT NULL) = COALESCE(plan_cap_shape = 'contested_uncontested', FALSE) AND COALESCE(plan_contested_cap_cents, 1) > 0);

ALTER TABLE project ADD CONSTRAINT project_plan_benefit_rates_shape_check CHECK (plan_cap_shape IS NOT NULL OR (plan_rate_cents_per_hour IS NULL AND plan_paralegal_rate_cents_per_hour IS NULL));
ALTER TABLE project ADD CONSTRAINT project_plan_benefit_rates_check CHECK (COALESCE(plan_rate_cents_per_hour, 0) >= 0 AND COALESCE(plan_paralegal_rate_cents_per_hour, 0) >= 0);

-- Migration: 20261126230000_allow_durable_object_cutover_without_capture.sql
ALTER TABLE durable_object_handover DROP CONSTRAINT durable_object_handover_origin_check;
ALTER TABLE durable_object_handover DROP CONSTRAINT durable_object_handover_check;
ALTER TABLE durable_object_handover ADD CONSTRAINT durable_object_handover_origin_check CHECK (origin IN ('captured_source', 'fresh_native', 'source_discarded'));
ALTER TABLE durable_object_handover ADD CONSTRAINT durable_object_handover_check CHECK ((origin = 'captured_source' AND source_environment IS NOT NULL AND capture_sha256 IS NOT NULL) OR (origin = 'fresh_native' AND source_environment IS NULL AND capture_sha256 IS NULL AND notation_machines = 0 AND slack_projects = 0 AND slack_posted_events = 0) OR (origin = 'source_discarded' AND source_environment IS NOT NULL AND capture_sha256 IS NULL AND notation_machines = 0 AND slack_posted_events = 0));

-- Migration: 20261127010000_add_firm_drive_settings.sql
CREATE TABLE firm_drive_settings (
    firm_id uuid PRIMARY KEY REFERENCES firm(id) ON DELETE CASCADE,
    google_drive boolean NOT NULL
);

-- Firms already filing into Drive keep it; every other Firm starts with Drive off.
DO $$
BEGIN
INSERT INTO firm_drive_settings (firm_id, google_drive)
SELECT DISTINCT firm_id, true FROM project WHERE firm_id IS NOT NULL AND drive_folder_id IS NOT NULL;
END $$;

-- Migration: 20261127193400_deadline_scheduling.sql
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_category_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_category_check CHECK (category IN ('court', 'hearing', 'discovery', 'internal', 'tickler', 'trial_day', 'deposition', 'conference', 'consult', 'call'));
ALTER TABLE project_deadlines ADD COLUMN effort_minutes INTEGER NOT NULL DEFAULT 0 CHECK (effort_minutes >= 0);

DO $$
BEGIN
    UPDATE project_deadlines SET effort_minutes = CASE category
        WHEN 'court' THEN 360
        WHEN 'discovery' THEN 240
        WHEN 'internal' THEN 30
        WHEN 'tickler' THEN 15
        ELSE 0 END;
END $$;

ALTER TABLE firm_calendar_settings ADD COLUMN deadline_buffer_minutes INTEGER NOT NULL DEFAULT 15 CHECK (deadline_buffer_minutes BETWEEN 10 AND 1440);
ALTER TABLE firm_calendar_settings ADD COLUMN deadline_end_of_business TEXT NOT NULL DEFAULT '17:00:00' CHECK (deadline_end_of_business ~ '^([01][0-9]|2[0-3]):[0-5][0-9]:00$');
ALTER TABLE firm_calendar_settings ADD COLUMN deadline_effort_defaults JSONB NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(deadline_effort_defaults) = 'object');

-- Migration: 20261127200000_index_inbox_message_order.sql
CREATE INDEX message_conversation_occurred
    ON message (conversation_id, occurred_at DESC, id DESC);

-- Migration: 20261127200500_firm_workspace_provider.sql
ALTER TABLE firm ADD COLUMN workspace_provider TEXT NOT NULL DEFAULT 'google_workspace' CHECK (workspace_provider IN ('google_workspace', 'microsoft_365'));

-- Migration: 20261127232000_onboarding_signature_evidence.sql
CREATE TABLE onboarding_signature_evidence (
    asset_id uuid PRIMARY KEY REFERENCES asset(id) ON DELETE CASCADE,
    project_id uuid NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    firm_id uuid NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    provider text NOT NULL,
    provider_request_id text NOT NULL,
    provider_account_email text NOT NULL,
    signed_on date NOT NULL,
    verified_by uuid NOT NULL REFERENCES person(id),
    verified_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (provider, provider_request_id)
);

CREATE INDEX onboarding_signature_evidence_project ON onboarding_signature_evidence(project_id);

-- Migration: 20261128010000_plan_filing_rules.sql
-- The Firm supplies its own dated filing rules for each covered benefit.
CREATE TABLE legal_plan_filing_rule (
    legal_plan_id UUID NOT NULL REFERENCES legal_plan(id) ON DELETE CASCADE,
    benefit_code TEXT NOT NULL CHECK (benefit_code <> '' AND benefit_code = btrim(benefit_code)),
    effective_on DATE NOT NULL,
    trigger TEXT NOT NULL CHECK (trigger IN ('service_completed', 'hours_exhausted', 'matter_closed', 'hours_exhausted_or_matter_closed')),
    filing_window_days BIGINT CHECK (filing_window_days BETWEEN 1 AND 4294967295),
    filing_destination TEXT NOT NULL CHECK (btrim(filing_destination) <> ''),
    filer TEXT NOT NULL CHECK (btrim(filer) <> ''),
    PRIMARY KEY (legal_plan_id, benefit_code, effective_on)
);

ALTER TABLE project ADD COLUMN plan_member_rate_cents_per_hour INTEGER;
ALTER TABLE project ADD CONSTRAINT project_plan_member_rate_check CHECK (plan_member_rate_cents_per_hour IS NULL OR (plan_cap_shape IS NOT NULL AND plan_member_rate_cents_per_hour >= 0));

-- Migration: 20261128042000_link_efiling_fee_settlements.sql
-- Keep the amount observed on an accepted envelope separate from a posted Project Cost.
ALTER TABLE efiling_transactions ADD COLUMN fee_receipt_document_id UUID REFERENCES asset(id);
ALTER TABLE efiling_transactions ADD COLUMN fee_amount_cents BIGINT;
ALTER TABLE efiling_transactions ADD COLUMN fee_currency TEXT;
ALTER TABLE efiling_transactions ADD COLUMN fee_cost_id UUID REFERENCES project_costs(id);
ALTER TABLE efiling_transactions ADD COLUMN fee_source_reference TEXT;
ALTER TABLE efiling_transactions ADD COLUMN fee_bank_account_id UUID;
ALTER TABLE efiling_transactions ADD COLUMN fee_matched_by UUID REFERENCES person(id);
ALTER TABLE efiling_transactions ADD COLUMN fee_matched_at TIMESTAMPTZ;
ALTER TABLE efiling_transactions ADD CONSTRAINT efiling_fee_observation_complete CHECK ((fee_receipt_document_id IS NULL AND fee_amount_cents IS NULL AND fee_currency IS NULL) OR (fee_receipt_document_id IS NOT NULL AND fee_amount_cents IS NOT NULL AND fee_amount_cents > 0 AND fee_currency IS NOT NULL AND fee_currency ~ '^[A-Z]{3}$'));
ALTER TABLE efiling_transactions ADD CONSTRAINT efiling_fee_settlement_complete CHECK ((fee_cost_id IS NULL AND fee_source_reference IS NULL AND fee_bank_account_id IS NULL AND fee_matched_by IS NULL AND fee_matched_at IS NULL) OR (fee_cost_id IS NOT NULL AND fee_receipt_document_id IS NOT NULL AND fee_source_reference IS NOT NULL AND fee_bank_account_id IS NOT NULL AND fee_matched_by IS NOT NULL AND fee_matched_at IS NOT NULL));
CREATE UNIQUE INDEX efiling_fee_receipt_once ON efiling_transactions (fee_receipt_document_id) WHERE fee_receipt_document_id IS NOT NULL;
CREATE UNIQUE INDEX efiling_fee_cost_once ON efiling_transactions (fee_cost_id) WHERE fee_cost_id IS NOT NULL;
CREATE UNIQUE INDEX efiling_fee_source_once ON efiling_transactions (fee_source_reference) WHERE fee_source_reference IS NOT NULL;
CREATE INDEX project_costs_source_lookup ON project_costs (source_reference) WHERE source_reference IS NOT NULL;

-- Migration: 20261128050000_time_entry_proposal.sql
-- Time a lawyer has not yet approved (LAW-583, LAW-584). A Time Entry
-- Proposal is recorded from the CLI or proposed from a Project's dated record
-- (a Communication, a filed document, a completed Deadline, an e-filing). It
-- prices nothing: approval creates the Time Entry and freezes its rate.
-- See docs/glossary/time-entry-proposal.md.
CREATE TABLE time_entry_proposal (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    timekeeper_id UUID NOT NULL,
    performed_on DATE NOT NULL,
    minutes INTEGER NOT NULL CHECK (minutes BETWEEN 1 AND 1440),
    narrative TEXT NOT NULL CHECK (length(btrim(narrative)) BETWEEN 1 AND 2000),
    -- `lawyer` is time a lawyer recorded by hand; every other kind names the
    -- dated record the proposal was drawn from.
    source_kind TEXT NOT NULL CHECK (source_kind IN ('lawyer', 'communication', 'document', 'deadline', 'efiling')),
    source_id UUID,
    -- The caller's retry key: replaying an add returns the first row.
    request_id UUID NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending_review', 'approved', 'discarded')),
    created_by UUID NOT NULL REFERENCES person(id),
    reviewed_by UUID REFERENCES person(id),
    reviewed_at TIMESTAMPTZ,
    entry_id UUID UNIQUE REFERENCES time_entry(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    -- Work dated before the day it was recorded is backfilled.
    backfilled BOOLEAN GENERATED ALWAYS AS (performed_on < (timezone('UTC', inserted_at))::date) STORED,
    UNIQUE (project_id, request_id),
    FOREIGN KEY (project_id, timekeeper_id) REFERENCES person_project_role (project_id, person_id),
    CONSTRAINT time_entry_proposal_source CHECK ((source_kind = 'lawyer') = (source_id IS NULL)),
    CONSTRAINT time_entry_proposal_review_evidence CHECK (
        (status = 'pending_review' AND reviewed_by IS NULL AND reviewed_at IS NULL AND entry_id IS NULL)
        OR (status = 'discarded' AND reviewed_by IS NOT NULL AND reviewed_at IS NOT NULL AND entry_id IS NULL)
        OR (status = 'approved' AND reviewed_by IS NOT NULL AND reviewed_at IS NOT NULL AND entry_id IS NOT NULL)
    )
);
-- One proposal per source record, so a repeated backfill adds nothing.
CREATE UNIQUE INDEX time_entry_proposal_source_record
    ON time_entry_proposal (project_id, source_kind, source_id) WHERE source_id IS NOT NULL;
CREATE INDEX time_entry_proposal_project ON time_entry_proposal (project_id, status, performed_on, id);

-- Proposals are retained. Only a pending proposal changes, and only its
-- performed date, minutes, narrative, and review decision.
CREATE FUNCTION protect_time_entry_proposal() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time Entry Proposals are retained; discard one instead';
    END IF;
    IF OLD.status <> 'pending_review' THEN
        RAISE EXCEPTION 'A reviewed Time Entry Proposal keeps its decision';
    END IF;
    IF (to_jsonb(OLD) - ARRAY['performed_on','minutes','narrative','status','reviewed_by','reviewed_at','entry_id','updated_at','backfilled']) IS DISTINCT FROM
       (to_jsonb(NEW) - ARRAY['performed_on','minutes','narrative','status','reviewed_by','reviewed_at','entry_id','updated_at','backfilled']) THEN
        RAISE EXCEPTION 'A Time Entry Proposal keeps its Project, timekeeper, and source';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_proposal_retained BEFORE UPDATE OR DELETE ON time_entry_proposal
    FOR EACH ROW EXECUTE FUNCTION protect_time_entry_proposal();

-- Migration: 20261128050100_legal_plan_claim_filing.sql
-- Where and how a Legal Plan takes its claims (LAW-585, part of LAW-535):
-- the claims address or portal, the email subject, a separate invoice
-- address, and the proof the plan asks for. Firm data, set with
-- `navigator legal-plans claim-filing`; the claim packet reads it rather
-- than hard-coding any plan. See docs/legal-plans.md.
ALTER TABLE legal_plan ADD COLUMN claim_filing JSONB;

-- Migration: 20261128050200_invoice_destination_approval.sql
-- A lawyer's approval to collect one invoice into the Firm's Stripe
-- Operating account instead of trust (ENG-1343). A missing trust route never
-- selects Operating on its own; this row is the audit record of the
-- exception: who approved, when, why, the destination, and — through the
-- invoice or Matter Billing Batch that references it — what for.
CREATE TABLE invoice_destination_approval (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    project_id UUID NOT NULL REFERENCES project(id),
    destination TEXT NOT NULL CHECK (destination = 'operating'),
    reason TEXT NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 1000),
    -- The reviewed invoice digest the approval was given for.
    preview_digest TEXT NOT NULL CHECK (length(preview_digest) > 0),
    approved_by UUID NOT NULL REFERENCES person(id),
    approved_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX invoice_destination_approval_project ON invoice_destination_approval (project_id, approved_at);

CREATE FUNCTION protect_invoice_destination_approval() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'An invoice destination approval is a retained audit record';
END;
$$;
CREATE TRIGGER invoice_destination_approval_retained BEFORE UPDATE OR DELETE ON invoice_destination_approval
    FOR EACH ROW EXECUTE FUNCTION protect_invoice_destination_approval();

-- An Operating batch names the one approval it collects under; a retry
-- stays pinned to it.
ALTER TABLE matter_billing_batch ADD COLUMN destination_approval_id UUID UNIQUE REFERENCES invoice_destination_approval(id);
ALTER TABLE matter_billing_batch ADD CONSTRAINT matter_billing_batch_operating_approved CHECK (destination_approval_id IS NULL OR (stripe_account_id IS NOT NULL AND NOT stripe_iolta));

-- Migration: 20261128050300_stripe_customer.sql
-- One Stripe Customer per billed Person in each of the Firm's Stripe
-- accounts (ENG-1342, LAW-571). A draft reuses it rather than creating a
-- Customer per invoice. Stripe ids are not secrets; keys never land here.
CREATE TABLE stripe_customer (
    firm_id UUID NOT NULL REFERENCES firm(id),
    stripe_account_id TEXT NOT NULL CHECK (stripe_account_id ~ '^acct_[A-Za-z0-9]+$'),
    person_id UUID NOT NULL REFERENCES person(id),
    customer_id TEXT NOT NULL CHECK (customer_id ~ '^cus_[A-Za-z0-9]+$'),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (stripe_account_id, person_id)
);
CREATE INDEX stripe_customer_firm ON stripe_customer (firm_id);

-- The Person a batch bills, so its draft finds that Person's Customer.
ALTER TABLE matter_billing_batch ADD COLUMN billed_person_id UUID REFERENCES person(id);

-- Migration: 20261128050400_matter_invoice_ledger.sql
-- The Matter Invoice ledger (LAW-507). Stripe is the only invoice issuer;
-- money collected outside Stripe (in person, by check or wire) is recorded by
-- hand. Each invoice has its payments as separate rows, so the balance due is
-- the invoice less its payments. Xero no longer issues or mirrors invoices:
-- every `xero_invoice` row becomes a ledger row with `source = 'xero'` and its
-- Xero id kept as `external_id`, and the work, costs, batches and trust
-- allocations that named a Xero invoice now name its ledger row. Nothing is
-- deleted from object storage.
CREATE TABLE matter_invoice (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    source TEXT NOT NULL CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'xero')),
    -- The issuer's id: a Stripe invoice id, a check number, a Xero id kept as
    -- history. Absent only on a Stripe draft not yet created.
    external_id TEXT CHECK (external_id IS NULL OR length(btrim(external_id)) BETWEEN 1 AND 200),
    -- What the client sees naming the invoice.
    reference TEXT NOT NULL CHECK (length(btrim(reference)) BETWEEN 1 AND 200),
    status TEXT NOT NULL CHECK (status IN ('pending', 'draft', 'sent', 'paid', 'void', 'uncollectible')),
    amount_cents BIGINT NOT NULL CHECK (amount_cents >= 0),
    currency TEXT NOT NULL CHECK (currency ~ '^[A-Z]{3}$'),
    issued_on DATE,
    due_on DATE,
    payer TEXT CHECK (payer IS NULL OR length(btrim(payer)) BETWEEN 1 AND 300),
    memo TEXT CHECK (memo IS NULL OR length(btrim(memo)) BETWEEN 1 AND 2000),
    -- Why a void or uncollectible invoice ended that way.
    status_reason TEXT CHECK (status_reason IS NULL OR length(btrim(status_reason)) BETWEEN 1 AND 1000),
    client_visible BOOLEAN NOT NULL DEFAULT false,
    receipt_document_id UUID REFERENCES asset(id),
    -- A Navigator-composed Stripe invoice: its retry key, frozen lines and
    -- terms, where it collects, and the billed Person.
    request_id UUID,
    composition JSONB,
    destination TEXT CHECK (destination IN ('trust', 'operating')),
    trust_state TEXT CHECK (trust_state IS NULL OR trust_state ~ '^[A-Z]{2}$'),
    stripe_account_id TEXT CHECK (stripe_account_id IS NULL OR stripe_account_id ~ '^acct_[A-Za-z0-9]+$'),
    destination_approval_id UUID UNIQUE REFERENCES invoice_destination_approval(id),
    billed_person_id UUID REFERENCES person(id),
    first_attempted_at TIMESTAMPTZ,
    created_by UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (project_id, source, external_id),
    UNIQUE (project_id, request_id),
    CONSTRAINT matter_invoice_issued CHECK (status = 'pending' OR external_id IS NOT NULL OR source <> 'stripe'),
    CONSTRAINT matter_invoice_destination CHECK (
        (destination IS NULL AND destination_approval_id IS NULL)
        OR (destination = 'trust' AND destination_approval_id IS NULL AND stripe_account_id IS NOT NULL)
        OR (destination = 'operating' AND destination_approval_id IS NOT NULL AND stripe_account_id IS NOT NULL AND trust_state IS NULL)
    )
);
CREATE INDEX matter_invoice_project ON matter_invoice (project_id, issued_on, id);
CREATE INDEX matter_invoice_external ON matter_invoice (external_id) WHERE external_id IS NOT NULL;

CREATE TABLE matter_invoice_payment (
    id UUID PRIMARY KEY,
    invoice_id UUID NOT NULL REFERENCES matter_invoice(id),
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    received_on DATE NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'xero')),
    external_id TEXT CHECK (external_id IS NULL OR length(btrim(external_id)) BETWEEN 1 AND 200),
    payer TEXT CHECK (payer IS NULL OR length(btrim(payer)) BETWEEN 1 AND 300),
    memo TEXT CHECK (memo IS NULL OR length(btrim(memo)) BETWEEN 1 AND 2000),
    client_visible BOOLEAN NOT NULL DEFAULT false,
    recorded_by UUID REFERENCES person(id),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (invoice_id, source, external_id)
);
CREATE INDEX matter_invoice_payment_invoice ON matter_invoice_payment (invoice_id, received_on, id);

-- Payments are evidence: corrected by a new row, never edited or deleted.
CREATE FUNCTION protect_matter_invoice_payment() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'A Matter Invoice payment is retained; record a correction instead';
END;
$$;
CREATE TRIGGER matter_invoice_payment_retained BEFORE UPDATE OR DELETE ON matter_invoice_payment
    FOR EACH ROW EXECUTE FUNCTION protect_matter_invoice_payment();

-- Work, costs, batches and trust lines name their invoice by ledger row.
ALTER TABLE time_entry ADD COLUMN matter_invoice_id UUID REFERENCES matter_invoice(id);
ALTER TABLE project_costs ADD COLUMN matter_invoice_id UUID REFERENCES matter_invoice(id);
ALTER TABLE matter_billing_batch ADD COLUMN matter_invoice_id UUID UNIQUE REFERENCES matter_invoice(id);
ALTER TABLE iolta_allocation ADD COLUMN matter_invoice_id UUID REFERENCES matter_invoice(id);

-- Carry every Xero invoice into the ledger as history, then relink. Clients
-- saw these on the matter, so they stay client-visible. A Xero id work was
-- marked under without a mirrored invoice keeps a ledger row too, so no link
-- is lost. The audit triggers refuse unattributed updates; this relink
-- changes no billing state, so they are off only for it.
DO $$
BEGIN
INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents, currency, issued_on, due_on, client_visible, inserted_at, updated_at)
SELECT gen_random_uuid(), x.project_id, 'xero', x.xero_invoice_id, x.reference,
    CASE upper(x.status)
        WHEN 'DRAFT' THEN 'draft' WHEN 'SUBMITTED' THEN 'draft'
        WHEN 'PAID' THEN 'paid' WHEN 'VOIDED' THEN 'void' WHEN 'DELETED' THEN 'void'
        ELSE 'sent' END,
    x.amount_cents, x.currency, (x.issued_at AT TIME ZONE 'UTC')::date,
    (x.due_at AT TIME ZONE 'UTC')::date, true, x.inserted_at, x.updated_at
FROM xero_invoice x JOIN project p ON p.id = x.project_id;

INSERT INTO matter_invoice_payment (id, invoice_id, amount_cents, received_on, source, external_id, memo, client_visible, inserted_at)
SELECT gen_random_uuid(), m.id, x.amount_paid_cents, (x.updated_at AT TIME ZONE 'UTC')::date, 'xero',
    x.xero_invoice_id || ':paid', 'Paid to date when Xero invoicing was retired', true, x.updated_at
FROM xero_invoice x JOIN matter_invoice m ON m.source = 'xero' AND m.external_id = x.xero_invoice_id
    AND m.project_id = x.project_id
WHERE x.amount_paid_cents > 0;

INSERT INTO matter_invoice (id, project_id, source, external_id, reference, status, amount_cents, currency, memo)
SELECT gen_random_uuid(), marked.project_id, 'xero', marked.xero_invoice_id,
    'Xero invoice ' || marked.xero_invoice_id, 'sent', 0, 'USD',
    'Recorded when Xero invoicing was retired; the Xero invoice was never mirrored'
FROM (
    SELECT project_id, xero_invoice_id FROM time_entry WHERE xero_invoice_id IS NOT NULL
    UNION SELECT project_id, xero_invoice_id FROM project_costs WHERE xero_invoice_id IS NOT NULL
    UNION SELECT project_id, xero_invoice_id FROM matter_billing_batch WHERE xero_invoice_id IS NOT NULL
    UNION SELECT project_id, xero_invoice_id FROM iolta_allocation WHERE xero_invoice_id IS NOT NULL
) marked
WHERE NOT EXISTS (SELECT 1 FROM matter_invoice m WHERE m.source = 'xero'
    AND m.external_id = marked.xero_invoice_id AND m.project_id = marked.project_id);

ALTER TABLE time_entry DISABLE TRIGGER time_entry_audit_update;
ALTER TABLE time_entry DISABLE TRIGGER time_entry_stage_firm;
UPDATE time_entry t SET matter_invoice_id = m.id FROM matter_invoice m
WHERE t.xero_invoice_id IS NOT NULL AND m.source = 'xero' AND m.external_id = t.xero_invoice_id
    AND m.project_id = t.project_id;
ALTER TABLE time_entry ENABLE TRIGGER time_entry_audit_update;
ALTER TABLE time_entry ENABLE TRIGGER time_entry_stage_firm;

ALTER TABLE project_costs DISABLE TRIGGER project_costs_audit_update;
UPDATE project_costs c SET matter_invoice_id = m.id FROM matter_invoice m
WHERE c.xero_invoice_id IS NOT NULL AND m.source = 'xero' AND m.external_id = c.xero_invoice_id
    AND m.project_id = c.project_id;
ALTER TABLE project_costs ENABLE TRIGGER project_costs_audit_update;

UPDATE matter_billing_batch b SET matter_invoice_id = m.id FROM matter_invoice m
WHERE b.xero_invoice_id IS NOT NULL AND m.source = 'xero' AND m.external_id = b.xero_invoice_id
    AND m.project_id = b.project_id;

UPDATE iolta_allocation a SET matter_invoice_id = m.id FROM matter_invoice m
WHERE m.source = 'xero' AND m.external_id = a.xero_invoice_id AND m.project_id = a.project_id;
END $$;

ALTER TABLE time_entry DROP CONSTRAINT time_entry_status_evidence;
ALTER TABLE time_entry DROP COLUMN xero_invoice_id;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_status_evidence CHECK ((billing_status IN ('unbilled', 'reserved') AND matter_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'invoiced' AND matter_invoice_id IS NOT NULL AND written_off_reason IS NULL) OR (billing_status = 'written_off' AND matter_invoice_id IS NULL AND written_off_reason IS NOT NULL));
CREATE INDEX time_entry_matter_invoice ON time_entry (matter_invoice_id) WHERE matter_invoice_id IS NOT NULL;

ALTER TABLE project_costs DROP CONSTRAINT project_costs_check;
ALTER TABLE project_costs DROP COLUMN xero_invoice_id;
ALTER TABLE project_costs ADD CONSTRAINT project_costs_invoiced_evidence CHECK ((billing_status = 'invoiced') = (matter_invoice_id IS NOT NULL));

-- A Matter Billing Batch collects through Stripe; a completed Xero batch
-- keeps its invoice as a ledger row.
ALTER TABLE matter_billing_batch DROP CONSTRAINT matter_billing_batch_issuer;
ALTER TABLE matter_billing_batch DROP COLUMN xero_invoice_id;
ALTER TABLE matter_billing_batch DROP COLUMN xero_contact_id;
ALTER TABLE matter_billing_batch ADD CONSTRAINT matter_billing_batch_issuer CHECK ((stripe_account_id IS NOT NULL) OR (NOT stripe_iolta AND stripe_invoice_id IS NULL));

-- A trust withdrawal line settles a ledger invoice.
DROP INDEX iolta_allocation_withdrawal_invoice_key;
ALTER TABLE iolta_allocation DROP COLUMN xero_invoice_id;
ALTER TABLE iolta_allocation ALTER COLUMN matter_invoice_id SET NOT NULL;
CREATE UNIQUE INDEX iolta_allocation_withdrawal_invoice_key ON iolta_allocation (withdrawal_id, matter_invoice_id);

DROP TABLE xero_invoice;

-- Migration: 20261128050500_purchase_stripe_only.sql
-- Purchases collect through Stripe only (LAW-507). A one-time Purchase is a
-- sent Stripe invoice on the Firm's Operating account; a recurring one stays
-- hosted Stripe Checkout. Xero no longer raises, reads, or cancels a
-- Purchase invoice.
--
-- History: a Purchase Xero already invoiced keeps that invoice id, and a
-- legacy Xero subscription keeps its repeating-invoice id, both read-only in
-- `legacy_xero_*`, so the Firm can reconcile them in Xero. The Xero contact
-- id is dropped. A reservation Xero never answered, or an unpaid Xero
-- invoice Navigator can no longer check, is expired: it stops blocking a new
-- Purchase, and any payment it received is reconciled by hand.
ALTER TABLE purchase DROP CONSTRAINT purchase_provider_receipt;
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_admission;
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_activation;
ALTER TABLE purchase ADD COLUMN legacy_xero_invoice_id TEXT;
ALTER TABLE purchase ADD COLUMN legacy_xero_repeating_invoice_id TEXT;
ALTER TABLE purchase ADD COLUMN stripe_invoice_id TEXT UNIQUE CHECK (stripe_invoice_id IS NULL OR stripe_invoice_id ~ '^in_[A-Za-z0-9]+$');

DO $$
BEGIN
    UPDATE purchase SET legacy_xero_invoice_id = xero_invoice_id,
        legacy_xero_repeating_invoice_id = xero_repeating_invoice_id;
    UPDATE purchase SET state = 'expired', updated_at = now()
        WHERE stripe_account_id IS NULL AND state IN ('invoicing', 'invoiced');
    -- A one-time Purchase never competes with a subscription; the index is
    -- recreated below with that filter.
    DROP INDEX purchase_one_stripe_subscription;
END $$;

ALTER TABLE purchase DROP COLUMN xero_invoice_id;
ALTER TABLE purchase DROP COLUMN xero_repeating_invoice_id;
ALTER TABLE purchase DROP COLUMN xero_contact_id;

-- Every unpaid, invoiced, or active Purchase is bound to Stripe, or is Xero history.
ALTER TABLE purchase ADD CONSTRAINT purchase_provider CHECK (state IN ('complimentary', 'expired') OR stripe_account_id IS NOT NULL OR legacy_xero_invoice_id IS NOT NULL);
-- An invoiced or active Purchase names exactly one provider receipt.
ALTER TABLE purchase ADD CONSTRAINT purchase_provider_receipt CHECK (state NOT IN ('invoiced', 'active') OR num_nonnulls(legacy_xero_invoice_id, stripe_checkout_session_id, stripe_invoice_id) = 1);
-- A one-time Stripe Purchase is an invoice with no renewal terms; a recurring one is hosted Checkout with accepted terms.
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_admission CHECK ((stripe_account_id IS NULL AND stripe_firm_id IS NULL AND stripe_invoice_id IS NULL) OR (stripe_account_id IS NOT NULL AND stripe_firm_id IS NOT NULL AND legacy_xero_invoice_id IS NULL AND ((cadence = 'once' AND renewal_terms IS NULL AND stripe_checkout_session_id IS NULL) OR (cadence <> 'once' AND renewal_terms IS NOT NULL AND btrim(renewal_terms) <> '' AND renewal_consented_at IS NOT NULL AND stripe_invoice_id IS NULL))));
-- Activation needs the paid invoice, or the paid subscription and its period.
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_activation CHECK (stripe_account_id IS NULL OR state <> 'active' OR (cadence = 'once' AND stripe_invoice_id IS NOT NULL) OR (cadence <> 'once' AND stripe_customer_id IS NOT NULL AND stripe_subscription_id IS NOT NULL AND stripe_period_end IS NOT NULL));

-- A Client cannot open monthly and yearly Stripe checkout concurrently.
CREATE UNIQUE INDEX purchase_one_stripe_subscription ON purchase (person_id)
    WHERE stripe_account_id IS NOT NULL AND cadence <> 'once' AND renewal_cancelled_at IS NULL AND state <> 'expired';

-- Migration: 20261128180000_add_docusign_connect_health.sql
ALTER TABLE docusign_completion_cursor ALTER COLUMN checked_through DROP NOT NULL;
ALTER TABLE docusign_completion_cursor ADD COLUMN last_connect_received_at TIMESTAMPTZ;
ALTER TABLE docusign_completion_cursor ADD COLUMN last_connect_notice_at TIMESTAMPTZ;

-- Migration: 20261128181000_stripe_invoice_account_identity.sql
-- One Stripe invoice can be attributed to only one matter on its account.
CREATE UNIQUE INDEX matter_invoice_stripe_identity
    ON matter_invoice (stripe_account_id, external_id)
    WHERE source = 'stripe' AND stripe_account_id IS NOT NULL AND external_id IS NOT NULL;

-- Migration: 20261129001500_accounting_source_identifiers.sql
-- Preserve account and invoice relationships as external references.
ALTER TABLE entity RENAME COLUMN xero_id TO accounting_contact_id;
ALTER TABLE person RENAME COLUMN xero_contact_id TO accounting_contact_id;
ALTER TABLE iolta_account RENAME COLUMN xero_account_code TO external_account_code;
ALTER TABLE iolta_account RENAME COLUMN xero_account_id TO external_account_id;
ALTER TABLE iolta_withdrawal RENAME COLUMN xero_transaction_id TO external_transaction_id;
ALTER TABLE product RENAME COLUMN xero_item_code TO external_item_code;
ALTER TABLE purchase RENAME COLUMN legacy_xero_invoice_id TO external_invoice_id;
ALTER TABLE purchase RENAME COLUMN legacy_xero_repeating_invoice_id TO external_recurring_invoice_id;
DO $$
BEGIN
    ALTER VIEW person_directory RENAME COLUMN xero_contact_id TO accounting_contact_id;
END
$$;

ALTER TABLE matter_invoice DROP CONSTRAINT matter_invoice_source_check;
ALTER TABLE matter_invoice_payment DROP CONSTRAINT matter_invoice_payment_source_check;

DO $$
BEGIN
    UPDATE matter_invoice SET source = 'imported' WHERE source = 'xero';
    -- Existing payment receipts remain immutable. Enforce current sources on new rows.
    ALTER TABLE matter_invoice_payment ADD CONSTRAINT matter_invoice_payment_source_check
        CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'imported')) NOT VALID;
    UPDATE firm_integration_secret SET status = 'revoked', updated_at = now()
        WHERE provider = 'xero' AND status = 'active';
END
$$;

ALTER TABLE matter_invoice ADD CONSTRAINT matter_invoice_source_check CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'imported'));

-- Migration: 20261129010000_revoke_person_sessions.sql
ALTER TABLE person ADD COLUMN sessions_revoked_at TIMESTAMPTZ;

CREATE FUNCTION revoke_changed_person_sessions() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    NEW.sessions_revoked_at := clock_timestamp();
    RETURN NEW;
END
$$;

CREATE TRIGGER revoke_changed_person_sessions
BEFORE UPDATE OF role, is_admitted ON person
FOR EACH ROW WHEN (OLD.role IS DISTINCT FROM NEW.role OR OLD.is_admitted IS DISTINCT FROM NEW.is_admitted)
EXECUTE FUNCTION revoke_changed_person_sessions();

-- Migration: 20261129010100_firm_visible_entity.sql
CREATE VIEW firm_visible_entity AS
SELECT id AS firm_id, entity_id FROM firm
UNION
SELECT firm_id, entity_id FROM project WHERE firm_id IS NOT NULL
UNION
SELECT p.firm_id, r.entity_id FROM project_reference r
JOIN project p ON p.id = r.project_id
WHERE p.firm_id IS NOT NULL AND r.entity_id IS NOT NULL;

-- Migration: 20261129010200_scope_graph_observation_writes.sql
CREATE FUNCTION check_graph_observation_scope() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.firm_id::text IS DISTINCT FROM current_setting('navigator.observation_firm', true)
       OR NEW.actor_person_id::text IS DISTINCT FROM current_setting('navigator.observation_actor', true)
       OR NOT EXISTS (
           SELECT 1 FROM person_firm_role
           WHERE person_id = NEW.actor_person_id AND firm_id = NEW.firm_id AND membership IN ('lawyer', 'admin')
       )
       OR (NEW.project_id IS NOT NULL AND NOT EXISTS (
           SELECT 1 FROM project WHERE id = NEW.project_id AND firm_id = NEW.firm_id FOR SHARE
       ))
       OR (NEW.subject_type = 'person' AND NOT EXISTS (
           SELECT 1 FROM firm_visible_person WHERE person_id = NEW.subject_id AND firm_id = NEW.firm_id
       ))
       OR (NEW.subject_type = 'entity' AND NOT EXISTS (
           SELECT 1 FROM firm_visible_entity WHERE entity_id = NEW.subject_id AND firm_id = NEW.firm_id
       ))
    THEN
        RAISE EXCEPTION 'invalid graph observation scope' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER check_graph_observation_scope
BEFORE INSERT ON relationship_log
FOR EACH ROW WHEN (NEW.graph_scope IS NOT NULL)
EXECUTE FUNCTION check_graph_observation_scope();

-- Migration: 20261129010300_attribute_project_relationships.sql
-- Preserve the historical Firm identifier after retirement, as relationship_log does.
ALTER TABLE relationship ADD COLUMN firm_id UUID;
ALTER TABLE entity_role ADD COLUMN firm_id UUID;
ALTER TABLE relationship ADD COLUMN project_id UUID REFERENCES project(id);
ALTER TABLE relationship ADD COLUMN actor_person_id UUID REFERENCES person(id);

-- A Project adversity observation records its author and Project on the source
-- log. Capture the owning Firm at write time, including across later moves.
CREATE FUNCTION attribute_project_relationship() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    SELECT l.actor_person_id, l.project_id, p.firm_id
    INTO NEW.actor_person_id, NEW.project_id, NEW.firm_id
    FROM relationship_log l
    JOIN project p ON p.id = l.project_id
    WHERE l.id::text = NEW.source_id #>> '{}'
      AND l.subject_type = 'project' AND l.subject_id = l.project_id
      AND l.action = 'adversity_recorded'
    FOR SHARE OF p;
    RETURN NEW;
END
$$;

CREATE TRIGGER attribute_project_relationship
BEFORE INSERT ON "relationship"
FOR EACH ROW WHEN (NEW.source_kind = 'manual' AND jsonb_typeof(NEW.source_id) = 'string')
EXECUTE FUNCTION attribute_project_relationship();

-- Migration: 20261129010400_filter_graph_traversal.sql
-- Build the parameter set from persisted ownership before each AGE traversal.
-- Ambiguous and unattributed sources contribute neither vertices nor counts.
CREATE FUNCTION graph_firm_frontier(input jsonb, firms uuid[]) RETURNS ag_catalog.agtype
LANGUAGE SQL STABLE SET search_path = pg_catalog, public, ag_catalog AS $$
    SELECT (input || jsonb_build_object(
        'firms', to_jsonb(firms),
        'roles', COALESCE((SELECT jsonb_agg(person_id::text || '/' || entity_id::text || '/' || role)
                             FROM entity_role WHERE firm_id = ANY(firms)), '[]'),
        'projects', COALESCE((SELECT jsonb_agg(id::text) FROM project WHERE firm_id = ANY(firms)), '[]'),
        'sources', COALESCE((
            SELECT jsonb_agg(source) FROM (
                SELECT COALESCE(r.source_id->'id'->>'Uuid', r.source_id #>> '{}') AS source
                FROM relationship r LEFT JOIN project p ON p.id = r.project_id
                WHERE r.source_id IS NOT NULL
                GROUP BY 1 HAVING bool_and(COALESCE(r.firm_id = ANY(firms), false)
                    AND (r.project_id IS NULL OR p.firm_id IS NOT DISTINCT FROM r.firm_id)
                    AND (input->>'project' IS NULL OR r.project_id::text IS NOT DISTINCT FROM input->>'project'))
            ) attributed WHERE source IS NOT NULL
        ), '[]')
    ))::text::ag_catalog.agtype;
$$;

CREATE OR REPLACE FUNCTION graph_project_attach(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(seed::jsonb, ARRAY(SELECT firm_id FROM project WHERE id = (seed::jsonb->>'seed')::uuid AND firm_id IS NOT NULL));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:WORKS_ON]-(p:Project)
        WHERE p.id = $seed AND p.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:HANDLES]->(p:Project)
        WHERE p.id = $seed AND p.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HANDLES', kind: null, role: null,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_project_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(frontier::jsonb, ARRAY(SELECT firm_id FROM project WHERE id = (frontier::jsonb->>'project')::uuid AND firm_id IS NOT NULL));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier AND r.source_id IN $sources
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier AND x.id IN $firms
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_lawyer_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(frontier::jsonb, ARRAY(SELECT (value)::uuid FROM jsonb_array_elements_text(frontier::jsonb->'firms')));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]-(x)
        WHERE a.id IN $frontier
          AND (startNode(r).id + '/' + endNode(r).id + '/' + r.role) IN $roles
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name, to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier AND r.source_id IN $sources
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier AND x.id IN $firms
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[r:WORKS_ON]->(x:Project)
        WHERE a.id IN $frontier AND x.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_firm_view(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(seed::jsonb, ARRAY[(seed::jsonb->>'seed')::uuid]);
BEGIN
    -- Each arm returns plain grouping columns (AGE rejects a RETURN map that
    -- mixes grouping keys with aggregates) and the SELECT wraps them into one
    -- JSON map per tie. The `(x::text)::jsonb` round-trip re-homes an agtype
    -- value into the JSON object verbatim.
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'adversary',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.source_id IN $sources AND r.kind = 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'co_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE p.id IN $projects AND r.role <> 'client'
        MATCH (m2:Person)-[r2:WORKS_ON]->(p)
        MATCH (m2)-[:MEMBER_OF]->(fb:Firm)
        WHERE m2 <> a AND fb.id <> fa.id AND r2.role <> 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT p) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'of_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.source_id IN $sources AND r.kind <> 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'client',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE p.id IN $projects AND r.role <> 'client'
        MATCH (c:Person)-[r2:WORKS_ON]->(p)
        MATCH (c)-[:MEMBER_OF]->(fb:Firm)
        WHERE c <> a AND fb.id <> fa.id AND r2.role = 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT c) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
END
$$;

-- Migration: 20261129010500_scope_cached_conflict_reports.sql
-- A cached result belongs to the Firm that screened the matter.
ALTER TABLE plan_intake ADD COLUMN conflict_firm_id UUID;

-- Migration: 20261129120000_create_derived_relationship_log.sql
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

-- Migration: 20261129121500_matter_invoice_credit.sql
-- Reserve credit before submitting an invoice draft to Stripe.
-- Keep the allocation with its invoice, including after the invoice is replaced.
CREATE TABLE matter_invoice_credit (
    invoice_id UUID PRIMARY KEY REFERENCES matter_invoice(id),
    payment_id UUID REFERENCES matter_invoice_payment(id),
    transfer_entry_id UUID REFERENCES journal_entry(id),
    transfer_key TEXT,
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    CHECK (num_nonnulls(payment_id, transfer_entry_id) = 1),
    CHECK ((transfer_entry_id IS NULL) = (transfer_key IS NULL))
);
CREATE INDEX matter_invoice_credit_payment ON matter_invoice_credit (payment_id);

CREATE INDEX matter_invoice_credit_transfer ON matter_invoice_credit (transfer_key);

-- A trust credit uses the cleared bank transfer and its exact Project allocation.
CREATE FUNCTION matter_invoice_credit_transfer(transfer UUID, project UUID, currency TEXT)
RETURNS TABLE (transfer_key TEXT, available_cents NUMERIC, transfer_total_cents NUMERIC) LANGUAGE sql AS $$
    WITH eligible AS (
        SELECT e.id, e.firm_id
        FROM journal_entry e
        JOIN project p ON p.firm_id = e.firm_id
        WHERE e.id = transfer AND p.id = project
          AND e.reversal_of IS NULL
          AND NOT EXISTS (SELECT FROM journal_entry r WHERE r.reversal_of = e.id)
          AND NOT EXISTS (
              SELECT FROM jsonb_array_elements(e.payload->'links') link
              WHERE link->>'kind' = 'invoice_payment'
          )
    ), allocation AS (
        SELECT least(
            coalesce(sum(-p.quantity) FILTER (
                WHERE p.category = 'trust' AND p.ownership = 'client' AND p.quantity < 0), 0),
            coalesce(sum(p.quantity) FILTER (
                WHERE p.category IN ('earned_fee', 'reimbursement')
                  AND p.ownership = 'firm' AND p.quantity > 0), 0)
        ) AS cents
        FROM eligible e JOIN journal_posting p ON p.entry_id = e.id
        WHERE p.project_id = project
          AND p.unit = jsonb_build_object('kind', 'fiat', 'currency', currency, 'decimals', 2)
    ), snapshots AS (
        SELECT jsonb_build_array(e.firm_id, ref.provider, ref.provider_scope,
                                 snapshot.payload->'facts'->>'transfer_id')::text AS key,
               snapshot.payload
        FROM eligible e
        JOIN journal_entry_source source ON source.entry_id = e.id
        JOIN journal_source_reference ref ON ref.id = source.source_id AND ref.firm_id = e.firm_id
        JOIN LATERAL (
            SELECT s.payload FROM journal_source_snapshot s
            WHERE s.source_id = ref.id AND s.firm_id = e.firm_id
            ORDER BY s.retrieved_at DESC, s.id DESC LIMIT 1
        ) snapshot ON true
        WHERE snapshot.payload->'facts'->>'kind' = 'bank_transfer'
          AND snapshot.payload->'facts'->>'transfer_id' IS NOT NULL
          AND snapshot.payload->'unit' = jsonb_build_object('kind', 'fiat', 'currency', currency, 'decimals', 2)
    )
    SELECT min(s.key), a.cents, min(abs((s.payload->>'quantity')::numeric))
    FROM snapshots s CROSS JOIN allocation a
    GROUP BY a.cents
    HAVING count(DISTINCT s.key) = 1
       AND bool_and(coalesce(s.payload->>'status' = 'completed'
                    AND s.payload->'facts'->'reconciled' = 'true'::jsonb, false))
       AND a.cents > 0;
$$;

CREATE FUNCTION reserve_matter_invoice_credit() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    credit JSONB := NEW.composition->'credit';
    receipt RECORD;
    used_from_receipt NUMERIC;
    available_for_matter NUMERIC;
    cents BIGINT;
    transfer UUID;
    transfer_identity TEXT;
    authorized_cents NUMERIC;
    transfer_total_cents NUMERIC;
BEGIN
    IF credit IS NULL OR credit = 'null'::jsonb THEN
        RETURN NEW;
    END IF;
    cents := (credit->>'amount_cents')::bigint;
    transfer := (credit->>'transfer_entry_id')::uuid;
    IF cents IS NULL OR cents <= 0 OR
       num_nonnulls(credit->>'payment_id', transfer) <> 1 THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'Select one payment or cleared trust transfer';
    END IF;

    IF transfer IS NOT NULL THEN
        SELECT evidence.transfer_key, evidence.available_cents, evidence.transfer_total_cents
        INTO transfer_identity, authorized_cents, transfer_total_cents
        FROM matter_invoice_credit_transfer(transfer, NEW.project_id, NEW.currency) evidence;
        IF NOT FOUND THEN
            RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
                MESSAGE = 'Select a cleared and unallocated trust transfer on this matter';
        END IF;

        -- Multiple journal references to one bank transfer share a reservation.
        PERFORM pg_advisory_xact_lock(hashtextextended(transfer_identity, 0));
        SELECT coalesce(sum(c.amount_cents), 0),
               coalesce(sum(c.amount_cents) FILTER (WHERE i.project_id = NEW.project_id), 0)
        INTO used_from_receipt, available_for_matter
        FROM matter_invoice_credit c
        JOIN matter_invoice i ON i.id = c.invoice_id
        WHERE c.transfer_key = transfer_identity;
        IF cents > least(authorized_cents - available_for_matter,
                         transfer_total_cents - used_from_receipt) THEN
            RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
                MESSAGE = 'The credit exceeds the available trust transfer balance';
        END IF;

        INSERT INTO matter_invoice_credit (invoice_id, transfer_entry_id, transfer_key, amount_cents)
        VALUES (NEW.id, transfer, transfer_identity, cents);
        RETURN NEW;
    END IF;

    -- Serialize allocations from payments on the same original invoice.
    SELECT p.id, p.amount_cents AS paid, i.id AS original, i.amount_cents AS billed
    INTO receipt
    FROM matter_invoice_payment p
    JOIN matter_invoice i ON i.id = p.invoice_id
    WHERE p.id = (credit->>'payment_id')::uuid
      AND i.project_id = NEW.project_id AND i.currency = NEW.currency
      AND i.status IN ('sent', 'paid', 'uncollectible')
    FOR UPDATE OF i;
    IF NOT FOUND THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'Select a payment on this matter in the invoice currency';
    END IF;

    SELECT coalesce(sum(c.amount_cents), 0),
           coalesce(sum(c.amount_cents) FILTER (WHERE c.payment_id = receipt.id), 0)
    INTO available_for_matter, used_from_receipt
    FROM matter_invoice_credit c
    JOIN matter_invoice_payment p ON p.id = c.payment_id
    WHERE p.invoice_id = receipt.original;

    SELECT coalesce(sum(p.amount_cents), 0) - receipt.billed - available_for_matter
    INTO available_for_matter
    FROM matter_invoice_payment p
    WHERE p.invoice_id = receipt.original;

    IF cents > least(available_for_matter, receipt.paid - used_from_receipt) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'The credit exceeds the unapplied amount on this payment';
    END IF;

    INSERT INTO matter_invoice_credit (invoice_id, payment_id, amount_cents)
    VALUES (NEW.id, receipt.id, cents);
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_credit_reservation
    AFTER INSERT ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION reserve_matter_invoice_credit();

-- Migration: 20261129121600_matter_invoice_replacement.sql
-- A reviewed replacement charges the original balance and retains the original receipts.
CREATE TABLE matter_invoice_replacement (
    original_invoice_id UUID PRIMARY KEY REFERENCES matter_invoice(id),
    replacement_invoice_id UUID NOT NULL UNIQUE REFERENCES matter_invoice(id),
    carried_cents BIGINT NOT NULL CHECK (carried_cents >= 0),
    approved_by UUID REFERENCES person(id),
    approved_at TIMESTAMPTZ,
    CHECK (original_invoice_id <> replacement_invoice_id),
    CHECK ((approved_by IS NULL) = (approved_at IS NULL))
);

CREATE FUNCTION reserve_matter_invoice_replacement() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    original matter_invoice%ROWTYPE;
    paid NUMERIC;
BEGIN
    IF NEW.composition->>'replaces_invoice_id' IS NULL THEN
        RETURN NEW;
    END IF;

    SELECT * INTO original FROM matter_invoice
    WHERE id = (NEW.composition->>'replaces_invoice_id')::uuid
      AND project_id = NEW.project_id AND currency = NEW.currency
      AND status IN ('sent', 'paid', 'void', 'uncollectible')
    FOR UPDATE;
    IF NOT FOUND OR NEW.source <> 'stripe' OR NEW.status <> 'pending' THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Select an issued invoice on the same matter in the same currency';
    END IF;

    SELECT coalesce(sum(p.amount_cents), 0) INTO paid
    FROM matter_invoice_payment p WHERE p.invoice_id = original.id;
    IF (original.status = 'paid' AND paid < original.amount_cents) OR
       NEW.amount_cents <> greatest(original.amount_cents - paid, 0) OR
       (NEW.composition->>'carried_cents')::bigint IS DISTINCT FROM least(paid, original.amount_cents) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Replacement must carry all money already applied and preserve the outstanding balance';
    END IF;

    INSERT INTO matter_invoice_replacement (original_invoice_id, replacement_invoice_id, carried_cents)
    VALUES (original.id, NEW.id, least(paid, original.amount_cents));
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_reservation
    AFTER INSERT ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION reserve_matter_invoice_replacement();

CREATE FUNCTION protect_replaced_invoice_payment() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    -- Serialize payment admission and replacement approval on the original invoice.
    PERFORM FROM matter_invoice WHERE id = NEW.invoice_id FOR UPDATE;
    IF EXISTS (SELECT FROM matter_invoice_replacement
               WHERE original_invoice_id = NEW.invoice_id AND approved_at IS NOT NULL)
       AND NOT EXISTS (
           SELECT FROM matter_invoice_payment
           WHERE invoice_id = NEW.invoice_id AND source = NEW.source
             AND external_id = NEW.external_id AND amount_cents = NEW.amount_cents
       ) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Record further payment on the replacement invoice';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_payment
    BEFORE INSERT ON matter_invoice_payment
    FOR EACH ROW EXECUTE FUNCTION protect_replaced_invoice_payment();

CREATE FUNCTION approve_matter_invoice_replacement(
    project UUID, replacement UUID, actor UUID, inactive_confirmed BOOLEAN
) RETURNS BOOLEAN LANGUAGE plpgsql AS $$
DECLARE
    change matter_invoice_replacement%ROWTYPE;
    original matter_invoice%ROWTYPE;
    draft matter_invoice%ROWTYPE;
    paid NUMERIC;
BEGIN
    SELECT r.* INTO change FROM matter_invoice_replacement r
    JOIN matter_invoice i ON i.id = r.replacement_invoice_id
    WHERE i.id = replacement AND i.project_id = project
    FOR UPDATE OF r;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF change.approved_at IS NOT NULL THEN
        RETURN true;
    END IF;

    SELECT * INTO original FROM matter_invoice WHERE id = change.original_invoice_id FOR UPDATE;
    SELECT * INTO draft FROM matter_invoice WHERE id = replacement FOR UPDATE;
    SELECT coalesce(sum(p.amount_cents), 0) INTO paid
    FROM matter_invoice_payment p WHERE p.invoice_id = original.id;
    IF inactive_confirmed IS DISTINCT FROM true OR draft.status <> 'draft' OR
       original.project_id <> project OR
       (original.source = 'stripe' AND original.status NOT IN ('void', 'paid')) OR
       (original.status = 'paid' AND paid < original.amount_cents) OR
       change.carried_cents <> least(paid, original.amount_cents) OR
       draft.amount_cents <> greatest(original.amount_cents - paid, 0) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Confirm the original no longer collects payment and review its current balance';
    END IF;

    PERFORM set_config('navigator.time_entry_actor', actor::text, true),
            set_config('navigator.time_entry_event_kind', 'invoiced', true),
            set_config('navigator.project_cost_actor', actor::text, true),
            set_config('navigator.project_cost_event_kind', 'invoice_linked', true),
            set_config('navigator.project_cost_event_detail', 'Invoice replacement', true);
    UPDATE time_entry SET matter_invoice_id = replacement, updated_at = now()
    WHERE project_id = project AND matter_invoice_id = original.id;
    UPDATE project_costs SET matter_invoice_id = replacement, updated_at = now()
    WHERE project_id = project AND matter_invoice_id = original.id;
    UPDATE matter_invoice SET status = 'void', status_reason = 'Replaced with reviewed Stripe invoice',
           client_visible = false, updated_at = now()
    WHERE id = original.id;
    UPDATE matter_invoice_replacement SET approved_by = actor, approved_at = now()
    WHERE original_invoice_id = original.id;

    RETURN true;
END
$$;

CREATE FUNCTION require_matter_invoice_replacement_approval() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IN ('sent', 'paid') AND EXISTS (
        SELECT FROM matter_invoice_replacement
        WHERE replacement_invoice_id = NEW.id AND approved_at IS NULL
    ) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Approve the replacement before collecting payment';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_approval
    BEFORE UPDATE OF status ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION require_matter_invoice_replacement_approval();

-- An approved replacement inherits the fund allocation on every earlier invoice.
CREATE FUNCTION matter_invoice_credit_send_error(invoice UUID, project UUID)
RETURNS TEXT LANGUAGE sql STABLE AS $$
    WITH RECURSIVE lineage AS (
        SELECT m.id, m.project_id, m.currency, m.composition
        FROM matter_invoice m WHERE m.id = invoice AND m.project_id = project
        UNION ALL
        SELECT original.id, original.project_id, original.currency, original.composition
        FROM lineage next
        JOIN matter_invoice_replacement r
          ON r.replacement_invoice_id = next.id AND r.approved_at IS NOT NULL
        JOIN matter_invoice original ON original.id = r.original_invoice_id
    )
    SELECT CASE
        WHEN EXISTS (
            SELECT FROM lineage current_invoice
            WHERE current_invoice.id = invoice
              AND NOT EXISTS (SELECT FROM matter_invoice_credit c WHERE c.invoice_id = invoice)
              AND EXISTS (
                  SELECT FROM jsonb_array_elements(current_invoice.composition->'line_items') line
                  WHERE line->>'description' LIKE 'Credit for prior payment — %'
                    AND (line->>'unit_amount_cents')::bigint < 0
              )
        ) THEN 'unsupported_legacy_credit'
        WHEN EXISTS (
            SELECT FROM lineage i
            JOIN matter_invoice_credit c ON c.invoice_id = i.id
            LEFT JOIN LATERAL matter_invoice_credit_transfer(c.transfer_entry_id, i.project_id, i.currency)
                evidence ON evidence.transfer_key = c.transfer_key
            CROSS JOIN LATERAL (
                SELECT coalesce(sum(used.amount_cents), 0) AS total,
                       coalesce(sum(used.amount_cents) FILTER (WHERE other.project_id = i.project_id), 0) AS on_matter
                FROM matter_invoice_credit used
                JOIN matter_invoice other ON other.id = used.invoice_id
                WHERE used.transfer_key = c.transfer_key
            ) reserved
            WHERE c.transfer_entry_id IS NOT NULL AND (evidence.available_cents IS NULL
                OR reserved.on_matter > evidence.available_cents OR reserved.total > evidence.transfer_total_cents)
        ) THEN 'uncleared_trust_transfer'
    END;
$$;

-- Migration: 20261129121700_mcp_authorization_code.sql
CREATE TABLE IF NOT EXISTS mcp_authorization_code (
    code_hash TEXT PRIMARY KEY,
    project_id UUID REFERENCES project(id) ON DELETE CASCADE,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    resource TEXT NOT NULL,
    challenge TEXT NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL
);

ALTER TABLE person ADD COLUMN mcp_access BOOLEAN;

-- Migration: 20261129121800_mcp_consent_session.sql
ALTER TABLE mcp_authorization_code ADD COLUMN authenticated_at_micros BIGINT;

-- Migration: 20261129121900_project_firm_brand.sql
-- Existing historical rows retain their recorded ownership until reviewed.
ALTER TABLE project ADD CONSTRAINT project_firm_brand_fk FOREIGN KEY (firm_id, brand) REFERENCES firm_brand(firm_id, brand_key) NOT VALID;

-- Migration: 20261129122000_person_originating_firm.sql
-- A contact can be created before its first Project. Record the creating Firm
-- without granting the contact membership or retroactively attributing older rows.
ALTER TABLE person ADD COLUMN originating_firm_id UUID REFERENCES firm(id) ON DELETE SET NULL;
CREATE INDEX person_originating_firm ON person(originating_firm_id) WHERE originating_firm_id IS NOT NULL;

CREATE OR REPLACE VIEW firm_visible_person AS
SELECT firm_id, person_id FROM person_firm_role
UNION
SELECT p.firm_id, r.person_id FROM person_project_role r
JOIN project p ON p.id = r.project_id WHERE p.firm_id IS NOT NULL
UNION
SELECT originating_firm_id, id FROM person WHERE originating_firm_id IS NOT NULL;

-- Migration: 20261129195000_deadline_completed_at.sql
-- Existing completed rows have no verified completion instant.
ALTER TABLE project_deadlines ADD COLUMN completed_at TIMESTAMPTZ;

CREATE FUNCTION record_deadline_completion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status <> 'complete' THEN
        NEW.completed_at := NULL;
    ELSIF TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM NEW.status THEN
        NEW.completed_at := statement_timestamp();
    ELSE
        NEW.completed_at := OLD.completed_at;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER record_deadline_completion
BEFORE INSERT OR UPDATE OF status ON project_deadlines
FOR EACH ROW EXECUTE FUNCTION record_deadline_completion();

-- Migration: 20261129230000_calendar_provider.sql
-- A Firm may select Google Calendar independently of its office suite.
-- A null selection preserves the suite policy for previously saved settings.
ALTER TABLE firm_calendar_settings ADD COLUMN calendar_provider TEXT CHECK (calendar_provider IN ('google'));

-- Migration: 20261130090000_firm_rules_repository.sql
ALTER TABLE firm ADD COLUMN rules_repository TEXT CHECK (rules_repository ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND rules_repository <> 'library');

-- Migration: 20261130223000_project_task_crud.sql
ALTER TABLE project_task ADD COLUMN deleted_at TIMESTAMPTZ;

ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_event_kind_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_event_kind_check CHECK (event_kind IN ('created', 'assignee_changed', 'state_changed', 'details_changed', 'deleted'));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

-- Migration: 20261201110000_credential_status.sql
ALTER TABLE credential ADD COLUMN status TEXT NOT NULL DEFAULT 'unknown' CHECK (status IN ('active', 'inactive', 'unknown'));
ALTER TABLE credential ADD COLUMN license_url TEXT;

-- Migration: 20261201200000_matter_workspace.sql
-- A Matter Workspace's transcript: the client's questions about one Project,
-- the model's answers, and the read-only document tools it called. Every row
-- belongs to one Project; the Project's participants read it, nobody else.
CREATE TABLE matter_workspace_turn (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    person_id UUID NOT NULL REFERENCES person (id),
    kind TEXT NOT NULL CHECK (kind IN ('prompt', 'reply', 'tool_call', 'tool_result')),
    content TEXT NOT NULL,
    tool_name TEXT,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX matter_workspace_turn_project ON matter_workspace_turn (project_id, id);

-- One completion's model usage, at the rates the provider charged for it.
-- The month's pass-through cost is priced from the summed usage, so whole-cent
-- rounding happens once per statement rather than once per answer.
CREATE TABLE matter_workspace_usage (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    person_id UUID NOT NULL REFERENCES person (id),
    period TEXT NOT NULL CHECK (period ~ '^[0-9]{4}-(0[1-9]|1[0-2])$'),
    model TEXT NOT NULL,
    input_tokens BIGINT NOT NULL CHECK (input_tokens >= 0),
    output_tokens BIGINT NOT NULL CHECK (output_tokens >= 0),
    input_rate_cents_per_mtok BIGINT NOT NULL CHECK (input_rate_cents_per_mtok >= 0),
    output_rate_cents_per_mtok BIGINT NOT NULL CHECK (output_rate_cents_per_mtok >= 0),
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX matter_workspace_usage_period ON matter_workspace_usage (project_id, period);

-- Migration: 20261202010000_time_entry_activity.sql
-- The kind of work (Research, Drafting, a lawyer's own word), kept apart from the description the client sees.
-- Optional: entries recorded before this column, and time Navigator proposes, carry none.
ALTER TABLE time_entry ADD COLUMN activity TEXT CHECK (activity IS NULL OR length(btrim(activity)) BETWEEN 1 AND 40);
ALTER TABLE time_entry_proposal ADD COLUMN activity TEXT CHECK (activity IS NULL OR length(btrim(activity)) BETWEEN 1 AND 40);

-- Migration: 20261202010100_project_billing_cycle.sql
-- Each matter's billing cycle: monthly or every two weeks, counted from the day its engagement starts.
-- A matter with no row bills monthly from the 1st.
CREATE TABLE project_billing_cycle (
    project_id UUID PRIMARY KEY REFERENCES project(id),
    cadence TEXT NOT NULL CHECK (cadence IN ('monthly', 'biweekly')),
    starts_on DATE NOT NULL,
    updated_by UUID NOT NULL REFERENCES person(id),
    updated_at TIMESTAMPTZ NOT NULL
);

-- Migration: 20261202030500_attach_matter_invoice_document.sql
ALTER TABLE matter_invoice ADD COLUMN invoice_document_id UUID UNIQUE REFERENCES asset(id) ON DELETE SET NULL;
ALTER TABLE matter_invoice ADD COLUMN invoice_number TEXT CHECK (invoice_number IS NULL OR length(btrim(invoice_number)) BETWEEN 1 AND 200);
ALTER TABLE matter_invoice ADD CONSTRAINT matter_invoice_document_kind CHECK (invoice_document_id IS NULL OR (source <> 'stripe' AND invoice_number IS NOT NULL AND invoice_document_id IS DISTINCT FROM receipt_document_id));

-- Migration: 20261202033000_firm_slack_notifications.sql
ALTER TABLE firm ADD COLUMN slack_project_updates BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE firm ADD COLUMN slack_notation_reset BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE firm ADD COLUMN slack_profit_digest BOOLEAN NOT NULL DEFAULT false;

-- Migration: 20261202033100_person_birth_details.sql
CREATE TABLE person_birth_details (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    birth_date DATE NOT NULL CHECK (birth_date BETWEEN DATE '1900-01-01' AND DATE '2049-12-31'),
    birth_time TIME NOT NULL,
    city TEXT NOT NULL CHECK (char_length(city) BETWEEN 1 AND 128),
    country TEXT NOT NULL CHECK (char_length(country) BETWEEN 1 AND 128)
);

-- Migration: 20261203010000_time_entry_edited.sql
-- A lawyer reviews their time before it is invoiced and corrects it: fewer hours on a task than was reasonable to
-- bill, a wrong date, a clearer description (Waleed, 2026-12-02). `edited` journals that change like every other,
-- with the entry's whole before and after state, and the database itself keeps it narrow:
--   * only an unbilled entry; one drawn into a billing batch, invoiced or written off stays as it is;
--   * only the date, minutes, description, activity and billable flag; never the matter, the attorney, the source,
--     the stage or the status;
--   * the rate stays the one the entry was saved at, except that an entry turned billable takes a rate then;
--   * an edit must change something.
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited'));

CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    actor_id UUID;
    event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF event_kind_value = 'stage_changed' AND OLD.stage IS NOT DISTINCT FROM NEW.stage THEN
        RAISE EXCEPTION 'A stage_changed audit event requires a stage change';
    END IF;
    IF event_kind_value = 'edited' THEN
        IF OLD.billing_status <> 'unbilled' OR NEW.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be edited';
        END IF;
        IF NEW.project_id IS DISTINCT FROM OLD.project_id
            OR NEW.attorney_id IS DISTINCT FROM OLD.attorney_id
            OR NEW.source IS DISTINCT FROM OLD.source
            OR NEW.stage IS DISTINCT FROM OLD.stage
            OR NEW.matter_invoice_id IS DISTINCT FROM OLD.matter_invoice_id
            OR NEW.written_off_reason IS DISTINCT FROM OLD.written_off_reason
            OR NEW.inserted_at IS DISTINCT FROM OLD.inserted_at
        THEN
            RAISE EXCEPTION 'An edit changes only the date, minutes, description, activity and billable flag';
        END IF;
        IF NEW.rate_cents_per_hour IS DISTINCT FROM OLD.rate_cents_per_hour
            AND NOT (NEW.billable AND NOT OLD.billable)
        THEN
            RAISE EXCEPTION 'An edited entry keeps the rate it was saved at';
        END IF;
        IF NEW.performed_on IS NOT DISTINCT FROM OLD.performed_on
            AND NEW.minutes IS NOT DISTINCT FROM OLD.minutes
            AND NEW.description IS NOT DISTINCT FROM OLD.description
            AND NEW.activity IS NOT DISTINCT FROM OLD.activity
            AND NEW.billable IS NOT DISTINCT FROM OLD.billable
        THEN
            RAISE EXCEPTION 'An edited audit event requires a change';
        END IF;
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

-- Migration: 20261203020000_participant_removal_keeps_history.sql
-- A person who leaves a matter keeps their history on it (Waleed, 2026-12-02). Until now four tables pinned their rows
-- to the person's participation on the matter with a composite foreign key, so anyone who had logged time, proposed
-- time, annotated work or been given a task could never be taken off the matter: the delete was refused. A former
-- employee stayed on every matter they had worked.
--
-- The rule those keys enforced holds where it matters, when the row is written: a time entry, proposal, annotation or
-- task assignment still names a person on the matter at that moment, checked by a trigger. Afterwards the person may
-- leave the matter; the row keeps naming them, now through a plain foreign key to `person`. Open tasks are unassigned
-- by the removal itself (store::participation::remove_participant), with an audit event.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_project_id_attorney_id_fkey;
ALTER TABLE time_entry_proposal DROP CONSTRAINT time_entry_proposal_project_id_timekeeper_id_fkey;
ALTER TABLE billing_annotation DROP CONSTRAINT billing_annotation_project_id_attorney_id_fkey;
ALTER TABLE project_task DROP CONSTRAINT project_task_project_id_assignee_id_fkey;

ALTER TABLE time_entry ADD CONSTRAINT time_entry_attorney_id_fkey FOREIGN KEY (attorney_id) REFERENCES person(id);
ALTER TABLE time_entry_proposal ADD CONSTRAINT time_entry_proposal_timekeeper_id_fkey FOREIGN KEY (timekeeper_id) REFERENCES person(id);
ALTER TABLE project_task ADD CONSTRAINT project_task_assignee_id_fkey FOREIGN KEY (assignee_id) REFERENCES person(id);

-- TG_ARGV[0] names the person column. An update re-checks only when the matter or that person changes, so billing,
-- review and state changes on a departed person's rows still go through.
CREATE FUNCTION require_matter_participant() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    person_value UUID := (to_jsonb(NEW) ->> TG_ARGV[0])::UUID;
BEGIN
    IF person_value IS NULL THEN
        RETURN NEW;
    END IF;
    IF TG_OP = 'UPDATE'
        AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
        AND person_value IS NOT DISTINCT FROM (to_jsonb(OLD) ->> TG_ARGV[0])::UUID
    THEN
        RETURN NEW;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM person_project_role WHERE project_id = NEW.project_id AND person_id = person_value
    ) THEN
        RAISE EXCEPTION 'The person must be on the matter' USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_requires_participant BEFORE INSERT OR UPDATE ON time_entry
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('attorney_id');
CREATE TRIGGER time_entry_proposal_requires_participant BEFORE INSERT OR UPDATE ON time_entry_proposal
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('timekeeper_id');
CREATE TRIGGER billing_annotation_requires_participant BEFORE INSERT OR UPDATE ON billing_annotation
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('attorney_id');
CREATE TRIGGER project_task_requires_participant BEFORE INSERT OR UPDATE ON project_task
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('assignee_id');

-- Migration: 20261203030000_person_deactivation.sql
-- A firm deactivates a person who has left it, such as a former employee (Waleed, 2026-12-02). The record and all of
-- its history stay: time, documents, tasks, events and audit rows keep naming the person. Deactivation only stops the
-- person from acting or being chosen: they cannot sign in, every session they hold ends at once, and the people lists
-- and person pickers leave them out. It can be undone; each deactivation and reactivation is journaled.
ALTER TABLE person ADD COLUMN deactivated_at TIMESTAMPTZ;
ALTER TABLE person ADD COLUMN deactivated_by UUID REFERENCES person(id);
ALTER TABLE person ADD CONSTRAINT person_deactivation_pair CHECK ((deactivated_at IS NULL) = (deactivated_by IS NULL));

-- Deactivating ends the person's sessions the same way a role or admission change does.
CREATE TRIGGER revoke_deactivated_person_sessions
BEFORE UPDATE OF deactivated_at ON person
FOR EACH ROW WHEN (OLD.deactivated_at IS DISTINCT FROM NEW.deactivated_at)
EXECUTE FUNCTION revoke_changed_person_sessions();

CREATE TABLE person_deactivation_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    event_kind TEXT NOT NULL CHECK (event_kind IN ('deactivated', 'reactivated')),
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX person_deactivation_events_person ON person_deactivation_events (person_id, occurred_at);

-- Migration: 20261203040000_project_pinned_tabs.sql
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

-- Migration: 20261203050000_project_stars.sql
-- The Matters page's Starred view (prototype, Waleed's redesign). A star is one person's bookmark on a matter: it is
-- theirs alone, and starring or unstarring changes nothing for anyone else.
CREATE TABLE project_stars (
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    starred_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (person_id, project_id)
);

-- Migration: 20261203060000_matter_contacts.sql
-- A matter's Contacts tab (prototype, Waleed's redesign; decided 2026-12-03): everyone tied to the matter, grouped by
-- side. The reasons below admit the people a matter needs to reach besides its parties: opposing counsel, the court
-- and its clerk, experts and witnesses, the client's family, a fiduciary, and anyone else. A reference still grants
-- nothing: no participation, no lens, no portal.
ALTER TABLE project_reference DROP CONSTRAINT project_reference_reason;
ALTER TABLE project_reference ADD CONSTRAINT project_reference_reason CHECK (reason IN ('counterparty_officer', 'registered_agent', 'signatory', 'adverse_party', 'counterparty_entity', 'government_official', 'opposing_counsel', 'court', 'court_clerk', 'expert', 'witness', 'family', 'fiduciary', 'other_contact'));

-- How a person prefers to be reached: by phone, by text or by email. One row per person; no row means no preference
-- is recorded.
CREATE TABLE person_contact_preference (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    method TEXT NOT NULL CHECK (method IN ('phone', 'text', 'email')),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Migration: 20261203080000_expand_plan_matter_types.sql
ALTER TABLE plan_fee_schedule DROP CONSTRAINT plan_fee_schedule_matter_type_check;
ALTER TABLE plan_fee_schedule ADD CONSTRAINT plan_fee_schedule_matter_type_check CHECK (matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance', 'contested_divorce', 'custody', 'probate', 'post_divorce', 'adoption', 'conservatorship', 'school_proceedings'));
ALTER TABLE project DROP CONSTRAINT project_plan_matter_type_check;
ALTER TABLE project ADD CONSTRAINT project_plan_matter_type_check CHECK (plan_matter_type IN ('document_review', 'letter', 'uncontested_divorce', 'court_appearance', 'contested_divorce', 'custody', 'probate', 'post_divorce', 'adoption', 'conservatorship', 'school_proceedings'));

-- Migration: 20261203142900_communication_gmail_reference.sql
ALTER TABLE communication ADD COLUMN gmail_source_ref TEXT;
CREATE UNIQUE INDEX communication_project_gmail_source_ref
    ON communication (project_id, gmail_source_ref) WHERE gmail_source_ref IS NOT NULL;

-- Migration: 20261203143000_communication_retirement.sql
ALTER TABLE communication ADD COLUMN retired_at TIMESTAMPTZ;
ALTER TABLE communication ADD COLUMN retired_by UUID REFERENCES person(id);
ALTER TABLE communication ADD COLUMN retirement_reason TEXT;
ALTER TABLE communication ADD CONSTRAINT communication_retirement_complete CHECK ((retired_at IS NULL AND retired_by IS NULL AND retirement_reason IS NULL) OR (retired_at IS NOT NULL AND retired_by IS NOT NULL AND retirement_reason IS NOT NULL));

-- Migration: 20261203213000_create_conflict_check.sql
CREATE TABLE conflict_check (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    checked_at TIMESTAMPTZ NOT NULL,
    query JSONB NOT NULL,
    report JSONB NOT NULL
);

CREATE INDEX conflict_check_firm ON conflict_check (firm_id, checked_at DESC);

-- Migration: 20261203213100_create_plan_first_contact.sql
CREATE TABLE plan_first_contact (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    assignment_id UUID NOT NULL UNIQUE REFERENCES plan_intake(id),
    message_id UUID NOT NULL UNIQUE REFERENCES message(id),
    conflict_check_id UUID NOT NULL REFERENCES conflict_check(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    reply_template_version INTEGER NOT NULL CHECK (reply_template_version > 0),
    reply_body TEXT NOT NULL,
    gmail_draft_id TEXT,
    draft_attempt UUID,
    draft_attempted_at TIMESTAMPTZ,
    accepted_at TIMESTAMPTZ,
    follow_up_at TIMESTAMPTZ,
    calendar_event_id TEXT,
    calendar_event_at TIMESTAMPTZ,
    CHECK ((accepted_at IS NULL) = (gmail_draft_id IS NULL)),
    CHECK ((follow_up_at IS NULL) = (accepted_at IS NULL)),
    CHECK ((calendar_event_id IS NULL) = (calendar_event_at IS NULL))
);

CREATE INDEX plan_first_contact_follow_up
    ON plan_first_contact (actor_person_id, follow_up_at)
    WHERE calendar_event_id IS NULL;

-- Migration: 20261204163300_docket_entry_number_pending.sql
ALTER TABLE case_docket_entry ALTER COLUMN entry_number DROP NOT NULL;

-- Migration: 20261204170000_social_publication_attempt_time.sql
ALTER TABLE social_publication ADD COLUMN last_attempt_at TIMESTAMPTZ;

-- Migration: 20261204170500_post_provider_captions.sql
ALTER TABLE post ADD COLUMN tiktok_caption TEXT;
ALTER TABLE post ADD COLUMN linkedin_caption TEXT;
ALTER TABLE post ADD COLUMN x_caption TEXT;

-- Migration: 20261204171000_brand_social_publication_defaults.sql
ALTER TABLE brand ADD COLUMN publication_default_time TIME;
ALTER TABLE brand ADD COLUMN publication_default_zone TEXT;
ALTER TABLE brand ADD CONSTRAINT brand_publication_defaults_pair CHECK ((publication_default_time IS NULL) = (publication_default_zone IS NULL));

-- Migration: 20261204235900_deadline_task_disposition.sql
ALTER TABLE project_deadlines ADD COLUMN task_disposition JSONB;
ALTER TABLE project_deadlines ADD CONSTRAINT deadline_task_disposition_cancelled CHECK (task_disposition IS NULL OR (status = 'cancelled' AND jsonb_typeof(task_disposition) = 'object'));

-- Migration: 20261204235930_firm_hearing_policy.sql
ALTER TABLE firm_calendar_settings ADD COLUMN hearing_policy JSONB NOT NULL DEFAULT '{"remote_buffer_minutes":30,"in_person_buffer_minutes":60,"daily_cap":3}';
ALTER TABLE firm_calendar_settings ADD CONSTRAINT firm_calendar_hearing_policy_object CHECK (jsonb_typeof(hearing_policy) = 'object');

-- Migration: 20261205082000_create_legal_plan_claim_form.sql
-- Firm-private, immutable blank and mapping versions. An older version remains readable by ID.
CREATE TABLE legal_plan_claim_form (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    legal_plan_id UUID NOT NULL REFERENCES legal_plan(id) ON DELETE CASCADE,
    provider_version TEXT NOT NULL CHECK (length(provider_version) BETWEEN 1 AND 120),
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    blank_pdf BYTEA NOT NULL CHECK (octet_length(blank_pdf) BETWEEN 1 AND 1048576),
    field_mapping JSONB NOT NULL CHECK (jsonb_typeof(field_mapping) = 'array'),
    active BOOLEAN NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (legal_plan_id, provider_version)
);

CREATE UNIQUE INDEX legal_plan_claim_form_active ON legal_plan_claim_form (legal_plan_id) WHERE active;

-- Migration: 20261205083000_firm_mail_provider.sql
ALTER TABLE firm ADD COLUMN mail_provider TEXT NOT NULL DEFAULT 'gmail';
ALTER TABLE firm ADD COLUMN outlook_tenant_id UUID;
ALTER TABLE firm ADD COLUMN outlook_client_id UUID;

ALTER TABLE firm ADD CONSTRAINT firm_mail_provider_configuration CHECK ((mail_provider = 'gmail' AND outlook_tenant_id IS NULL AND outlook_client_id IS NULL) OR (mail_provider = 'outlook' AND outlook_tenant_id IS NOT NULL AND outlook_client_id IS NOT NULL));

-- Migration: 20261205084000_create_assistant_chat.sql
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

-- Migration: 20261206010000_project_calendar_invitations.sql
ALTER TABLE project ADD COLUMN calendar_invite_participants BOOLEAN NOT NULL DEFAULT false;

CREATE TABLE project_calendar_guest_override (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    person_ids UUID[] NOT NULL,
    PRIMARY KEY (project_id, calendar_id, event_id)
);

-- Migration: 20261206020000_matter_workspace_usage_micros.sql
-- Matter Workspace usage is priced in integer USD micros per million tokens
-- from the gateway's dated rate table, so sub-cent list prices are exact.
-- Each row also carries the cache-write and cache-read tokens Vertex reports
-- and the completion's cost, rounded up once to the whole micro. Rows written
-- in cents per million tokens convert exactly (one cent is 10,000 micros).
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_5m_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_5m_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_1h_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_1h_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_read_tokens BIGINT NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN input_rate_micros_per_mtok BIGINT CHECK (input_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN output_rate_micros_per_mtok BIGINT CHECK (output_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_5m_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_5m_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_write_1h_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_write_1h_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cache_read_rate_micros_per_mtok BIGINT NOT NULL DEFAULT 0 CHECK (cache_read_rate_micros_per_mtok >= 0);
ALTER TABLE matter_workspace_usage ADD COLUMN cost_micros BIGINT CHECK (cost_micros >= 0);

DO $$
BEGIN
    UPDATE matter_workspace_usage
    SET input_rate_micros_per_mtok = input_rate_cents_per_mtok * 10000,
        output_rate_micros_per_mtok = output_rate_cents_per_mtok * 10000,
        cost_micros = ceil((input_tokens::NUMERIC * input_rate_cents_per_mtok
                            + output_tokens::NUMERIC * output_rate_cents_per_mtok) / 100)::BIGINT;
END $$;

ALTER TABLE matter_workspace_usage ALTER COLUMN input_rate_micros_per_mtok SET NOT NULL;
ALTER TABLE matter_workspace_usage ALTER COLUMN output_rate_micros_per_mtok SET NOT NULL;
ALTER TABLE matter_workspace_usage ALTER COLUMN cost_micros SET NOT NULL;
ALTER TABLE matter_workspace_usage DROP COLUMN input_rate_cents_per_mtok;
ALTER TABLE matter_workspace_usage DROP COLUMN output_rate_cents_per_mtok;

-- Migration: 20261206020100_workspace_credit.sql
-- Workspace Credit: a Project's prepaid balance for Matter Workspace usage, in
-- integer USD micros. Movements are append-only; the balance is their sum.
-- A top-up, debit, or refund also moves client money in trust (store::trust);
-- a reservation and its release only hold available balance and never do.
CREATE TABLE workspace_credit_movement (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    kind TEXT NOT NULL CHECK (kind IN ('top_up', 'reservation', 'release', 'debit', 'refund', 'adjustment')),
    amount_micros BIGINT NOT NULL CHECK (amount_micros >= 0 OR kind = 'adjustment'),
    idempotency_key TEXT NOT NULL,
    reservation_id UUID REFERENCES workspace_credit_movement (id),
    expires_at TIMESTAMPTZ,
    trust_cents BIGINT NOT NULL DEFAULT 0,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (project_id, kind, idempotency_key),
    CHECK ((kind = 'reservation') = (expires_at IS NOT NULL))
);
CREATE INDEX workspace_credit_movement_project ON workspace_credit_movement (project_id, id);
CREATE UNIQUE INDEX workspace_credit_movement_settles_once ON workspace_credit_movement (reservation_id) WHERE reservation_id IS NOT NULL;

-- Migration: 20261206020200_credit_top_up.sql
-- A Credit Top-Up is a one-time Purchase that adds Workspace Credit to one
-- Project. It is paid through hosted Checkout on the Stripe account of the
-- matter state's trust route, so the top-up reaches trust in full. The client
-- also pays Stripe's processing fee at cost as a separate line, recorded here
-- beside the fee Stripe actually charged once payment is verified.
ALTER TABLE purchase ADD COLUMN project_id UUID REFERENCES project (id);
ALTER TABLE purchase ADD COLUMN processing_fee_cents BIGINT CHECK (processing_fee_cents >= 0);
ALTER TABLE purchase ADD COLUMN stripe_fee_cents BIGINT CHECK (stripe_fee_cents >= 0);
ALTER TABLE purchase ADD CONSTRAINT purchase_credit_top_up CHECK ((project_id IS NULL AND processing_fee_cents IS NULL AND stripe_fee_cents IS NULL) OR (project_id IS NOT NULL AND processing_fee_cents IS NOT NULL AND cadence = 'once' AND amount_cents >= 1000 AND stripe_account_id IS NOT NULL AND stripe_invoice_id IS NULL));
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_admission;
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_admission CHECK ((stripe_account_id IS NULL AND stripe_firm_id IS NULL AND stripe_invoice_id IS NULL) OR (stripe_account_id IS NOT NULL AND stripe_firm_id IS NOT NULL AND external_invoice_id IS NULL AND ((cadence = 'once' AND renewal_terms IS NULL AND (stripe_checkout_session_id IS NULL OR project_id IS NOT NULL)) OR (cadence <> 'once' AND renewal_terms IS NOT NULL AND btrim(renewal_terms) <> '' AND renewal_consented_at IS NOT NULL AND stripe_invoice_id IS NULL))));
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_activation;
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_activation CHECK (stripe_account_id IS NULL OR state <> 'active' OR (cadence = 'once' AND (stripe_invoice_id IS NOT NULL OR (project_id IS NOT NULL AND stripe_checkout_session_id IS NOT NULL AND stripe_fee_cents IS NOT NULL))) OR (cadence <> 'once' AND stripe_customer_id IS NOT NULL AND stripe_subscription_id IS NOT NULL AND stripe_period_end IS NOT NULL));

-- Migration: 20261206160000_claim_member_birth_date.sql
-- A claim member's date of birth belongs to the Firm holding the case.
CREATE TABLE claim_member_birth_date (
    firm_id UUID NOT NULL REFERENCES firm(id),
    person_id UUID NOT NULL REFERENCES person(id),
    ciphertext BYTEA NOT NULL,
    wrapped_key BYTEA NOT NULL,
    key_version TEXT NOT NULL,
    recorded_by UUID NOT NULL REFERENCES person(id),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (firm_id, person_id)
);

-- Migration: 20261206160100_restricted_legal_plan_claim_draft.sql
-- Claim drafts have a human download door and no generic Asset storage key.
CREATE TABLE restricted_legal_plan_claim_draft (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    request_id UUID NOT NULL,
    claim_id UUID NOT NULL REFERENCES legal_plan_claim(id),
    form_id UUID NOT NULL REFERENCES legal_plan_claim_form(id),
    project_id UUID NOT NULL REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    member_id UUID NOT NULL REFERENCES person(id),
    ciphertext BYTEA NOT NULL,
    wrapped_key BYTEA NOT NULL,
    key_version TEXT NOT NULL,
    missing_fields TEXT[] NOT NULL,
    recorded_by UUID NOT NULL REFERENCES person(id),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (claim_id, request_id)
);

-- Migration: 20261206161000_time_entry_deleted.sql
-- A lawyer deletes time they recorded by mistake, as long as it has not been billed (Waleed, 2026-12-05: lawyers keep
-- full control). The row stays, marked `deleted`, with a `deleted` audit event holding its whole before and after
-- state, so the history survives; every read leaves deleted entries out. The database keeps it narrow:
--   * only an unbilled entry; one drawn into a billing batch, invoiced or written off stays as it is;
--   * a delete changes the status and nothing else;
--   * a deleted entry is never changed again.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_billing_status_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'written_off', 'deleted'));
ALTER TABLE time_entry DROP CONSTRAINT time_entry_status_evidence;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_status_evidence CHECK ((billing_status IN ('unbilled', 'reserved', 'deleted') AND matter_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'invoiced' AND matter_invoice_id IS NOT NULL AND written_off_reason IS NULL) OR (billing_status = 'written_off' AND matter_invoice_id IS NULL AND written_off_reason IS NOT NULL));
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted'));

CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    actor_id UUID;
    event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted time entry is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a time entry deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
    END IF;
    IF event_kind_value = 'stage_changed' AND OLD.stage IS NOT DISTINCT FROM NEW.stage THEN
        RAISE EXCEPTION 'A stage_changed audit event requires a stage change';
    END IF;
    IF event_kind_value = 'edited' THEN
        IF OLD.billing_status <> 'unbilled' OR NEW.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be edited';
        END IF;
        IF NEW.project_id IS DISTINCT FROM OLD.project_id
            OR NEW.attorney_id IS DISTINCT FROM OLD.attorney_id
            OR NEW.source IS DISTINCT FROM OLD.source
            OR NEW.stage IS DISTINCT FROM OLD.stage
            OR NEW.matter_invoice_id IS DISTINCT FROM OLD.matter_invoice_id
            OR NEW.written_off_reason IS DISTINCT FROM OLD.written_off_reason
            OR NEW.inserted_at IS DISTINCT FROM OLD.inserted_at
        THEN
            RAISE EXCEPTION 'An edit changes only the date, minutes, description, activity and billable flag';
        END IF;
        IF NEW.rate_cents_per_hour IS DISTINCT FROM OLD.rate_cents_per_hour
            AND NOT (NEW.billable AND NOT OLD.billable)
        THEN
            RAISE EXCEPTION 'An edited entry keeps the rate it was saved at';
        END IF;
        IF NEW.performed_on IS NOT DISTINCT FROM OLD.performed_on
            AND NEW.minutes IS NOT DISTINCT FROM OLD.minutes
            AND NEW.description IS NOT DISTINCT FROM OLD.description
            AND NEW.activity IS NOT DISTINCT FROM OLD.activity
            AND NEW.billable IS NOT DISTINCT FROM OLD.billable
        THEN
            RAISE EXCEPTION 'An edited audit event requires a change';
        END IF;
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

-- Migration: 20261206162000_time_zero_no_charge.sql
-- A lawyer may record 0 hours of no-charge time, to note work on a matter without billing for it (Waleed, 2026-12-05).
-- Billable time still needs at least one minute; a pending proposal takes 0 too, and its approval decides whether it
-- bills.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_minutes_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_minutes_check CHECK (minutes BETWEEN 0 AND 1440 AND (minutes > 0 OR NOT billable));
ALTER TABLE time_entry_proposal DROP CONSTRAINT time_entry_proposal_minutes_check;
ALTER TABLE time_entry_proposal ADD CONSTRAINT time_entry_proposal_minutes_check CHECK (minutes BETWEEN 0 AND 1440);

-- Migration: 20261206163000_participation_role_label.sql
-- The firm names each person's role on a matter (Waleed, 2026-12-05): Paralegal, Legal assistant, Co-counsel, or any
-- other words it types. The label is display only; access still follows the person's tier and participation.
ALTER TABLE person_project_role ADD COLUMN role_label TEXT;
ALTER TABLE person_project_role ADD CONSTRAINT person_project_role_label_check CHECK (role_label IS NULL OR char_length(btrim(role_label)) BETWEEN 1 AND 60);

-- Migration: 20261206164000_deadline_history.sql
-- Every change to a deadline is kept, so its drawer can show its history and a deleted deadline keeps its record
-- (Waleed, 2026-12-05). A trigger records each insert and each change to what a lawyer sees: the title, the
-- description, the date, the status, the kind and the owner. The writer may name itself in the transaction setting
-- `navigator.actor` (a person id) and where the change came from in `navigator.change_source` ("google" for an edit
-- made in Google Calendar); both are optional.
CREATE TABLE project_deadline_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deadline_id UUID NOT NULL REFERENCES project_deadlines(id) ON DELETE CASCADE,
    actor_person_id UUID,
    source TEXT,
    before_state JSONB,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX project_deadline_events_deadline_time ON project_deadline_events (deadline_id, occurred_at, id);

CREATE FUNCTION record_deadline_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE after_value JSONB;
        before_value JSONB;
BEGIN
    after_value := jsonb_build_object('title', NEW.title, 'description', NEW.description, 'due_at', NEW.due_at, 'due_on', NEW.due_on, 'status', NEW.status, 'category', NEW.category, 'owner_person_id', NEW.owner_person_id, 'hearing', NEW.hearing);
    IF TG_OP = 'UPDATE' THEN
        before_value := jsonb_build_object('title', OLD.title, 'description', OLD.description, 'due_at', OLD.due_at, 'due_on', OLD.due_on, 'status', OLD.status, 'category', OLD.category, 'owner_person_id', OLD.owner_person_id, 'hearing', OLD.hearing);
        IF before_value = after_value THEN
            RETURN NEW;
        END IF;
    END IF;
    INSERT INTO project_deadline_events (deadline_id, actor_person_id, source, before_state, after_state)
    VALUES (NEW.id, nullif(current_setting('navigator.actor', true), '')::UUID, nullif(current_setting('navigator.change_source', true), ''), before_value, after_value);
    RETURN NEW;
END;
$$;

CREATE TRIGGER record_deadline_event
AFTER INSERT OR UPDATE ON project_deadlines
FOR EACH ROW EXECUTE FUNCTION record_deadline_event();

-- Migration: 20261206165000_task_calendar_opt_out.sql
-- Dated, open tasks appear on their matter's Google Calendar as Free all-day events (Waleed, 2026-12-05). A matter
-- listed here keeps its tasks off its calendar.
CREATE TABLE project_task_calendar_opt_out (
    project_id UUID PRIMARY KEY REFERENCES project(id) ON DELETE CASCADE,
    actor_person_id UUID,
    opted_out_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

-- Migration: 20261206170000_item_reminders.sql
-- Reminders a lawyer chose for one deadline or task (Waleed, 2026-12-05), in minutes before it, written to its Google
-- Calendar event. A deadline with no row takes its kind's default reminders; a task with no row has none.
CREATE TABLE project_deadline_reminders (
    deadline_id UUID PRIMARY KEY REFERENCES project_deadlines(id) ON DELETE CASCADE,
    minutes BIGINT[] NOT NULL CHECK (cardinality(minutes) <= 5 AND 0 <= ALL(minutes) AND 40320 >= ALL(minutes)),
    actor_person_id UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE TABLE project_task_reminders (
    task_id UUID PRIMARY KEY REFERENCES project_task(id) ON DELETE CASCADE,
    minutes BIGINT[] NOT NULL CHECK (cardinality(minutes) <= 5 AND 0 <= ALL(minutes) AND 40320 >= ALL(minutes)),
    actor_person_id UUID,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);

-- Migration: 20261206171000_task_event_source.sql
-- Where a task change came from when it was not made in Navigator: 'google' for a date or title a lawyer changed on
-- the task's event in Google Calendar (Waleed, 2026-12-05). The writer sets navigator.project_task_source.
ALTER TABLE project_task_events ADD COLUMN source TEXT CHECK (source IN ('google'));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;

-- Migration: 20261206172000_calendar_watch_channels.sql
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

-- Migration: 20261206173000_deadline_history_effort.sql
-- A deadline's history records a change to its effort too, now that a lawyer edits it in the drawer (Waleed,
-- 2026-12-05).
CREATE OR REPLACE FUNCTION record_deadline_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE after_value JSONB;
        before_value JSONB;
BEGIN
    after_value := jsonb_build_object('title', NEW.title, 'description', NEW.description, 'due_at', NEW.due_at, 'due_on', NEW.due_on, 'status', NEW.status, 'category', NEW.category, 'owner_person_id', NEW.owner_person_id, 'hearing', NEW.hearing, 'effort_minutes', NEW.effort_minutes);
    IF TG_OP = 'UPDATE' THEN
        before_value := jsonb_build_object('title', OLD.title, 'description', OLD.description, 'due_at', OLD.due_at, 'due_on', OLD.due_on, 'status', OLD.status, 'category', OLD.category, 'owner_person_id', OLD.owner_person_id, 'hearing', OLD.hearing, 'effort_minutes', OLD.effort_minutes);
        IF before_value = after_value THEN
            RETURN NEW;
        END IF;
    END IF;
    INSERT INTO project_deadline_events (deadline_id, actor_person_id, source, before_state, after_state)
    VALUES (NEW.id, nullif(current_setting('navigator.actor', true), '')::UUID, nullif(current_setting('navigator.change_source', true), ''), before_value, after_value);
    RETURN NEW;
END;
$$;

-- Migration: 20261206174000_firm_principals.sql
-- A firm's principals: its owners or managing members, the only people who set or change rates for the firm's people
-- (Waleed, 2026-12-05). A per-firm designation on the membership, not a deployment tier and not a list of names, so
-- each firm using Navigator controls its own rates. Each firm starts with its Admin DRI as its principal; a principal
-- names the others.
ALTER TABLE person_firm_role ADD COLUMN is_principal BOOLEAN NOT NULL DEFAULT false;
DO $$
BEGIN
UPDATE person_firm_role SET is_principal = true WHERE is_dri;
END $$;
CREATE INDEX person_firm_role_principal ON person_firm_role (firm_id) WHERE is_principal;

-- Migration: 20261206175000_firm_membership_record.sql
-- Firm membership is deliberate and visible (Waleed, 2026-12-05): each membership records who added it, and each
-- person's last sign-in is kept, so the firm's member list shows who is on it, who put them there, when, and whether
-- they still use it. Memberships made before this change show no one as having added them.
ALTER TABLE person_firm_role ADD COLUMN added_by UUID REFERENCES person(id) ON DELETE SET NULL;
CREATE TABLE person_sign_in (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    last_signed_in_at TIMESTAMPTZ NOT NULL
);
-- Intake is granted, not implied by membership (security review S9 and S11; Waleed, 2026-12-06). A firm's admins and
-- principals reach its intake inbox; any other member only once a firm admin grants `intake_access`.
ALTER TABLE person_firm_role ADD COLUMN intake_access BOOLEAN NOT NULL DEFAULT false;

-- Migration: 20261206180000_admin_principals.sql
-- A firm's principals are its owners or managing members, and at Guieb & Shook P.C. both are firm admins (Waleed and
-- Nicholas, equal owners; Waleed, 2026-12-06), while only one admin carries the Admin DRI marker the first backfill
-- used. Every admin member becomes a principal; from here on a principal names or removes the others.
DO $$
BEGIN
UPDATE person_firm_role SET is_principal = true WHERE membership = 'admin' AND NOT is_principal;
END $$;

-- Migration: 20261206181000_person_calendar_matter_invites.sql
-- A person's own choice, from their profile: invitations to every event on every matter they work, timed and
-- all-day, including tasks, so the events land on their own calendar. Off by default.
ALTER TABLE person ADD COLUMN calendar_matter_invites BOOLEAN NOT NULL DEFAULT false;

-- Migration: 20261207180000_notation_superseded.sql
-- An onboarding notation whose envelope was voided, or completed without the client's signature, is superseded: it
-- stays readable, frees the matter for a new onboarding notation, and never counts toward Official.
ALTER TABLE notation ADD COLUMN superseded_at TIMESTAMPTZ;

-- Envelopes voided before this column existed supersede their onboarding notations.
DO $$
BEGIN
UPDATE notation n SET superseded_at = s.updated_at
FROM signature s, template t
WHERE s.notation_id = n.id AND t.id = n.template_id AND t.kind = 'onboarding' AND s.state = 'voided'
  AND n.superseded_at IS NULL;
END $$;

-- Migration: 20261207200000_project_cost_deleted.sql
-- A lawyer deletes an expense that should not be billed, as long as it has not been invoiced (Waleed, 2026-12-07:
-- lawyers keep full control). It mirrors a deleted time entry: the row stays, marked `deleted`, with a `deleted` audit
-- event holding its whole before and after state, and every read leaves it out. An unbilled or resolved expense can be
-- deleted; one drawn into a billing batch or invoiced stays as it is. Deleting frees the receipt: one receipt supports
-- one live expense, so the receipt can record its expense again.
ALTER TABLE project_costs DROP CONSTRAINT project_costs_billing_status_check;
ALTER TABLE project_costs ADD CONSTRAINT project_costs_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'resolved', 'deleted'));
ALTER TABLE project_cost_events DROP CONSTRAINT project_cost_events_event_kind_check;
ALTER TABLE project_cost_events ADD CONSTRAINT project_cost_events_event_kind_check CHECK (event_kind IN ('created', 'amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted'));

ALTER TABLE project_costs DROP CONSTRAINT project_costs_project_id_receipt_document_id_key;
CREATE UNIQUE INDEX project_costs_project_id_receipt_document_id_key
    ON project_costs (project_id, receipt_document_id) WHERE billing_status <> 'deleted';
ALTER TABLE project_costs DROP CONSTRAINT project_costs_project_id_idempotency_key_key;
CREATE UNIQUE INDEX project_costs_project_id_idempotency_key_key
    ON project_costs (project_id, idempotency_key) WHERE billing_status <> 'deleted';

CREATE OR REPLACE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve or mark a cost deleted instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted') THEN
        RAISE EXCEPTION 'Project cost updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted Project cost is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a Project cost deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status NOT IN ('unbilled', 'resolved') THEN
            RAISE EXCEPTION 'Only an unbilled or resolved Project cost can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;

-- Migration: 20261207210000_pinned_tab_answers.sql
-- The Fields tab is named for what it shows, Answers, and lives at `answers` (Waleed, 2026-12-07: every tab's address
-- matches its name). A matter that pinned it under its old address keeps the pin.
DO $$
BEGIN
UPDATE project_pinned_tabs SET tab = 'answers' WHERE tab = 'matter-fields';
END $$;

-- Migration: 20261207220000_release_deleted_draft_work.sql
-- A Stripe draft that was never sent can be deleted (Waleed, 2026-12-07): it is deleted in Stripe, the matter
-- invoice is voided with the reason, and the time and expenses drafted onto it return to unbilled, so the next
-- invoice can bill them. Only a `released` audit event moves invoiced work back to unbilled, and it changes nothing
-- but the status and the invoice link. A sent invoice never releases its work.
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted', 'released'));
ALTER TABLE project_cost_events DROP CONSTRAINT project_cost_events_event_kind_check;
ALTER TABLE project_cost_events ADD CONSTRAINT project_cost_events_event_kind_check CHECK (event_kind IN ('created', 'amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted', 'released'));

CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    actor_id UUID;
    event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted', 'released')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted time entry is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a time entry deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
    END IF;
    IF (event_kind_value = 'released') <> (OLD.billing_status = 'invoiced' AND NEW.billing_status = 'unbilled') THEN
        RAISE EXCEPTION 'Only a released audit event returns invoiced time to unbilled';
    END IF;
    IF event_kind_value = 'released' AND (NEW.matter_invoice_id IS NOT NULL OR
        (to_jsonb(NEW) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']) IS DISTINCT FROM
        (to_jsonb(OLD) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']))
    THEN
        RAISE EXCEPTION 'A release changes only the status and the invoice';
    END IF;
    IF event_kind_value = 'stage_changed' AND OLD.stage IS NOT DISTINCT FROM NEW.stage THEN
        RAISE EXCEPTION 'A stage_changed audit event requires a stage change';
    END IF;
    IF event_kind_value = 'edited' THEN
        IF OLD.billing_status <> 'unbilled' OR NEW.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be edited';
        END IF;
        IF NEW.project_id IS DISTINCT FROM OLD.project_id
            OR NEW.attorney_id IS DISTINCT FROM OLD.attorney_id
            OR NEW.source IS DISTINCT FROM OLD.source
            OR NEW.stage IS DISTINCT FROM OLD.stage
            OR NEW.matter_invoice_id IS DISTINCT FROM OLD.matter_invoice_id
            OR NEW.written_off_reason IS DISTINCT FROM OLD.written_off_reason
            OR NEW.inserted_at IS DISTINCT FROM OLD.inserted_at
        THEN
            RAISE EXCEPTION 'An edit changes only the date, minutes, description, activity and billable flag';
        END IF;
        IF NEW.rate_cents_per_hour IS DISTINCT FROM OLD.rate_cents_per_hour
            AND NOT (NEW.billable AND NOT OLD.billable)
        THEN
            RAISE EXCEPTION 'An edited entry keeps the rate it was saved at';
        END IF;
        IF NEW.performed_on IS NOT DISTINCT FROM OLD.performed_on
            AND NEW.minutes IS NOT DISTINCT FROM OLD.minutes
            AND NEW.description IS NOT DISTINCT FROM OLD.description
            AND NEW.activity IS NOT DISTINCT FROM OLD.activity
            AND NEW.billable IS NOT DISTINCT FROM OLD.billable
        THEN
            RAISE EXCEPTION 'An edited audit event requires a change';
        END IF;
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;

CREATE OR REPLACE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve or mark a cost deleted instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted', 'released') THEN
        RAISE EXCEPTION 'Project cost updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted Project cost is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a Project cost deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status NOT IN ('unbilled', 'resolved') THEN
            RAISE EXCEPTION 'Only an unbilled or resolved Project cost can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
    END IF;
    IF (event_kind_value = 'released') <> (OLD.billing_status = 'invoiced' AND NEW.billing_status = 'unbilled') THEN
        RAISE EXCEPTION 'Only a released audit event returns an invoiced cost to unbilled';
    END IF;
    IF event_kind_value = 'released' AND (NEW.matter_invoice_id IS NOT NULL OR
        (to_jsonb(NEW) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']) IS DISTINCT FROM
        (to_jsonb(OLD) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']))
    THEN
        RAISE EXCEPTION 'A release changes only the status and the invoice';
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;

-- Migration: 20261208120000_project_calendar_event_links.sql
-- Which Google Calendar event mirrors which deadline or task (Waleed, 2026-12-08: the matter calendar syncs both ways).
-- Navigator records the link each time it sees or writes the event, and drops it when Navigator itself removes the
-- event. A linked event that Google reports deleted, while its deadline or task is still open, was deleted in Google:
-- the deadline is cancelled and the task checked off, each with a note saying so.
CREATE TABLE project_calendar_event_link (
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    calendar_id TEXT NOT NULL,
    event_id TEXT NOT NULL,
    item_kind TEXT NOT NULL CHECK (item_kind IN ('deadline', 'task')),
    item_id UUID NOT NULL,
    seen_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (calendar_id, event_id)
);
CREATE INDEX project_calendar_event_link_item ON project_calendar_event_link (item_kind, item_id);
CREATE INDEX project_calendar_event_link_project ON project_calendar_event_link (project_id);

-- Migration: 20261208190000_archive_receipt.sql
-- Archive Receipts (docs/glossary/archive-receipt.md): one row per paired Iceberg capture requested around a fleet
-- rollout. A request is idempotent under (rollout_id, phase); a failed attempt stays as history and a retry opens
-- the next attempt. Verified and failed rows are immutable. The row carries aggregates and identities only; the
-- sealed capture report is kept for the archive worker's own retry and is never served.
CREATE TABLE archive_receipt (
    id UUID PRIMARY KEY,
    environment TEXT NOT NULL CHECK (environment IN ('staging', 'production')),
    release TEXT NOT NULL CHECK (release ~ '^[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,4}(-rc\.[0-9]{1,4})?$'),
    rollout_id TEXT NOT NULL CHECK (rollout_id ~ '^[a-z0-9][a-z0-9._-]{2,95}$'),
    phase TEXT NOT NULL CHECK (phase IN ('pre', 'post')),
    attempt INTEGER NOT NULL CHECK (attempt >= 1),
    state TEXT NOT NULL CHECK (state IN ('pending', 'capturing', 'verified', 'failed')),
    requested_by_person_id UUID NOT NULL REFERENCES person (id),
    requested_at TIMESTAMPTZ NOT NULL,
    claimed_at TIMESTAMPTZ,
    sealed_report JSONB,
    generation_id UUID,
    inventory_sha256 TEXT CHECK (inventory_sha256 ~ '^[0-9a-f]{64}$'),
    navigator_cutoff_at TIMESTAMPTZ,
    forgejo_cutoff_at TIMESTAMPTZ,
    verified_at TIMESTAMPTZ,
    object_count BIGINT CHECK (object_count > 0),
    table_count BIGINT CHECK (table_count > 0),
    row_count BIGINT CHECK (row_count >= 0),
    verification_scope TEXT CHECK (verification_scope IN ('sealed_local', 'sealed_object_store', 'offsite')),
    failure TEXT CHECK (failure ~ '^[a-z_]{1,64}$'),
    completed_at TIMESTAMPTZ,
    UNIQUE (rollout_id, phase, attempt),
    CHECK ((state = 'verified') = (
        generation_id IS NOT NULL AND inventory_sha256 IS NOT NULL AND navigator_cutoff_at IS NOT NULL
        AND forgejo_cutoff_at IS NOT NULL AND verified_at IS NOT NULL AND object_count IS NOT NULL
        AND table_count IS NOT NULL AND row_count IS NOT NULL AND verification_scope IS NOT NULL)),
    CHECK ((state = 'failed') = (failure IS NOT NULL)),
    CHECK ((state IN ('verified', 'failed')) = (completed_at IS NOT NULL))
);

-- At most one open attempt per rollout and phase.
CREATE UNIQUE INDEX archive_receipt_open ON archive_receipt (rollout_id, phase)
    WHERE state IN ('pending', 'capturing', 'verified');
CREATE INDEX archive_receipt_queue ON archive_receipt (state, requested_at)
    WHERE state IN ('pending', 'capturing');

CREATE OR REPLACE FUNCTION enforce_archive_receipt_immutability() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Archive receipts are retained';
    END IF;
    IF OLD.state IN ('verified', 'failed') THEN
        RAISE EXCEPTION 'A completed archive receipt is immutable';
    END IF;
    IF (to_jsonb(NEW) - ARRAY['state', 'claimed_at', 'sealed_report', 'generation_id', 'inventory_sha256',
            'navigator_cutoff_at', 'forgejo_cutoff_at', 'verified_at', 'object_count', 'table_count', 'row_count',
            'verification_scope', 'failure', 'completed_at'])
        IS DISTINCT FROM
       (to_jsonb(OLD) - ARRAY['state', 'claimed_at', 'sealed_report', 'generation_id', 'inventory_sha256',
            'navigator_cutoff_at', 'forgejo_cutoff_at', 'verified_at', 'object_count', 'table_count', 'row_count',
            'verification_scope', 'failure', 'completed_at'])
    THEN
        RAISE EXCEPTION 'An archive receipt keeps the rollout it was requested for';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER archive_receipt_immutable
    BEFORE UPDATE OR DELETE ON archive_receipt
    FOR EACH ROW EXECUTE FUNCTION enforce_archive_receipt_immutability();

-- Migration: 20261209120000_lawyer_attested_onboarding.sql
-- LAW-654: a lawyer's attestation records how the retainer was executed
-- outside a provider workflow, and the client's own signing date, which can
-- differ from the Firm's countersignature date stored in `signed_on`.
ALTER TABLE onboarding_signature_evidence ADD COLUMN method text;
ALTER TABLE onboarding_signature_evidence ADD COLUMN client_signed_on date;

-- Migration: 20261210120000_notation_render_provenance.sql
-- The Brand whose letterhead framed a Notation's rendered document, that letterhead's revision, and when the render was
-- assembled. A render whose Brand differs from the Project's Brand is stale and cannot be prepared for signature.
ALTER TABLE notation ADD COLUMN rendered_brand_key TEXT;
ALTER TABLE notation ADD COLUMN rendered_letterhead_revision TEXT;
ALTER TABLE notation ADD COLUMN rendered_at TIMESTAMPTZ;

-- Migration: 20261210140000_matter_invoice_refunds.sql
-- Refunds and disputes on the Matter Invoice ledger (ENG-1441).
--
-- A refund is evidence like a payment: its own row, negative, retained
-- forever. The amount check widens from strictly positive to non-zero, and
-- Stripe's processing fee (read off the refund's balance transaction, as
-- the IOLTA top-up lane does) is recorded beside it. A charge under a
-- Stripe dispute holds the invoice's status.
ALTER TABLE matter_invoice_payment DROP CONSTRAINT matter_invoice_payment_amount_cents_check;
ALTER TABLE matter_invoice_payment ADD CONSTRAINT matter_invoice_payment_amount_check CHECK (amount_cents <> 0);
ALTER TABLE matter_invoice_payment ADD COLUMN fee_cents BIGINT NOT NULL DEFAULT 0 CHECK (fee_cents >= 0);
ALTER TABLE matter_invoice DROP CONSTRAINT matter_invoice_status_check;
ALTER TABLE matter_invoice ADD CONSTRAINT matter_invoice_status_check CHECK (status IN ('pending', 'draft', 'sent', 'paid', 'void', 'uncollectible', 'disputed'));

-- Migration: 20261210180000_push_time_tasks.sql
-- Preserve the exact cutoff for timed Project Tasks and the source of automated creation.
ALTER TABLE project_task ADD COLUMN due_at TIMESTAMPTZ;
ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_source_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_source_check CHECK (source IN ('google', 'forgejo'));

CREATE OR REPLACE FUNCTION record_project_task_creation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
BEGIN
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    IF actor_id IS NULL OR current_setting('navigator.project_task_event_kind', true) IS DISTINCT FROM 'created' THEN
        RAISE EXCEPTION 'Project task creation requires an actor and audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,'created',NULL,to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;

-- Migration: 20261211050000_hearing_work.sql
ALTER TABLE project_deadlines ADD COLUMN hearing_work JSONB NOT NULL DEFAULT '{}';

-- Migration: 20261211120000_firm_email_domain.sql
-- An optional Firm policy for new firm-side assignments. The primary Person email is
-- authoritative, including when an operator looked up a Person by an alias.
ALTER TABLE firm ADD COLUMN approved_email_domain TEXT;
ALTER TABLE firm ADD CONSTRAINT firm_approved_email_domain_format CHECK (approved_email_domain ~ '^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$' AND length(approved_email_domain) <= 253);

CREATE FUNCTION enforce_firm_email_domain() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    owning_firm UUID;
    approved_domain TEXT;
    primary_email TEXT;
BEGIN
    IF TG_TABLE_NAME = 'person_project_role' THEN
        SELECT firm_id INTO owning_firm FROM project WHERE id = NEW.project_id;
    ELSE
        owning_firm := NEW.firm_id;
    END IF;

    SELECT email INTO primary_email FROM person WHERE id = NEW.person_id FOR SHARE;
    SELECT approved_email_domain INTO approved_domain FROM firm WHERE id = owning_firm FOR SHARE;

    IF approved_domain IS NOT NULL AND (
        primary_email IS NULL OR primary_email !~ '^[^@[:space:]]+@[^@[:space:]]+$'
        OR lower(split_part(primary_email, '@', 2)) <> approved_domain
    ) THEN
        RAISE check_violation USING
            CONSTRAINT = 'firm_approved_email_domain',
            MESSAGE = 'Firm-side assignments require a primary email on the Firm''s approved domain';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER firm_email_domain_insert BEFORE INSERT ON person_firm_role
    FOR EACH ROW EXECUTE FUNCTION enforce_firm_email_domain();

CREATE TRIGGER firm_email_domain_update BEFORE UPDATE ON person_firm_role
    FOR EACH ROW WHEN (
        (OLD.person_id, OLD.firm_id, OLD.membership) IS DISTINCT FROM (NEW.person_id, NEW.firm_id, NEW.membership)
        OR (NOT OLD.is_dri AND NEW.is_dri)
    ) EXECUTE FUNCTION enforce_firm_email_domain();

CREATE TRIGGER project_email_domain_insert BEFORE INSERT ON person_project_role
    FOR EACH ROW WHEN (NEW.participation IN ('clerk', 'lawyer', 'admin', 'owner'))
    EXECUTE FUNCTION enforce_firm_email_domain();

CREATE TRIGGER project_email_domain_update BEFORE UPDATE ON person_project_role
    FOR EACH ROW WHEN (
        NEW.participation IN ('clerk', 'lawyer', 'admin', 'owner')
        AND (
            (OLD.person_id, OLD.project_id, OLD.participation) IS DISTINCT FROM
                (NEW.person_id, NEW.project_id, NEW.participation)
            OR (NOT OLD.is_lawyer_dri AND NEW.is_lawyer_dri)
        )
    ) EXECUTE FUNCTION enforce_firm_email_domain();

-- Migration: 20261211120500_scope_assistant_chat.sql
-- A chat retains its Firm and optional Project for its entire lifetime.
ALTER TABLE assistant_chat ADD COLUMN firm_id UUID;
ALTER TABLE assistant_chat ADD COLUMN project_id UUID;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_firm FOREIGN KEY (firm_id) REFERENCES firm(id) ON DELETE CASCADE;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_project_firm FOREIGN KEY (project_id, firm_id) REFERENCES project(id, firm_id) ON DELETE CASCADE;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_project_scope CHECK (project_id IS NULL OR firm_id IS NOT NULL);

-- Migration: 20261211121000_personal_workspace_credit_trust.sql
-- A personal Project's Workspace Credit movement can carry its own trust posting.
ALTER TABLE workspace_credit_movement ADD COLUMN trust_posting JSONB;
ALTER TABLE workspace_credit_movement ADD CONSTRAINT workspace_credit_movement_personal_trust CHECK (trust_posting IS NULL OR trust_cents > 0);

-- Migration: 20261211121500_daily_chat_allowance.sql
-- Each pass holds one Person's Daily Chat Allowance for the Pacific calendar day.
CREATE TABLE daily_chat_allowance (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    allowance_day DATE NOT NULL,
    reserved_at TIMESTAMPTZ NOT NULL,
    reserved_micros BIGINT NOT NULL CHECK (reserved_micros > 0 AND reserved_micros <= 20000000),
    settled_micros BIGINT CHECK (settled_micros >= 0 AND settled_micros <= reserved_micros)
);
CREATE INDEX daily_chat_allowance_person_day ON daily_chat_allowance (person_id, allowance_day);

-- Migration: 20261211150000_filing_record.sql
-- The filing record of the paper a Deadline or Task tracks: its e-filing system, the court's filing code, and the
-- court-filing Agent Skill. Rust validates the vocabulary, so registering a system needs no migration.
ALTER TABLE project_deadlines ADD COLUMN filing JSONB CHECK (filing IS NULL OR jsonb_typeof(filing) = 'object');
ALTER TABLE project_task ADD COLUMN filing JSONB CHECK (filing IS NULL OR jsonb_typeof(filing) = 'object');

-- Migration: 20261211151000_person_booking_link.sql
-- A Person can record a Booking Link for their own appointments.
ALTER TABLE person ADD COLUMN booking_url TEXT;

-- Migration: 20261211152000_blog_model_terminology.sql
-- Refresh the two seeded Neon posts in place so unrelated editorial changes survive.
-- Clear the import digest because it describes the previous wording.
DO $$
BEGIN
UPDATE post
SET body_markdown = replace(
        body_markdown,
        $old$copyright. AI-assisted
work is welcome; a merge is not a promise of human review or correctness.$old$,
        $new$copyright.
Contributions made with help from language models are welcome. A merge carries no promise of human review or
correctness.$new$
    ),
    source_digest = NULL,
    updated_at = now()
WHERE brand_key = 'neon'
  AND slug = 'license'
  AND status IN ('draft', 'published')
  AND strpos(body_markdown, $old$copyright. AI-assisted
work is welcome; a merge is not a promise of human review or correctness.$old$) > 0;

UPDATE post
SET body_markdown = replace(
        replace(body_markdown, '## AI as mise en place', '## Language models as mise en place'),
        $old$That's how I think about AI preparing a
matter: assemble the requests, stated dates, missing information, and sources so the lawyer can choose the next step.$old$,
        $new$A language model can help prepare a matter
the same way by assembling the requests, stated dates, missing information, and sources for the lawyer to review.$new$
    ),
    source_digest = NULL,
    updated_at = now()
WHERE brand_key = 'neon'
  AND slug = 'one-message-several-views'
  AND status IN ('draft', 'published')
  AND (
      strpos(body_markdown, '## AI as mise en place') > 0
      OR strpos(body_markdown, $old$That's how I think about AI preparing a
matter: assemble the requests, stated dates, missing information, and sources so the lawyer can choose the next step.$old$) > 0
  );
END $$;

-- Migration: 20261211160000_project_code_rename.sql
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

-- Migration: 20261212073000_project_email_original.sql
DROP INDEX communication_channel_source_ref;
CREATE UNIQUE INDEX communication_channel_source_ref
    ON communication (channel, source_ref)
    WHERE source_ref IS NOT NULL
      AND NOT (channel IN ('email_inbound', 'email_outbound')
               AND (source_ref LIKE 'eml:%' OR source_ref LIKE 'gmail:%'));
CREATE UNIQUE INDEX communication_project_email_source_ref
    ON communication (project_id, channel, source_ref)
    WHERE channel IN ('email_inbound', 'email_outbound')
      AND (source_ref LIKE 'eml:%' OR source_ref LIKE 'gmail:%');

-- Migration: 20261212100000_deadline_hearing_setting.sql
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_authority_kind_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_authority_kind_check CHECK (authority_kind IN ('statute','court_rule','case_law','court_order','court_setting','contract','internal'));

-- Migration: 20261212101000_deadline_effort_source.sql
ALTER TABLE project_deadlines ADD COLUMN effort_source TEXT CHECK (effort_source IN ('category_default', 'entered', 'reviewed'));

-- Migration: 20261212110000_address_point.sql
ALTER TABLE address ADD COLUMN point geometry(Point,4326);
ALTER TABLE address ADD CONSTRAINT address_point_wgs84 CHECK (NOT ST_IsEmpty(point) AND ST_X(point) BETWEEN -180 AND 180 AND ST_Y(point) BETWEEN -90 AND 90);

-- Guard every writer, including imports. An in-flight resolver also compares
-- the address version before writing its result.
CREATE FUNCTION invalidate_address_point() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF ROW(NEW.line1, NEW.line2, NEW.city, NEW.region, NEW.postal_code, NEW.country)
       IS DISTINCT FROM
       ROW(OLD.line1, OLD.line2, OLD.city, OLD.region, OLD.postal_code, OLD.country) THEN
        NEW.point := NULL;
        NEW.updated_at := clock_timestamp();
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER address_invalidate_point
BEFORE UPDATE ON address FOR EACH ROW EXECUTE FUNCTION invalidate_address_point();

-- Migration: 20261212180000_archive_receipt_slack_delivery.sql
-- Scheduled captures use the same paired worker as rollout receipts. Only a
-- deployment scheduler can create a request without an operator.
ALTER TABLE archive_receipt DROP CONSTRAINT archive_receipt_phase_check;
ALTER TABLE archive_receipt ALTER COLUMN requested_by_person_id DROP NOT NULL;
ALTER TABLE archive_receipt ADD CONSTRAINT archive_receipt_requester_check CHECK ((phase IN ('pre', 'post') AND requested_by_person_id IS NOT NULL) OR (phase = 'scheduled' AND requested_by_person_id IS NULL));

-- A Slack delivery has its own lifecycle; the verified receipt stays immutable.
CREATE TABLE archive_receipt_slack_delivery (
    environment TEXT NOT NULL CHECK (environment IN ('staging', 'production')),
    generation_id UUID NOT NULL,
    archive_receipt_id UUID NOT NULL REFERENCES archive_receipt (id),
    queued_at TIMESTAMPTZ NOT NULL,
    delivered_at TIMESTAMPTZ,
    failed_at TIMESTAMPTZ,
    PRIMARY KEY (environment, generation_id),
    CHECK (delivered_at IS NULL OR failed_at IS NULL)
);

CREATE INDEX archive_receipt_slack_delivery_pending
    ON archive_receipt_slack_delivery (environment, queued_at, generation_id)
    WHERE delivered_at IS NULL AND failed_at IS NULL;

CREATE FUNCTION queue_archive_receipt_slack_delivery() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO archive_receipt_slack_delivery (environment, generation_id, archive_receipt_id, queued_at)
    VALUES (NEW.environment, NEW.generation_id, NEW.id, NEW.completed_at)
    ON CONFLICT (environment, generation_id) DO NOTHING;
    RETURN NEW;
END;
$$;

CREATE TRIGGER archive_receipt_slack_delivery_on_verification
    AFTER UPDATE OF state ON archive_receipt FOR EACH ROW WHEN (NEW.state = 'verified')
    EXECUTE FUNCTION queue_archive_receipt_slack_delivery();

-- Migration: 20261213120000_inbox_mailbox.sql
-- A mailbox is a receiving boundary inside a Firm. A null mailbox_id is the
-- ordinary Firm Inbox. Trust comes from the admitted delivery path.
CREATE TABLE inbox_mailbox (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id),
    address TEXT NOT NULL CHECK (address = lower(address) AND length(address) BETWEEN 3 AND 320),
    owner_person_id UUID REFERENCES person(id),
    receiving_route TEXT UNIQUE,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (id, firm_id),
    UNIQUE (firm_id, address, owner_person_id),
    CHECK ((owner_person_id IS NOT NULL) <> (receiving_route IS NOT NULL))
);

ALTER TABLE inbox_conversation ADD COLUMN mailbox_id UUID;
ALTER TABLE inbox_conversation ADD COLUMN requires_mailbox BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD CONSTRAINT inbox_conversation_mailbox_firm FOREIGN KEY (mailbox_id, firm_id) REFERENCES inbox_mailbox(id, firm_id);
CREATE UNIQUE INDEX inbox_conversation_mailbox_identity ON inbox_conversation(id, mailbox_id);
CREATE INDEX inbox_conversation_mailbox ON inbox_conversation(mailbox_id)
    WHERE mailbox_id IS NOT NULL;

ALTER TABLE inbox_ingress ADD COLUMN mailbox_id UUID;
ALTER TABLE inbox_ingress ADD CONSTRAINT inbox_ingress_mailbox_firm FOREIGN KEY (mailbox_id, firm_id) REFERENCES inbox_mailbox(id, firm_id);
ALTER TABLE inbox_ingress DROP CONSTRAINT inbox_ingress_key;
CREATE UNIQUE INDEX inbox_ingress_key
    ON inbox_ingress(firm_id, channel, provider_account, provider_message_id, mailbox_id) NULLS NOT DISTINCT;

CREATE TABLE inbox_mailbox_grant (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mailbox_id UUID NOT NULL REFERENCES inbox_mailbox(id),
    person_id UUID NOT NULL REFERENCES person(id),
    conversation_id UUID,
    granted_by UUID NOT NULL REFERENCES person(id),
    granted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_by UUID REFERENCES person(id),
    revoked_at TIMESTAMPTZ,
    FOREIGN KEY (conversation_id, mailbox_id) REFERENCES inbox_conversation(id, mailbox_id),
    CHECK ((revoked_by IS NULL) = (revoked_at IS NULL))
);
CREATE UNIQUE INDEX inbox_mailbox_grant_active
    ON inbox_mailbox_grant(mailbox_id, person_id, conversation_id) NULLS NOT DISTINCT
    WHERE revoked_at IS NULL;

-- Recognizable Gmail imports can be reclaimed by the current verified primary
-- mailbox owner. Unresolved Gmail imports stay out of the Firm Inbox.
DO $$
BEGIN
    UPDATE inbox_conversation c
    SET requires_mailbox = true
    WHERE c.source_channel = 'email' AND EXISTS (
        SELECT 1 FROM message m WHERE m.conversation_id = c.id
          AND m.raw_storage_key LIKE 'mail/%.eml'
    );

    INSERT INTO inbox_mailbox (firm_id, address, owner_person_id)
    SELECT DISTINCT c.firm_id, lower(p.email::text), p.id
    FROM inbox_conversation c
    JOIN person p ON lower(p.email::text) = lower(c.provider_account)
    JOIN person_firm_role f ON f.firm_id = c.firm_id AND f.person_id = p.id
    WHERE c.requires_mailbox
      AND p.email_confirmed AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer')
    ON CONFLICT (firm_id, address, owner_person_id) DO NOTHING;

    UPDATE inbox_conversation c
    SET mailbox_id = b.id
    FROM inbox_mailbox b
    WHERE c.firm_id = b.firm_id AND lower(c.provider_account) = b.address
      AND c.requires_mailbox;
END $$;

CREATE FUNCTION inbox_mailbox_visible(c inbox_conversation, actor_id UUID)
RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN c.mailbox_id IS NULL
        THEN NOT c.requires_mailbox
        ELSE EXISTS (
            SELECT 1 FROM inbox_mailbox b
            JOIN person_firm_role f ON f.firm_id = b.firm_id AND f.person_id = actor_id
            JOIN person p ON p.id = f.person_id
            WHERE b.id = c.mailbox_id AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer', 'clerk')
              AND (actor_id = b.owner_person_id OR EXISTS (
                  SELECT 1 FROM inbox_mailbox_grant g
                  WHERE g.mailbox_id = b.id AND g.person_id = actor_id AND g.revoked_at IS NULL
                    AND (g.conversation_id IS NULL OR g.conversation_id = c.id)
              ))
        )
    END
$$;

ALTER TABLE inbox_conversation ADD COLUMN work_owner_person_id UUID REFERENCES person(id);
ALTER TABLE inbox_conversation ADD COLUMN receipt_tags TEXT[] NOT NULL DEFAULT '{}';
ALTER TABLE inbox_conversation ADD COLUMN receipt_tags_overridden BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD COLUMN needs_review BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD COLUMN review_revision BIGINT NOT NULL DEFAULT 0;
ALTER TABLE inbox_conversation ADD COLUMN work_updated_by UUID REFERENCES person(id);
ALTER TABLE inbox_conversation ADD COLUMN work_updated_at TIMESTAMPTZ;
CREATE INDEX inbox_conversation_work_owner ON inbox_conversation(work_owner_person_id)
    WHERE work_owner_person_id IS NOT NULL;

ALTER TABLE message ADD COLUMN gmail_archived_at TIMESTAMPTZ;

-- Migration: 20261214110000_client_project_open.sql
-- A client's open of a Project's matter page, at most one row per client, Project and UTC day. The Project's private
-- Slack channel hears of each row once, naming only the mechanism.
CREATE TABLE client_project_open (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    opened_at TIMESTAMPTZ NOT NULL,
    opened_on DATE NOT NULL,
    first_open BOOLEAN NOT NULL,
    UNIQUE (project_id, person_id, opened_on),
    CHECK (opened_on = (opened_at AT TIME ZONE 'UTC')::date)
);
CREATE INDEX client_project_open_opened_at ON client_project_open (opened_at);

-- Migration: 20261214120000_task_resolution.sql
-- A done Task's Resolution (outcome, explanation, same-Project evidence, recorder, time) and an open Task's blocker
-- note. Each is written by the same audited UPDATE as the state it belongs to, so the Task Event history keeps every
-- prior value when a Resolution is corrected or a Task is reopened.
ALTER TABLE project_task ADD COLUMN resolution JSONB CHECK (resolution IS NULL OR jsonb_typeof(resolution) = 'object');
ALTER TABLE project_task ADD COLUMN blocker JSONB CHECK (blocker IS NULL OR jsonb_typeof(blocker) = 'object');
ALTER TABLE project_task ADD CONSTRAINT project_task_resolution_when_done CHECK (resolution IS NULL OR state = 'done');
ALTER TABLE project_task ADD CONSTRAINT project_task_blocker_when_open CHECK (blocker IS NULL OR state <> 'done');

ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_event_kind_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_event_kind_check CHECK (event_kind IN ('created', 'assignee_changed', 'state_changed', 'details_changed', 'deleted', 'resolution_recorded', 'blocker_noted'));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted', 'resolution_recorded', 'blocker_noted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;

-- Migration: 20261215030000_efiling_envelope_leads.sql
-- One eFileNV envelope carries several lead filings, each accepted, returned and served on its own. A lead row names
-- the envelope it rode in; the envelope's own row keeps the one receipt and fee. `filed_at` keeps the court-local
-- filing time exactly as the provider printed it.
ALTER TABLE efiling_transactions ADD COLUMN envelope TEXT CHECK (envelope IS NULL OR envelope <> '');
ALTER TABLE efiling_transactions ADD COLUMN service_status TEXT NOT NULL DEFAULT 'pending' CHECK (service_status IN ('pending', 'served'));
ALTER TABLE efiling_transactions ADD COLUMN filed_at TEXT;
CREATE INDEX efiling_transactions_envelope ON efiling_transactions (project_id, envelope) WHERE envelope IS NOT NULL;

-- Migration: 20261215031000_deadline_satisfied_by_filing.sql
-- A court-filing Deadline completed by an accepted e-filing names that filing. The due date, court zone and authority
-- stay as they were; `completed_at` keeps the completion time, and reopening clears both.
ALTER TABLE project_deadlines ADD COLUMN satisfied_by_efiling_id UUID REFERENCES efiling_transactions(id);
CREATE OR REPLACE FUNCTION record_deadline_completion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status <> 'complete' THEN
        NEW.completed_at := NULL;
        NEW.satisfied_by_efiling_id := NULL;
    ELSIF TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM NEW.status THEN
        NEW.completed_at := statement_timestamp();
    ELSE
        NEW.completed_at := OLD.completed_at;
    END IF;
    RETURN NEW;
END;
$$;

-- Migration: 20261215090000_person_simulated_matters_hidden.sql
-- A person's own choice, from their profile on a simulated-matters deployment: keep its demo matters out of their own
-- Slack and Google Calendar. When true there, they get no Project Calendar access, no event invitation, and no Project
-- Slack channel membership. Off by default, and ignored on a deployment over real matters.
ALTER TABLE person ADD COLUMN simulated_matters_hidden BOOLEAN NOT NULL DEFAULT false;

-- Migration: 20261216170000_daily_time_review.sql
CREATE TABLE daily_time_review (
    performed_on DATE PRIMARY KEY,
    cutoff_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE daily_time_review_total (
    performed_on DATE NOT NULL REFERENCES daily_time_review(performed_on) ON DELETE CASCADE,
    attorney_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    project_id UUID NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    minutes BIGINT NOT NULL CHECK (minutes > 0),
    PRIMARY KEY (performed_on, attorney_id, project_id)
);

CREATE INDEX time_entry_review ON time_entry (performed_on, inserted_at)
    WHERE billing_status <> 'deleted';

-- Migration: 20261216183000_time_entry_connector_provenance.sql
-- Preserve a connector request key and the price source frozen at creation.
ALTER TABLE time_entry ADD COLUMN request_id UUID;
ALTER TABLE time_entry ADD COLUMN rate_source TEXT CHECK (rate_source IS NULL OR rate_source IN ('matter', 'firm', 'not_billable'));
CREATE UNIQUE INDEX time_entry_project_request
    ON time_entry (project_id, request_id) WHERE request_id IS NOT NULL;

-- Migration: 20261217020000_inbox_conversation_status.sql
-- Inbox Work status for a Conversation. `done_at` is when a teammate marked it
-- Done; `snoozed_until` hides it from the Inbox until that time. Neither grants
-- access or moves a Project, and a new inbound Message clears both. See the
-- `Inbox Work` glossary term.
ALTER TABLE inbox_conversation ADD COLUMN done_at TIMESTAMPTZ;
ALTER TABLE inbox_conversation ADD COLUMN snoozed_until TIMESTAMPTZ;

-- Migration: 20261217120000_efiling_party_service.sql
-- Per party, whether the provider's portal electronically served the filing, read from the portal: a JSON array of
-- {"party": "<name as the portal shows it>", "served": true|false}. `service_status` stays the row-level answer.
ALTER TABLE efiling_transactions ADD COLUMN party_service JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(party_service) = 'array');

-- Migration: 20261217130000_closed_pitch_task_retention.sql
-- A deleted pitch leaves its Tasks and their immutable events in audit storage.
-- Only deletion of the owning Project can detach the Tasks.
ALTER TABLE project_task DROP CONSTRAINT project_task_project_id_fkey;
ALTER TABLE project_task ALTER COLUMN project_id DROP NOT NULL;
ALTER TABLE project_task ADD CONSTRAINT project_task_project_id_fkey FOREIGN KEY (project_id) REFERENCES project(id) ON DELETE SET NULL;
ALTER TABLE project_task ADD CONSTRAINT project_task_detached_is_deleted CHECK (project_id IS NOT NULL OR (deleted_at IS NOT NULL AND assignee_id IS NULL));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.project_id IS NOT NULL AND NEW.project_id IS NULL
       AND current_setting('navigator.deleting_pitch', true) = OLD.project_id::text
       AND NOT EXISTS (SELECT FROM project WHERE id=OLD.project_id) THEN
        NEW.deleted_at := coalesce(OLD.deleted_at, now());
        NEW.assignee_id := NULL;
        RETURN NEW;
    END IF;
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL OR OLD.project_id IS DISTINCT FROM NEW.project_id THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted', 'resolution_recorded', 'blocker_noted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;

-- Migration: 20261218100000_person_attorney_email.sql
-- The address a lawyer practices under. Counsel blocks print it and envelopes name the Firm signer at it. It is not a
-- sign-in identity and claims no mailbox, so changing it never changes how the lawyer signs in. NULL means the sign-in
-- email serves.
ALTER TABLE person ADD COLUMN attorney_email TEXT;

-- The People directory reads every Person column through this view.
DO $$
BEGIN
    CREATE OR REPLACE VIEW person_directory AS
    SELECT p.id, p.name, p.given_name, p.family_name, p.middle_name, p.email, p.oidc_subject, p.microsoft_subject,
        p.apple_subject, p.role, p.title, p.phone, p.accounting_contact_id, p.profile_image_url, p.linkedin_url,
        p.email_confirmed, p.is_admitted, p.inserted_at, p.updated_at,
        COALESCE(m.firm_ids, '{}') AS firm_ids,
        COALESCE(m.firm_names, '{}') AS firm_names,
        p.attorney_email
    FROM person p
    LEFT JOIN LATERAL (
        SELECT array_agg(f.id ORDER BY r.inserted_at, r.id) AS firm_ids,
            array_agg(f.name ORDER BY r.inserted_at, r.id) AS firm_names
        FROM person_firm_role r
        JOIN firm f ON f.id = r.firm_id
        WHERE r.person_id = p.id
    ) m ON true;
END
$$;

-- Migration: 20261218190000_communication_correction.sql
-- A lawyer's correction of a filed Communication's direction keeps the row's earlier values, the actor, and the reason.
CREATE TABLE communication_correction (
    id UUID PRIMARY KEY,
    communication_id UUID NOT NULL REFERENCES communication(id) ON DELETE CASCADE,
    actor_person_id UUID NOT NULL REFERENCES person(id),
    reason TEXT NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 2000),
    before_state JSONB NOT NULL,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX communication_correction_communication_time
    ON communication_correction (communication_id, occurred_at, id);

-- Migration: 20261219090000_firm_forgejo_project_team.sql
-- The Firm's selected-repository read team on its Forgejo organization: the team that
-- holds the Firm's active Project repositories. Members on the Firm's approved email
-- domain are kept in it nightly. NULL until an Admin records the team.
ALTER TABLE firm_forgejo_organization ADD COLUMN project_team_id BIGINT CHECK (project_team_id > 0);

-- Migration: 20261219150000_inbox_draft_submission.sql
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

-- Migration: 20261219233000_claim_member_birth_date_event.sql
-- Retain the identities at the time of the action. Person merges do not rewrite this history.
CREATE TABLE claim_member_birth_date_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL,
    person_id UUID NOT NULL,
    actor_person_id UUID NOT NULL,
    event_kind TEXT NOT NULL CHECK (event_kind IN ('recorded', 'replaced')),
    occurred_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX claim_member_birth_date_event_history
    ON claim_member_birth_date_event (firm_id, person_id, occurred_at, id);

CREATE FUNCTION reject_claim_member_birth_date_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Claim Member Birth Date Events are immutable';
END;
$$;

CREATE TRIGGER claim_member_birth_date_event_immutable
    BEFORE UPDATE OR DELETE ON claim_member_birth_date_event
    FOR EACH ROW EXECUTE FUNCTION reject_claim_member_birth_date_event_mutation();

-- Migration: 20261222140000_answer_expires_at.sql
-- Optional freshness bound on an Answer. A Project Answer past this instant is asked again.
ALTER TABLE answer ADD COLUMN expires_at TIMESTAMPTZ;

-- Migration: 20261222220000_notation_prior_versions.sql
-- The newest notation that replaces this one, or NULL. Two notations are versions of one document when they share a
-- matter and either the template code and respondent, or the onboarding kind: a matter has one onboarding letter.
-- A retired draft and a counsel preview never replace anything.
CREATE FUNCTION notation_replacement(prior_id UUID) RETURNS UUID
    LANGUAGE sql STABLE
    AS $$
    SELECT newer.id
    FROM notation prior
    JOIN template prior_template ON prior_template.id = prior.template_id
    JOIN notation newer ON newer.project_id = prior.project_id
        AND (newer.inserted_at, newer.id) > (prior.inserted_at, prior.id)
    JOIN template newer_template ON newer_template.id = newer.template_id
    WHERE prior.id = prior_id
      AND newer.state <> 'retired'
      AND NOT starts_with(COALESCE(prior.template_source_commit_sha, ''), 'counsel-preview:')
      AND NOT starts_with(COALESCE(newer.template_source_commit_sha, ''), 'counsel-preview:')
      AND ((newer_template.code = prior_template.code AND newer.person_id = prior.person_id)
           OR (newer_template.kind = 'onboarding' AND prior_template.kind = 'onboarding'))
    ORDER BY newer.inserted_at DESC, newer.id DESC
    LIMIT 1
$$;

-- An ended notation with a replacement is history: lists show the replacement instead.
CREATE FUNCTION notation_is_prior_version(candidate UUID) RETURNS BOOLEAN
    LANGUAGE sql STABLE
    AS $$
    SELECT EXISTS (SELECT 1 FROM notation
                   WHERE id = candidate AND (superseded_at IS NOT NULL OR state = 'retired'))
           AND notation_replacement(candidate) IS NOT NULL
$$;

-- Versions replaced before this rule existed end now. One that finished, was signed, or is out for signature stays.
DO $$
BEGIN
UPDATE notation prior SET superseded_at = now()
WHERE prior.superseded_at IS NULL AND prior.state NOT IN ('END', 'retired')
  AND NOT EXISTS (SELECT 1 FROM signature s
                  WHERE s.notation_id = prior.id AND s.state IN ('requested', 'completed'))
  AND notation_replacement(prior.id) IS NOT NULL;
END $$;

-- Migration: 20261222230000_create_document_index.sql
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

-- Migration: 20261223023000_status_conference_category.sql
-- A status conference is a court date of its own, not a hearing.
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_category_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_category_check CHECK (category IN ('court', 'hearing', 'discovery', 'internal', 'tickler', 'trial_day', 'deposition', 'conference', 'consult', 'call', 'status_conference'));

-- Migration: 20261223023100_deadline_history_authority.sql
-- A deadline's history records a change to what it rests on too, now that a lawyer edits it in the drawer.
CREATE OR REPLACE FUNCTION record_deadline_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE after_value JSONB;
        before_value JSONB;
BEGIN
    after_value := jsonb_build_object('title', NEW.title, 'description', NEW.description, 'due_at', NEW.due_at, 'due_on', NEW.due_on, 'status', NEW.status, 'category', NEW.category, 'owner_person_id', NEW.owner_person_id, 'hearing', NEW.hearing, 'effort_minutes', NEW.effort_minutes, 'authority_kind', NEW.authority_kind, 'authority', NEW.authority);
    IF TG_OP = 'UPDATE' THEN
        before_value := jsonb_build_object('title', OLD.title, 'description', OLD.description, 'due_at', OLD.due_at, 'due_on', OLD.due_on, 'status', OLD.status, 'category', OLD.category, 'owner_person_id', OLD.owner_person_id, 'hearing', OLD.hearing, 'effort_minutes', OLD.effort_minutes, 'authority_kind', OLD.authority_kind, 'authority', OLD.authority);
        IF before_value = after_value THEN
            RETURN NEW;
        END IF;
    END IF;
    INSERT INTO project_deadline_events (deadline_id, actor_person_id, source, before_state, after_state)
    VALUES (NEW.id, nullif(current_setting('navigator.actor', true), '')::UUID, nullif(current_setting('navigator.change_source', true), ''), before_value, after_value);
    RETURN NEW;
END;
$$;

-- Migration: 20261223030000_message_correspondence_facts.sql
-- Dates and case numbers read from an inbound email when it is ingested.
ALTER TABLE message ADD COLUMN correspondence_facts JSONB;

-- Migration: 20261223041743_firm_shared_folder.sql
ALTER TABLE firm_drive_settings ADD COLUMN shared_folder TEXT CHECK (shared_folder IS NULL OR (length(shared_folder) BETWEEN 1 AND 128 AND shared_folder = btrim(shared_folder) AND shared_folder NOT IN ('.', '..') AND shared_folder !~ '[/[:cntrl:]]'));

-- Migration: 20261223234000_retire_domain.sql
DO $$
DECLARE
    retired CONSTANT TEXT := 'delete-your-debt';
BEGIN
    -- A domain for sale must not admit accounts, even when a Project still needs its Brand.
    UPDATE brand SET website_url = NULL, updated_at = now()
    WHERE website_url IN ('https://deleteyourdebt.com', 'https://www.deleteyourdebt.com');

    -- Retire only the unused seeded identity. Preserve ownership with linked records.
    IF EXISTS (SELECT 1 FROM brand WHERE brand_key = retired AND name = 'DeleteYourDebt.com' AND website_url IS NULL)
       AND NOT EXISTS (SELECT 1 FROM project WHERE brand = retired)
       AND NOT EXISTS (SELECT 1 FROM firm WHERE portal_theme_brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM brand_phone_number WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM brand_letterhead l JOIN brand b ON b.id = l.brand_id WHERE b.brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM post WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_handle WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_account WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_account_selection WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM blog_video WHERE brand_key = retired)
    THEN
        DELETE FROM firm_brand WHERE brand_key = retired;
        DELETE FROM brand WHERE brand_key = retired;
    END IF;
END $$;

-- Migration: 20261224190000_drive_export.sql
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

-- Migration: 20261225160000_legal_plan_presentation.sql
-- How a Legal Plan matter presents itself: the plan's logo, an object in the
-- public assets bucket, and the one address the Firm writes from on every
-- matter a plan pays for. Both are Firm data. See docs/legal-plans.md.
ALTER TABLE legal_plan ADD COLUMN logo_object_key TEXT;
ALTER TABLE firm ADD COLUMN plan_contact_email TEXT;
ALTER TABLE firm ADD CONSTRAINT firm_plan_contact_email_format CHECK (plan_contact_email ~ '^[a-z0-9._+-]+@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$' AND length(plan_contact_email) <= 254);

-- Migration: 20261226003000_project_close_task_event_source.sql
ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_source_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_source_check CHECK (source IN ('google', 'forgejo', 'project_close'));

-- Migration: 20261226190000_invoice_debit.sql
-- A bank debit takes days to clear, and Stripe credits the invoice only once it does. This row is the debit's
-- state machine: clearing, then cleared or failed. It never counts as money received.
CREATE TABLE invoice_debit (
    charge_id TEXT PRIMARY KEY CHECK (charge_id ~ '^(ch|py)_[A-Za-z0-9_]+$'),
    invoice_id UUID NOT NULL REFERENCES matter_invoice(id),
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    state TEXT NOT NULL CHECK (state IN ('clearing', 'cleared', 'failed')),
    started_at TIMESTAMPTZ NOT NULL,
    settled_at TIMESTAMPTZ,
    CONSTRAINT invoice_debit_settled CHECK ((state = 'clearing') = (settled_at IS NULL))
);
CREATE INDEX invoice_debit_invoice ON invoice_debit (invoice_id);

-- Migration: 20261226150000_create_working_log.sql
-- Append-only, firm-internal session log per Project, read newest first.
CREATE TABLE working_log (
    id UUID PRIMARY KEY,
    sequence BIGINT GENERATED ALWAYS AS IDENTITY NOT NULL,
    project_id UUID NOT NULL REFERENCES project(id),
    author_person_id UUID REFERENCES person(id),
    body TEXT NOT NULL CHECK (length(btrim(body)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX working_log_project_order ON working_log (project_id, created_at DESC, sequence DESC);

CREATE FUNCTION reject_working_log_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND NEW.id IS NOT DISTINCT FROM OLD.id
       AND NEW.sequence IS NOT DISTINCT FROM OLD.sequence
       AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
       AND NEW.body IS NOT DISTINCT FROM OLD.body
       AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
       AND OLD.author_person_id IS NOT NULL
       AND NEW.author_person_id IS NOT NULL
       AND current_setting('navigator.merging_person', true) = OLD.author_person_id::text
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Working log entries are append-only and cannot be edited or deleted';
END;
$$;
CREATE TRIGGER working_log_immutable
    BEFORE UPDATE OR DELETE ON working_log
    FOR EACH ROW EXECUTE FUNCTION reject_working_log_mutation();

-- Migration: 20261226160000_preserve_explicit_relationship_attribution.sql
CREATE OR REPLACE FUNCTION attribute_project_relationship() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.firm_id IS NOT NULL THEN
        RETURN NEW;
    END IF;
    SELECT l.actor_person_id, l.project_id, p.firm_id
    INTO NEW.actor_person_id, NEW.project_id, NEW.firm_id
    FROM relationship_log l
    JOIN project p ON p.id = l.project_id
    WHERE l.id::text = NEW.source_id #>> '{}'
      AND l.subject_type = 'project' AND l.subject_id = l.project_id
      AND l.action = 'adversity_recorded'
    FOR SHARE OF p;
    RETURN NEW;
END
$$;

-- Migration: 20261226170000_docusign_contacts.sql
CREATE TABLE docusign_contact (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    docusign_account_id TEXT NOT NULL,
    -- No foreign key: the link outlives a deleted Person so the next sync can remove the contact.
    person_id UUID NOT NULL,
    contact_id TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (firm_id, docusign_account_id, person_id),
    UNIQUE (firm_id, docusign_account_id, contact_id)
);
