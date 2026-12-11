-- An optional Firm policy for new staff grants. The primary Person email is
-- authoritative, including when an operator looked up a Person by an alias.
ALTER TABLE firm ADD COLUMN approved_staff_email_domain TEXT
    CONSTRAINT firm_approved_staff_email_domain_format CHECK (
        approved_staff_email_domain ~ '^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$'
        AND length(approved_staff_email_domain) <= 253
    );

CREATE FUNCTION enforce_firm_staff_email_domain() RETURNS trigger LANGUAGE plpgsql AS $$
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
    SELECT approved_staff_email_domain INTO approved_domain FROM firm WHERE id = owning_firm FOR SHARE;

    IF approved_domain IS NOT NULL AND (
        primary_email IS NULL OR primary_email !~ '^[^@[:space:]]+@[^@[:space:]]+$'
        OR lower(split_part(primary_email, '@', 2)) <> approved_domain
    ) THEN
        RAISE check_violation USING
            CONSTRAINT = 'firm_approved_staff_email_domain',
            MESSAGE = 'Staff grants require a primary email on the Firm''s approved domain';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER firm_staff_email_domain_insert BEFORE INSERT ON person_firm_role
    FOR EACH ROW EXECUTE FUNCTION enforce_firm_staff_email_domain();

CREATE TRIGGER firm_staff_email_domain_update BEFORE UPDATE ON person_firm_role
    FOR EACH ROW WHEN (
        (OLD.person_id, OLD.firm_id, OLD.membership) IS DISTINCT FROM (NEW.person_id, NEW.firm_id, NEW.membership)
        OR (NOT OLD.is_dri AND NEW.is_dri)
    ) EXECUTE FUNCTION enforce_firm_staff_email_domain();

CREATE TRIGGER project_staff_email_domain_insert BEFORE INSERT ON person_project_role
    FOR EACH ROW WHEN (NEW.participation IN ('clerk', 'lawyer', 'admin', 'owner'))
    EXECUTE FUNCTION enforce_firm_staff_email_domain();

CREATE TRIGGER project_staff_email_domain_update BEFORE UPDATE ON person_project_role
    FOR EACH ROW WHEN (
        NEW.participation IN ('clerk', 'lawyer', 'admin', 'owner')
        AND (
            (OLD.person_id, OLD.project_id, OLD.participation) IS DISTINCT FROM
                (NEW.person_id, NEW.project_id, NEW.participation)
            OR (NOT OLD.is_lawyer_dri AND NEW.is_lawyer_dri)
        )
    ) EXECUTE FUNCTION enforce_firm_staff_email_domain();
