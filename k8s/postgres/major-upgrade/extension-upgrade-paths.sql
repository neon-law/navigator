-- Check the target's control and update files before copying the source.
SELECT set_config('navigator.rehearsal_extensions', :'source_extensions', false) IS NOT NULL AS configured \gset

DO $check$
DECLARE
    installed RECORD;
    target_version TEXT;
BEGIN
    FOR installed IN
        SELECT key AS name, value AS version
        FROM jsonb_each_text(current_setting('navigator.rehearsal_extensions')::jsonb)
        ORDER BY key
    LOOP
        SELECT default_version INTO target_version
        FROM pg_available_extensions
        WHERE name = installed.name;

        IF target_version IS NULL THEN
            RAISE EXCEPTION 'Target image does not ship extension % (source version %)', installed.name, installed.version;
        END IF;
        IF target_version <> installed.version AND NOT EXISTS (
            SELECT FROM pg_extension_update_paths(installed.name)
            WHERE source = installed.version AND target = target_version AND path IS NOT NULL
        ) THEN
            RAISE EXCEPTION 'Extension % has no update path from source version % to target version %',
                installed.name, installed.version, target_version;
        END IF;
    END LOOP;
END
$check$;
