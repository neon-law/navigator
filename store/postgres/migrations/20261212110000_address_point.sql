ALTER TABLE address ADD COLUMN point geometry(Point, 4326);
ALTER TABLE address ADD CONSTRAINT address_point_wgs84 CHECK (
    NOT ST_IsEmpty(point) AND ST_X(point) BETWEEN -180 AND 180 AND ST_Y(point) BETWEEN -90 AND 90
);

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
