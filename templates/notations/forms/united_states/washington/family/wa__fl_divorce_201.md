---
kind: filing
title: "Petition for Divorce (Dissolution)"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/?fa=forms.contribute&formID=13
last_downloaded_at: 2026-12-21T22:34:59Z
revision: 2023-01
confidential: true
public_preview: false
output: form
form: wa__fl_divorce_201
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
    _: custom_text__item_1_petitioner_county
  custom_text__item_1_petitioner_county:
    _: custom_text__item_1_respondent_county
  custom_text__item_1_respondent_county:
    _: custom_datetime__item_2_marriage_date
  custom_datetime__item_2_marriage_date:
    _: custom_text__item_2_marriage_location
  custom_text__item_2_marriage_location:
    _: custom_datetime__item_2_separation_date
  custom_datetime__item_2_separation_date:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_1_petitioner_county: "In what county does the Petitioner live?"
  item_1_respondent_county: "In what county does the Respondent live?"
  item_2_marriage_date: "On what date did the parties marry?"
  item_2_marriage_location: "Where did the parties marry?"
  item_2_separation_date: "When did the parties begin living separately, when applicable?"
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
