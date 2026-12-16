-- Run in each database after a major upgrade, as the bootstrap superuser,
-- before any graph query: bring the shipped extensions to the image's
-- versions, then let Apache AGE remap its graph namespaces from the backup
-- relation that `age-prepare-major.sql` left. The remap drops that relation.
\set ON_ERROR_STOP on
DO $$
DECLARE shipped RECORD;
BEGIN
    FOR shipped IN
        SELECT name, default_version
        FROM pg_available_extensions
        WHERE name IN ('age', 'vector', 'postgis')
          AND installed_version IS DISTINCT FROM default_version
          AND installed_version IS NOT NULL
        ORDER BY name
    LOOP
        EXECUTE format('ALTER EXTENSION %I UPDATE TO %L', shipped.name, shipped.default_version);
    END LOOP;
    IF to_regclass('public._age_pg_upgrade_backup') IS NOT NULL THEN
        PERFORM ag_catalog.age_finish_pg_upgrade();
    END IF;
END;
$$;
