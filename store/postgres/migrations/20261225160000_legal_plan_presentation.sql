-- How a Legal Plan matter presents itself: the plan's logo, an object in the
-- public assets bucket, and the one address the Firm writes from on every
-- matter a plan pays for. Both are Firm data. See docs/legal-plans.md.
ALTER TABLE legal_plan ADD COLUMN logo_object_key TEXT;
ALTER TABLE firm ADD COLUMN plan_contact_email TEXT;
ALTER TABLE firm ADD CONSTRAINT firm_plan_contact_email_format CHECK (plan_contact_email ~ '^[a-z0-9._+-]+@([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$' AND length(plan_contact_email) <= 254);
