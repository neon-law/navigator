---
kind: filing
title: "Law Enforcement and Confidential Information (LECIF)"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/
last_downloaded_at: 2026-12-21T22:35:17Z
revision: 2026-03
confidential: true
public_preview: false
output: form
form: wa__po_003
questionnaire:
  BEGIN:
    _: custom_text__county
  custom_text__county:
    _: custom_text__case_number
  custom_text__case_number:
    _: person__item_1_restrained_person
  person__item_1_restrained_person:
    _: person__item_4_protected_person
  person__item_4_protected_person:
    _: custom_datetime__item_4_protected_birth_date
  custom_datetime__item_4_protected_birth_date:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the court’s assigned case number?"
  item_1_restrained_person: "Who is the restrained person?"
  item_4_protected_person: "Who is the protected person?"
  item_4_protected_birth_date: "What is the protected person’s date of birth?"
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    approved: generate_pdf__review
    rejected: END
  generate_pdf__review:
    pdf_persisted: END
  END: {}
---

Review the original pattern form, its filled fields, and the unanswered items before signature or filing.

Keep this form and its Answers private.
