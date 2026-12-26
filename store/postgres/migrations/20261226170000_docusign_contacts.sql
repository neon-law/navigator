CREATE TABLE docusign_contact (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    docusign_account_id TEXT NOT NULL,
    -- No foreign key: the link outlives a deleted Person so the next sync can remove the contact.
    person_id UUID NOT NULL,
    contact_id TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (firm_id, docusign_account_id, person_id),
    UNIQUE (firm_id, docusign_account_id, contact_id)
);
