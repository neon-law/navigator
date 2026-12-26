-- A Jurisdiction narrows from a state or country through county or district and court to one courthouse.
-- The narrower rows name a parent; only a courthouse carries a street address and a point.
ALTER TABLE jurisdiction DROP CONSTRAINT jurisdiction_type_closed;
ALTER TABLE jurisdiction ADD COLUMN parent_id UUID REFERENCES jurisdiction(id);
ALTER TABLE jurisdiction ADD COLUMN address_lines TEXT[] NOT NULL DEFAULT '{}';
ALTER TABLE jurisdiction ADD COLUMN longitude DOUBLE PRECISION;
ALTER TABLE jurisdiction ADD COLUMN latitude DOUBLE PRECISION;
ALTER TABLE jurisdiction ADD CONSTRAINT jurisdiction_type_closed CHECK (jurisdiction_type IN ('state', 'country', 'global', 'county', 'district', 'court', 'courthouse'));
ALTER TABLE jurisdiction ADD CONSTRAINT jurisdiction_parent_by_type CHECK ((jurisdiction_type IN ('state', 'country', 'global')) = (parent_id IS NULL));
ALTER TABLE jurisdiction ADD CONSTRAINT jurisdiction_place_by_type CHECK ((jurisdiction_type = 'courthouse' AND cardinality(address_lines) > 0 AND longitude BETWEEN -180 AND 180 AND latitude BETWEEN -90 AND 90 AND longitude IS NOT NULL AND latitude IS NOT NULL) OR (jurisdiction_type <> 'courthouse' AND cardinality(address_lines) = 0 AND longitude IS NULL AND latitude IS NULL));
CREATE INDEX jurisdiction_parent ON jurisdiction (parent_id);

-- The state, country, or Global row whose law a Jurisdiction sits under: itself, or its outermost parent.
CREATE FUNCTION jurisdiction_governing(narrow UUID) RETURNS UUID LANGUAGE sql STABLE AS $$
    WITH RECURSIVE line AS (
        SELECT id, parent_id FROM jurisdiction WHERE id = narrow
        UNION
        SELECT j.id, j.parent_id FROM jurisdiction j JOIN line ON j.id = line.parent_id
    )
    SELECT id FROM line WHERE parent_id IS NULL
$$;
