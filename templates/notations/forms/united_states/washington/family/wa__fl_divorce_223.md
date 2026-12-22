---
kind: filing
title: "Motion for Temporary Family Law Order and Restraining Order"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/?fa=forms.contribute&formID=13
last_downloaded_at: 2026-12-21T22:35:05Z
revision: 2025-07
confidential: true
public_preview: false
output: form
form: wa__fl_divorce_223
questionnaire:
  BEGIN:
    _: custom_text__county
  custom_text__county:
    _: custom_text__case_number
  custom_text__case_number:
    _: person__petitioner
  person__petitioner:
    _: person__respondent
  person__respondent:
    _: person__item_1_moving_person
  person__item_1_moving_person:
    _: custom_yes_no__item_2_children_included
  custom_yes_no__item_2_children_included:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_1_moving_person: "Who makes the temporary order motion?"
  item_2_children_included: "Does the requested order include children under 18?"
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
