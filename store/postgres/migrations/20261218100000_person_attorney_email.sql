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
