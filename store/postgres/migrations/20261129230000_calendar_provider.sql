-- A Firm may select Google Calendar independently of its office suite.
-- A null selection preserves the suite policy for previously saved settings.
ALTER TABLE firm_calendar_settings ADD COLUMN calendar_provider TEXT CHECK (calendar_provider IN ('google'));
