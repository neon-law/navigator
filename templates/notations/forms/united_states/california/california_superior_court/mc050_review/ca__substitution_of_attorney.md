---
kind: filing
title: Substitution of Attorney—Civil (Without Court Order)
respondent_type: person
jurisdiction: CA
origin_url: https://www.courts.ca.gov/documents/mc050.pdf
last_downloaded_at: 2026-12-21T22:35:19Z
confidential: true
output: form
form: ca__substitution_of_attorney
revision: 2009-01
signers:
  - role: client
    routing_order: 1
  - role: former_attorney
    delivery: emailed
    routing_order: 2
  - role: firm
    delivery: emailed
    routing_order: 3
questionnaire:
  BEGIN:
    _: person__client
  person__client:
    _: custom_single_choice__former_representation
  custom_single_choice__former_representation:
    attorney: person__former_attorney
    _: person__firm
  person__former_attorney:
    _: custom_single_choice__former_counsel_consents
  custom_single_choice__former_counsel_consents:
    _: person__firm
  person__firm:
    _: custom_text__attorney_caption
  custom_text__attorney_caption:
    _: entity__incoming_firm
  entity__incoming_firm:
    _: custom_text__attorney_street
  custom_text__attorney_street:
    _: custom_text__attorney_city
  custom_text__attorney_city:
    _: custom_phone__attorney_phone
  custom_phone__attorney_phone:
    _: custom_text__county
  custom_text__county:
    _: custom_text__court_street
  custom_text__court_street:
    _: custom_text__court_mail
  custom_text__court_mail:
    _: custom_text__court_city
  custom_text__court_city:
    _: custom_text__branch
  custom_text__branch:
    _: custom_text__caption
  custom_text__caption:
    _: custom_text__case_number
  custom_text__case_number:
    _: custom_text__bar_number
  custom_text__bar_number:
    _: custom_text__firm_address
  custom_text__firm_address:
    _: custom_single_choice__party_role
  custom_single_choice__party_role:
    other: custom_text__other_role
    _: END
  custom_text__other_role:
    _: END
  END: {}
prompts:
  former_representation: How was the party represented before this substitution?
  former_counsel_consents: Does the former attorney consent to the substitution?
  attorney_caption: What incoming attorney name and bar number go in the caption?
  incoming_firm: What is the incoming law firm’s name?
  attorney_street: What is the incoming attorney’s street address?
  attorney_city: What city, state and ZIP code complete that address?
  attorney_phone: What is the incoming attorney’s telephone number?
  county: Which county is the trial court in?
  court_street: What is the court’s street address?
  court_mail: What is the court’s mailing address?
  court_city: What are the court’s city and ZIP code?
  branch: What is the court branch?
  caption: What is the case name as filed?
  case_number: What is the superior court case number?
  bar_number: What is the incoming attorney’s State Bar number?
  firm_address: What firm name and full address appear in item 2?
  party_role: Which party is changing attorneys?
  other_role: If you selected Other, what is the party’s role?
choices:
  former_counsel_consents:
    "1": Former counsel consents
    "Off": Leave the consent box blank
  former_representation:
    attorney: Attorney
    self: Party represented self
  party_role:
    plaintiff: Plaintiff
    defendant: Defendant
    petitioner: Petitioner
    respondent: Respondent
    other: Other
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    approved: generate_pdf__substitution_pdf
    changes_requested: reask__draft
  reask__draft:
    resubmitted: lawyer_review
  generate_pdf__substitution_pdf:
    pdf_persisted: sent_for_signature__pending
  sent_for_signature__pending:
    signature_received: END
    signature_declined: END
  END: {}
---

Use MC-050 when one attorney replaces another by consent in a California superior court civil case. Verify the case
number and all three signer identities before routing. The person who serves the substitution completes the proof of
service on page two after mailing.

{{client.signature}} {{client.date}}

{{former_attorney.signature}} {{former_attorney.date}}

{{firm.signature}} {{firm.date}}
