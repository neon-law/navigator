---
kind: filing
title: "Notice of Hearing"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/FL%20All%20Family%20185%20Notice%20of%20Hearing%20%282%29.pdf
last_downloaded_at: 2026-12-21T22:35:15Z
revision: 2016-05
confidential: true
public_preview: false
output: form
form: wa__fl_all_family_185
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
    _: custom_text__item_3_hearing_purpose
  custom_text__item_3_hearing_purpose:
    _: address__item_service_mailing
  address__item_service_mailing:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_2_hearing_date: "What date did the court give for the hearing?"
  item_2_hearing_time: "What time did the court give for the hearing?"
  item_2_court_address: "What address did the court list for the hearing?"
  item_2_hearing_department: "Which room or department is listed?"
  item_2_hearing_calendar: "What calendar or judicial officer is listed?"
  item_3_hearing_purpose: "What will the hearing address?"
  item_service_mailing: "What approved service address may the recipient use?"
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
