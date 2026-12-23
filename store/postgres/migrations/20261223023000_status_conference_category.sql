-- A status conference is a court date of its own, not a hearing.
ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_category_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_category_check CHECK (category IN ('court', 'hearing', 'discovery', 'internal', 'tickler', 'trial_day', 'deposition', 'conference', 'consult', 'call', 'status_conference'));
