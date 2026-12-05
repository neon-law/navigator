ALTER TABLE firm ADD COLUMN mail_provider TEXT NOT NULL DEFAULT 'gmail';
ALTER TABLE firm ADD COLUMN outlook_tenant_id UUID;
ALTER TABLE firm ADD COLUMN outlook_client_id UUID;

ALTER TABLE firm ADD CONSTRAINT firm_mail_provider_configuration CHECK ((mail_provider = 'gmail' AND outlook_tenant_id IS NULL AND outlook_client_id IS NULL) OR (mail_provider = 'outlook' AND outlook_tenant_id IS NOT NULL AND outlook_client_id IS NOT NULL));
