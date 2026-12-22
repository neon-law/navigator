---
kind: filing
title: "Parenting Plan"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/FL%20All%20Family%20140%20Parenting%20Plan%2007.2025.pdf
last_downloaded_at: 2026-12-21T22:35:13Z
revision: 2025-07
confidential: true
public_preview: false
output: form
form: wa__fl_all_family_140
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
    _: custom_yes_no__item_1_temporary_order
  custom_yes_no__item_1_temporary_order:
    _: person__item_2_first_child
  person__item_2_first_child:
    _: person__item_2_second_child
  person__item_2_second_child:
    _: custom_text__item_4_custodian
  custom_text__item_4_custodian:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_1_temporary_order: "Is this a temporary parenting plan order?"
  item_2_first_child: "Who is the first child in item 2?"
  item_2_second_child: "Who is the second child in item 2?"
  item_4_custodian: "Which custodian does item 4 name?"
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
