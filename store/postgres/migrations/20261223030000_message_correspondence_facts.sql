-- Dates and case numbers read from an inbound email when it is ingested.
ALTER TABLE message ADD COLUMN correspondence_facts JSONB;
