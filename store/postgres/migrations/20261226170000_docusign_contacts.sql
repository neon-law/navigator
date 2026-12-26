CREATE TABLE docusign_contact (
    firm_id UUID NOT NULL REFERENCES firm(id) ON DELETE CASCADE,
    docusign_account_id TEXT NOT NULL,
    person_id UUID NOT NULL REFERENCES person(id) ON DELETE CASCADE,
    contact_id TEXT NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (firm_id, docusign_account_id, person_id),
    UNIQUE (firm_id, docusign_account_id, contact_id)
);
