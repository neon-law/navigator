ALTER TABLE firm ADD COLUMN slack_project_updates BOOLEAN NOT NULL DEFAULT true;
ALTER TABLE firm ADD COLUMN slack_notation_reset BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE firm ADD COLUMN slack_profit_digest BOOLEAN NOT NULL DEFAULT false;
