---
kind: filing
title: Nevada LLC Formation
description: "Prepare Nevada Articles of Organization for a new limited liability company."
respondent_type: person_and_entity
jurisdiction: NV
origin_url: https://www.nvsos.gov/businesses/commercial-recordings/forms-fees/all-business-forms
confidential: false
start_path: /notations/nevada-llc-formation/start
output: form
form: nv__llc_formation
questionnaire:
  BEGIN:
    _: person__client
  person__client:
    _: entity__company
  entity__company:
    _: person__registered_agent
  person__registered_agent:
    _: custom_single_choice__management_structure
  custom_single_choice__management_structure:
    _: people__managing_members
  people__managing_members:
    _: custom_datetime__formation_date
  custom_datetime__formation_date:
    _: END
  END: {}
prompts:
  client_name: What is the client's full legal name?
  entity_name: What is the legal name of your LLC?
  registered_agent: Who is the registered agent?
  management_structure: How will the company be managed?
  formation_date: When was the formation date?
choices:
  management_structure:
    members: Managed by its members — the owners
    managers: Managed by appointed managers
workflow:
  BEGIN:
    intake_submitted: intake_persisted__organizer
  intake_persisted__organizer:
    articles_rendered: lawyer_review
  lawyer_review:
    approved: generate_pdf__articles_pdf
    rejected: END
  generate_pdf__articles_pdf:
    pdf_persisted: sent_for_signature__pending
  sent_for_signature__pending:
    signature_received: filing__nv_sos
    signature_declined: END
  filing__nv_sos:
    filed: END
  END: {}
---

You may prepare and download your own draft Articles of Organization. You decide when to sign and file. Self-service
provides document preparation. Legal advice from Neon Law requires an active retainer for this matter.

If you request lawyer review, Neon Law will present the scope and fee for your final approval before charging you. The
following terms apply if you and Neon Law enter a Nevada entity formation engagement (the "Engagement") to form
`{{entity__company.name}}`, a Nevada limited-liability company, for `{{person__client.name}}` (the "Organizer"). The
Engagement covers the Articles of Organization, the Initial List of Managers or Managing Members, and the State Business
License application filed with the Nevada Secretary of State, together with the company's registered agent of record,
`{{person__registered_agent.name}}`.

Fees for this Engagement are set in the separate signed fee agreement between you and the Firm, which controls the fee;
Nevada Secretary of State filing fees and the State Business License fee are passed through at cost.

The company will be `{{custom_single_choice__management_structure}}`-managed. Its managers or managing members are:

`{{people__managing_members}}`

The first person listed signs the Articles of Organization as the Organizer. The Organizer asked that the company be
organized effective `{{custom_datetime__formation_date}}`. Confirmations and the official records returned by the
Secretary of State are sent to the Organizer at `{{person__client.email}}`.

Within an active Engagement that covers filing, a licensed Neon Law attorney reviews the filled packet before the
Organizer signs. After the Firm countersigns, Neon Law files the packet with the Nevada Secretary of State and returns
the stamped formation record.

{{client.signature}}

{{client.date}}

{{firm.signature}}

{{firm.date}}
