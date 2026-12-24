DO $$
DECLARE
    retired CONSTANT TEXT := 'delete-your-debt';
BEGIN
    -- A domain for sale must not admit accounts, even when a Project still needs its Brand.
    UPDATE brand SET website_url = NULL, updated_at = now()
    WHERE website_url IN ('https://deleteyourdebt.com', 'https://www.deleteyourdebt.com');

    -- Retire only the unused seeded identity. Preserve ownership with linked records.
    IF EXISTS (SELECT 1 FROM brand WHERE brand_key = retired AND name = 'DeleteYourDebt.com' AND website_url IS NULL)
       AND NOT EXISTS (SELECT 1 FROM project WHERE brand = retired)
       AND NOT EXISTS (SELECT 1 FROM firm WHERE portal_theme_brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM brand_phone_number WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM brand_letterhead l JOIN brand b ON b.id = l.brand_id WHERE b.brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM post WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_handle WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_account WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM social_account_selection WHERE brand_key = retired)
       AND NOT EXISTS (SELECT 1 FROM blog_video WHERE brand_key = retired)
    THEN
        DELETE FROM firm_brand WHERE brand_key = retired;
        DELETE FROM brand WHERE brand_key = retired;
    END IF;
END $$;
