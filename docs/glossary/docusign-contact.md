---
title: "DocuSign Contact"
description: >-
  A Firm-scoped mapping between a Navigator Person on an open Project and their entry in the Firm's DocuSign address
  book.
---

Each [Person](person.md) who participates in an open [Project](project.md) owned by a [Firm](firm.md) is mirrored one
way into that Firm's DocuSign address book with their primary email marked first as the preferred address and any
`person_mailbox` aliases listed after it. Matter metadata, documents, and CRM notes never leave Navigator.

Reconciliation tracks the DocuSign `contact_id` per Firm and DocuSign account. Edits in Navigator update the linked
entry. The next sync removes the entry after a Person's last open Project in the Firm closes, or after the Person is
deleted or merged into another. Nothing edited in DocuSign writes back; the next sync restores Navigator's record. An
existing unbound DocuSign contact or ambiguous email match is reported for review instead of silently merged or
duplicated. `navigator firm docusign-contacts sync --firm <firm-id> --dry-run` previews every planned change without
writing.

Code: `store::docusign_contacts::sync_firm_contacts`, `store::docusign_contacts::desired_contacts`.

The table is `docusign_contact`.
