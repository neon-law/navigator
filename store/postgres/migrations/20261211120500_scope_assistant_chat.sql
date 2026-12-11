-- A chat retains its Firm and optional Project for its entire lifetime.
ALTER TABLE assistant_chat ADD COLUMN firm_id UUID;
ALTER TABLE assistant_chat ADD COLUMN project_id UUID;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_firm FOREIGN KEY (firm_id) REFERENCES firm(id) ON DELETE CASCADE;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_project_firm FOREIGN KEY (project_id, firm_id) REFERENCES project(id, firm_id) ON DELETE CASCADE;
ALTER TABLE assistant_chat ADD CONSTRAINT assistant_chat_project_scope CHECK (project_id IS NULL OR firm_id IS NOT NULL);
