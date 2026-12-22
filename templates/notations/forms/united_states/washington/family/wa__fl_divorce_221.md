---
kind: filing
title: "Motion for Immediate Restraining Order (Ex Parte)"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/?fa=forms.contribute&formID=13
last_downloaded_at: 2026-12-21T22:35:01Z
revision: 2024-06
confidential: true
public_preview: false
output: form
form: wa__fl_divorce_221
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
    _: custom_yes_no__item_1_petitioner_moves
  custom_yes_no__item_1_petitioner_moves:
    _: custom_yes_no__item_1_respondent_moves
  custom_yes_no__item_1_respondent_moves:
    _: custom_yes_no__item_1_children_protected
  custom_yes_no__item_1_children_protected:
    _: custom_text__item_2_immediate_harm
  custom_text__item_2_immediate_harm:
    _: custom_text__item_3_notice_facts
  custom_text__item_3_notice_facts:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  petitioner: "Which Petitioner is named in the caption?"
  respondent: "Which Respondent is named in the caption?"
  item_1_petitioner_moves: "Is the person requesting the order the Petitioner?"
  item_1_respondent_moves: "Is the person requesting the order the Respondent?"
  item_1_children_protected: "Does the motion seek protection for children under 18?"
  item_2_immediate_harm: "What facts does the declarant provide about immediate harm?"
  item_3_notice_facts: "What facts does the declarant provide about advance notice?"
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
