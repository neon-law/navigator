-- A mailbox is a receiving boundary inside a Firm. A null mailbox_id is the
-- ordinary Firm Inbox. Trust comes from the admitted delivery path.
CREATE TABLE inbox_mailbox (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL REFERENCES firm(id),
    address TEXT NOT NULL CHECK (address = lower(address) AND length(address) BETWEEN 3 AND 320),
    owner_person_id UUID REFERENCES person(id),
    receiving_route TEXT UNIQUE,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (id, firm_id),
    UNIQUE (firm_id, address, owner_person_id),
    CHECK ((owner_person_id IS NOT NULL) <> (receiving_route IS NOT NULL))
);

ALTER TABLE inbox_conversation ADD COLUMN mailbox_id UUID;
ALTER TABLE inbox_conversation ADD COLUMN requires_mailbox BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD CONSTRAINT inbox_conversation_mailbox_firm FOREIGN KEY (mailbox_id, firm_id) REFERENCES inbox_mailbox(id, firm_id);
CREATE UNIQUE INDEX inbox_conversation_mailbox_identity ON inbox_conversation(id, mailbox_id);
CREATE INDEX inbox_conversation_mailbox ON inbox_conversation(mailbox_id)
    WHERE mailbox_id IS NOT NULL;

ALTER TABLE inbox_ingress ADD COLUMN mailbox_id UUID;
ALTER TABLE inbox_ingress ADD CONSTRAINT inbox_ingress_mailbox_firm FOREIGN KEY (mailbox_id, firm_id) REFERENCES inbox_mailbox(id, firm_id);
ALTER TABLE inbox_ingress DROP CONSTRAINT inbox_ingress_key;
CREATE UNIQUE INDEX inbox_ingress_key
    ON inbox_ingress(firm_id, channel, provider_account, provider_message_id, mailbox_id) NULLS NOT DISTINCT;

CREATE TABLE inbox_mailbox_grant (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mailbox_id UUID NOT NULL REFERENCES inbox_mailbox(id),
    person_id UUID NOT NULL REFERENCES person(id),
    conversation_id UUID,
    granted_by UUID NOT NULL REFERENCES person(id),
    granted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_by UUID REFERENCES person(id),
    revoked_at TIMESTAMPTZ,
    FOREIGN KEY (conversation_id, mailbox_id) REFERENCES inbox_conversation(id, mailbox_id),
    CHECK ((revoked_by IS NULL) = (revoked_at IS NULL))
);
CREATE UNIQUE INDEX inbox_mailbox_grant_active
    ON inbox_mailbox_grant(mailbox_id, person_id, conversation_id) NULLS NOT DISTINCT
    WHERE revoked_at IS NULL;

-- Recognizable Gmail imports can be reclaimed by the current verified primary
-- mailbox owner. Unresolved Gmail imports stay out of the Firm Inbox.
DO $$
BEGIN
    UPDATE inbox_conversation c
    SET requires_mailbox = true
    WHERE c.source_channel = 'email' AND EXISTS (
        SELECT 1 FROM message m WHERE m.conversation_id = c.id
          AND m.raw_storage_key LIKE 'mail/%.eml'
    );

    INSERT INTO inbox_mailbox (firm_id, address, owner_person_id)
    SELECT DISTINCT c.firm_id, lower(p.email::text), p.id
    FROM inbox_conversation c
    JOIN person p ON lower(p.email::text) = lower(c.provider_account)
    JOIN person_firm_role f ON f.firm_id = c.firm_id AND f.person_id = p.id
    WHERE c.requires_mailbox
      AND p.email_confirmed AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer')
    ON CONFLICT (firm_id, address, owner_person_id) DO NOTHING;

    UPDATE inbox_conversation c
    SET mailbox_id = b.id
    FROM inbox_mailbox b
    WHERE c.firm_id = b.firm_id AND lower(c.provider_account) = b.address
      AND c.requires_mailbox;
END $$;

CREATE FUNCTION inbox_mailbox_visible(c inbox_conversation, actor_id UUID)
RETURNS boolean LANGUAGE sql STABLE AS $$
    SELECT CASE WHEN c.mailbox_id IS NULL
        THEN NOT c.requires_mailbox
        ELSE EXISTS (
            SELECT 1 FROM inbox_mailbox b
            JOIN person_firm_role f ON f.firm_id = b.firm_id AND f.person_id = actor_id
            JOIN person p ON p.id = f.person_id
            WHERE b.id = c.mailbox_id AND p.is_admitted AND p.role IN ('owner', 'admin', 'lawyer', 'clerk')
              AND (actor_id = b.owner_person_id OR EXISTS (
                  SELECT 1 FROM inbox_mailbox_grant g
                  WHERE g.mailbox_id = b.id AND g.person_id = actor_id AND g.revoked_at IS NULL
                    AND (g.conversation_id IS NULL OR g.conversation_id = c.id)
              ))
        )
    END
$$;

ALTER TABLE inbox_conversation ADD COLUMN work_owner_person_id UUID REFERENCES person(id);
ALTER TABLE inbox_conversation ADD COLUMN receipt_tags TEXT[] NOT NULL DEFAULT '{}';
ALTER TABLE inbox_conversation ADD COLUMN receipt_tags_overridden BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD COLUMN needs_review BOOLEAN NOT NULL DEFAULT false;
ALTER TABLE inbox_conversation ADD COLUMN review_revision BIGINT NOT NULL DEFAULT 0;
ALTER TABLE inbox_conversation ADD COLUMN work_updated_by UUID REFERENCES person(id);
ALTER TABLE inbox_conversation ADD COLUMN work_updated_at TIMESTAMPTZ;
CREATE INDEX inbox_conversation_work_owner ON inbox_conversation(work_owner_person_id)
    WHERE work_owner_person_id IS NOT NULL;

ALTER TABLE message ADD COLUMN gmail_archived_at TIMESTAMPTZ;
