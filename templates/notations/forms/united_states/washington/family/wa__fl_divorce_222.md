---
kind: filing
title: "Immediate Restraining Order and Hearing Notice"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/?fa=forms.contribute&formID=13
last_downloaded_at: 2026-12-21T22:35:04Z
revision: 2024-01
confidential: true
public_preview: false
output: form
form: wa__fl_divorce_222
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
    _: custom_datetime__item_2_hearing_date
  custom_datetime__item_2_hearing_date:
    _: custom_text__item_2_hearing_time
  custom_text__item_2_hearing_time:
    _: address__item_2_court_address
  address__item_2_court_address:
    _: custom_text__item_2_hearing_department
  custom_text__item_2_hearing_department:
    _: custom_text__item_2_hearing_calendar
  custom_text__item_2_hearing_calendar:
    _: person__item_3_restrained_person
  person__item_3_restrained_person:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_2_hearing_date: "What hearing date did the court provide?"
  item_2_hearing_time: "What hearing time did the court provide?"
  item_2_court_address: "What court address appears on the hearing notice?"
  item_2_hearing_department: "What room or department did the court assign?"
  item_2_hearing_calendar: "What calendar or judicial officer did the court assign?"
  item_3_restrained_person: "Who is named in item 3 as the restrained person?"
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
