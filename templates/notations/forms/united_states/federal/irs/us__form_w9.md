---
kind: filing
title: Request for Taxpayer Identification Number and Certification (Form W-9)
respondent_type: person_and_entity
jurisdiction: US
origin_url: https://www.irs.gov/pub/irs-pdf/fw9.pdf
last_downloaded_at: 2026-12-21T22:35:18Z
confidential: true
public_preview: false
output: form
form: us__form_w9
questionnaire:
  BEGIN:
    _: entity__taxpayer
  entity__taxpayer:
    _: custom_single_choice__tax_classification
  custom_single_choice__tax_classification:
    llc: custom_single_choice__llc_classification
    other: custom_text__w9_other_classification
    _: custom_yes_no__foreign_owners
  custom_single_choice__llc_classification:
    _: custom_yes_no__foreign_owners
  custom_text__w9_other_classification:
    _: custom_yes_no__foreign_owners
  custom_yes_no__foreign_owners:
    _: custom_text__w9_payee_exemption
  custom_text__w9_payee_exemption:
    _: custom_text__w9_fatca_exemption
  custom_text__w9_fatca_exemption:
    _: address__taxpayer
  address__taxpayer:
    _: custom_single_choice__tin_kind
  custom_single_choice__tin_kind:
    social_security: person__certifying_taxpayer
    _: END
  person__certifying_taxpayer:
    _: END
  END: {}
prompts:
  taxpayer: Which Entity is providing this tax certification?
  tax_classification: What federal tax classification applies to the name on line 1?
  llc_classification: For an LLC with a separate tax classification, which code applies?
  w9_other_classification: If Other is selected, what classification belongs on line 3a?
  foreign_owners: Does the special foreign ownership question on line 3b apply?
  w9_payee_exemption: What exempt payee code applies, if any?
  w9_fatca_exemption: What FATCA reporting exemption code applies, if any?
  tin_kind: Which taxpayer identification number is certified?
  certifying_taxpayer: Who is certifying a personal taxpayer identification number?
choices:
  tax_classification:
    individual: Individual or sole proprietor
    c_corporation: C corporation
    s_corporation: S corporation
    partnership: Partnership
    trust_estate: Trust or estate
    llc: Limited liability company with a separate tax classification
    other: Other
  llc_classification:
    c: C corporation
    s: S corporation
    p: Partnership
  tin_kind:
    employer: Employer identification number on the Entity record
    social_security: Social Security number
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    approved: generate_pdf__w9_pdf
    rejected: END
  generate_pdf__w9_pdf:
    pdf_persisted: END
  END: {}
---

Review the taxpayer’s name, classification, mailing address, exemptions and identification number against the Entity
record and approved answers. The taxpayer signs and dates the certification before it goes to the requester.
