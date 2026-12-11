-- Each pass holds one Person's Daily Chat Allowance for the Pacific calendar day.
CREATE TABLE daily_chat_allowance (
    id UUID PRIMARY KEY,
    person_id UUID NOT NULL REFERENCES person(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    allowance_day DATE NOT NULL,
    reserved_at TIMESTAMPTZ NOT NULL,
    reserved_micros BIGINT NOT NULL CHECK (reserved_micros > 0 AND reserved_micros <= 20000000),
    settled_micros BIGINT CHECK (settled_micros >= 0 AND settled_micros <= reserved_micros)
);
CREATE INDEX daily_chat_allowance_person_day ON daily_chat_allowance (person_id, allowance_day);
