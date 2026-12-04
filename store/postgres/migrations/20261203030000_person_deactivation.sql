-- A firm deactivates a person who has left it, such as a former employee (Waleed, 2026-12-02). The record and all of
-- its history stay: time, documents, tasks, events and audit rows keep naming the person. Deactivation only stops the
-- person from acting or being chosen: they cannot sign in, every session they hold ends at once, and the people lists
-- and person pickers leave them out. It can be undone; each deactivation and reactivation is journaled.
ALTER TABLE person ADD COLUMN deactivated_at TIMESTAMPTZ;
ALTER TABLE person ADD COLUMN deactivated_by UUID REFERENCES person(id);
ALTER TABLE person ADD CONSTRAINT person_deactivation_pair CHECK ((deactivated_at IS NULL) = (deactivated_by IS NULL));

-- Deactivating ends the person's sessions the same way a role or admission change does.
CREATE TRIGGER revoke_deactivated_person_sessions
BEFORE UPDATE OF deactivated_at ON person
FOR EACH ROW WHEN (OLD.deactivated_at IS DISTINCT FROM NEW.deactivated_at)
EXECUTE FUNCTION revoke_changed_person_sessions();

CREATE TABLE person_deactivation_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    person_id UUID NOT NULL REFERENCES person(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    event_kind TEXT NOT NULL CHECK (event_kind IN ('deactivated', 'reactivated')),
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX person_deactivation_events_person ON person_deactivation_events (person_id, occurred_at);
