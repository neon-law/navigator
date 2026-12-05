ALTER TABLE firm_calendar_settings ADD COLUMN hearing_policy JSONB NOT NULL DEFAULT '{"remote_buffer_minutes":30,"in_person_buffer_minutes":60,"daily_cap":3}';
ALTER TABLE firm_calendar_settings ADD CONSTRAINT firm_calendar_hearing_policy_object CHECK (jsonb_typeof(hearing_policy) = 'object');
