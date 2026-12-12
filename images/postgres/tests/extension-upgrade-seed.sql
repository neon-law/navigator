\set ON_ERROR_STOP on
LOAD 'age';
SET search_path = ag_catalog, public;
SELECT create_graph('extension_smoke');
SELECT * FROM cypher('extension_smoke', $$ CREATE (:Place {name: 'synthetic'}) $$) AS (v agtype);
GRANT USAGE ON SCHEMA extension_smoke TO navigator_app;
GRANT SELECT ON ALL TABLES IN SCHEMA extension_smoke TO navigator_app;
CREATE TABLE public.extension_smoke (
    location geometry(Point, 4326) NOT NULL,
    embedding vector(3) NOT NULL,
    description text NOT NULL
);
INSERT INTO public.extension_smoke VALUES
    (ST_SetSRID(ST_MakePoint(-115, 36), 4326), '[1,0,0]', 'synthetic fixture');
