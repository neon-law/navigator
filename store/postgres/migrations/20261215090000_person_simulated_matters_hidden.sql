-- A person's own choice, from their profile on a simulated-matters deployment: keep its demo matters out of their own
-- Slack and Google Calendar. When true there, they get no Project Calendar access, no event invitation, and no Project
-- Slack channel membership. Off by default, and ignored on a deployment over real matters.
ALTER TABLE person ADD COLUMN simulated_matters_hidden BOOLEAN NOT NULL DEFAULT false;
