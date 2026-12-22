---
kind: filing
title: "Superior Court Case Information Cover Sheet, Domestic"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/Domestic%20Case%20Cover%20Sheet%20Superior%20Court_202605.pdf
last_downloaded_at: 2026-12-21T22:34:57Z
revision: 2026-05
confidential: true
public_preview: false
output: form
form: wa__domestic_case_cover_sheet
questionnaire:
  BEGIN:
    _: custom_text__county
  custom_text__county:
    _: custom_text__case_number
  custom_text__case_number:
    _: custom_text__caption
  custom_text__caption:
    _: person__attorney
  person__attorney:
    _: custom_text__bar_number
  custom_text__bar_number:
    _: custom_yes_no__index_dissolution_with_children
  custom_yes_no__index_dissolution_with_children:
    _: custom_yes_no__index_dissolution_without_children
  custom_yes_no__index_dissolution_without_children:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the case number?"
  caption: "What is the case title?"
  attorney: "Which Counsel prepared the cover sheet?"
  bar_number: "What is counsel’s bar membership number?"
  index_dissolution_with_children: "Is this a dissolution of marriage with children?"
  index_dissolution_without_children: "Is this a dissolution of marriage without children?"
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
