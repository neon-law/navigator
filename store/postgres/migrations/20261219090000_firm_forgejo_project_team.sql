-- The Firm's selected-repository read team on its Forgejo organization: the team that
-- holds the Firm's active Project repositories. Members on the Firm's approved email
-- domain are kept in it nightly. NULL until an Admin records the team.
ALTER TABLE firm_forgejo_organization ADD COLUMN project_team_id BIGINT CHECK (project_team_id > 0);
