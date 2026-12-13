\set ON_ERROR_STOP on
SET search_path = ag_catalog, public;
DO $check$
BEGIN
    IF (SELECT count(*) FROM pg_available_extensions
        WHERE name IN ('age','vector','postgis') AND installed_version = default_version) <> 3 THEN
        RAISE EXCEPTION 'shipped and installed extension versions differ';
    END IF;
    IF (SELECT count(*) FROM public.extension_smoke
        WHERE ST_Equals(location, ST_SetSRID(ST_MakePoint(-115, 36), 4326))
          AND to_tsvector('english', description) @@ plainto_tsquery('english', 'fixtures')) <> 1 THEN
        RAISE EXCEPTION 'spatial or full-text query changed';
    END IF;
    IF (SELECT embedding <=> '[1,0,0]' FROM public.extension_smoke) <> 0 THEN
        RAISE EXCEPTION 'vector query changed';
    END IF;
    IF (SELECT count(*) FROM cypher('extension_smoke', $$ MATCH (:Place) RETURN 1 $$) AS (n agtype)) <> 1 THEN
        RAISE EXCEPTION 'AGE query changed';
    END IF;
END
$check$;
