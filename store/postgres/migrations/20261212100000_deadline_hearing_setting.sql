ALTER TABLE project_deadlines DROP CONSTRAINT project_deadlines_authority_kind_check;
ALTER TABLE project_deadlines ADD CONSTRAINT project_deadlines_authority_kind_check CHECK (authority_kind IN ('statute','court_rule','case_law','court_order','court_setting','contract','internal'));
