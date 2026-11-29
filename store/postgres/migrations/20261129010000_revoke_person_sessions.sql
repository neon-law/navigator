ALTER TABLE person ADD COLUMN sessions_revoked_at timestamptz;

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
