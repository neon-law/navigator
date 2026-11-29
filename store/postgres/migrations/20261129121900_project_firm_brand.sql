-- Existing historical rows retain their recorded ownership until reviewed.
ALTER TABLE project ADD CONSTRAINT project_firm_brand_fk
    FOREIGN KEY (firm_id, brand) REFERENCES firm_brand (firm_id, brand_key) NOT VALID;
