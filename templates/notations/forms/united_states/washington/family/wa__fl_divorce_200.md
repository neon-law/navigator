---
kind: filing
title: "Summons: Notice About a Marriage or Domestic Partnership"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/FL%20Divorce%20200%20Summons%202026.09.pdf
last_downloaded_at: 2026-12-21T22:34:58Z
revision: 2026-09
confidential: true
public_preview: false
output: form
form: wa__fl_divorce_200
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
    _: custom_yes_no__item_end_marriage
  custom_yes_no__item_end_marriage:
    _: custom_yes_no__item_end_domestic_partnership
  custom_yes_no__item_end_domestic_partnership:
    _: custom_yes_no__item_valid_marriage
  custom_yes_no__item_valid_marriage:
    _: custom_yes_no__item_valid_domestic_partnership
  custom_yes_no__item_valid_domestic_partnership:
    _: address__item_service_mailing
  address__item_service_mailing:
    _: custom_text__item_filing_county
  custom_text__item_filing_county:
    _: address__item_filing_mailing
  address__item_filing_mailing:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_end_marriage: "Does the petition ask to end the marriage?"
  item_end_domestic_partnership: "Does it ask to end the domestic partnership?"
  item_valid_marriage: "Does it ask the court to determine if a marriage is valid?"
  item_valid_domestic_partnership: "Does it ask if the domestic partnership is valid?"
  item_service_mailing: "What approved address accepts service for the Petitioner?"
  item_filing_county: "What county is named in the filing address?"
  item_filing_mailing: "What is the clerk’s filing address?"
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
