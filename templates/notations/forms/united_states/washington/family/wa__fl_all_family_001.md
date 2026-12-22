---
kind: filing
title: "Confidential Information (CIF)"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/FL%20All%20Family%20001%20Confidential%20Info%20Form_2026_01.pdf
last_downloaded_at: 2026-12-21T22:35:10Z
revision: 2026-01
confidential: true
public_preview: false
output: form
form: wa__fl_all_family_001
questionnaire:
  BEGIN:
    _: custom_text__county
  custom_text__county:
    _: custom_text__case_number
  custom_text__case_number:
    _: person__item_1_preparer
  person__item_1_preparer:
    _: custom_yes_no__item_2_order_no
  custom_yes_no__item_2_order_no:
    _: custom_yes_no__item_2_order_yes
  custom_yes_no__item_2_order_yes:
    _: person__item_2_protected_person
  person__item_2_protected_person:
    _: custom_yes_no__item_3_privacy_no
  custom_yes_no__item_3_privacy_no:
    _: custom_yes_no__item_3_privacy_yes
  custom_yes_no__item_3_privacy_yes:
    _: custom_text__item_3_privacy_reason
  custom_text__item_3_privacy_reason:
    _: person__item_4_party
  person__item_4_party:
    _: custom_datetime__item_4_date_of_birth
  custom_datetime__item_4_date_of_birth:
    _: address__item_4_mailing
  address__item_4_mailing:
    _: custom_yes_no__item_4_home_same
  custom_yes_no__item_4_home_same:
    _: custom_yes_no__item_4_home_listed
  custom_yes_no__item_4_home_listed:
    _: address__item_4_residence
  address__item_4_residence:
    _: person__item_4_contact
  person__item_4_contact:
    _: custom_phone__item_4_phone
  custom_phone__item_4_phone:
    _: person__item_5_party
  person__item_5_party:
    _: custom_datetime__item_5_date_of_birth
  custom_datetime__item_5_date_of_birth:
    _: address__item_5_mailing
  address__item_5_mailing:
    _: custom_yes_no__item_5_home_same
  custom_yes_no__item_5_home_same:
    _: custom_yes_no__item_5_home_listed
  custom_yes_no__item_5_home_listed:
    _: address__item_5_residence
  address__item_5_residence:
    _: person__item_5_contact
  person__item_5_contact:
    _: custom_phone__item_5_phone
  custom_phone__item_5_phone:
    _: custom_text__item_5_unavailable_explanation
  custom_text__item_5_unavailable_explanation:
    _: custom_yes_no__item_4_petitioner
  custom_yes_no__item_4_petitioner:
    _: custom_yes_no__item_4_respondent
  custom_yes_no__item_4_respondent:
    _: custom_yes_no__item_5_petitioner
  custom_yes_no__item_5_petitioner:
    _: custom_yes_no__item_5_respondent
  custom_yes_no__item_5_respondent:
    _: custom_single_choice__item_4_residence_basis
  custom_single_choice__item_4_residence_basis:
    _: custom_single_choice__item_4_mailing_type
  custom_single_choice__item_4_mailing_type:
    _: custom_yes_no__item_4_care_of_approved
  custom_yes_no__item_4_care_of_approved:
    _: custom_single_choice__item_5_residence_basis
  custom_single_choice__item_5_residence_basis:
    _: custom_single_choice__item_5_mailing_type
  custom_single_choice__item_5_mailing_type:
    _: custom_yes_no__item_5_care_of_approved
  custom_yes_no__item_5_care_of_approved:
    _: END
  END: {}
prompts:
  county: "Which Superior Court county is listed?"
  case_number: "What is the assigned case number?"
  item_1_preparer: "Who is completing the form?"
  item_2_order_no: "Is there no current restraining or protection order?"
  item_2_order_yes: "Is there a current restraining or protection order?"
  item_2_protected_person: "Who does that order protect?"
  item_3_privacy_no: "Is confidential-address protection unnecessary?"
  item_3_privacy_yes: "Is confidential-address protection requested?"
  item_3_privacy_reason: "What accurate facts support the request for confidentiality?"
  item_4_party: "Which person is item 4 about?"
  item_4_date_of_birth: "What is the date of birth in item 4?"
  item_4_mailing: "What approved mailing address belongs in item 4?"
  item_4_home_same: "Is the home address the same as the mailing address?"
  item_4_home_listed: "Is a distinct residence listed below?"
  item_4_residence: "What home address belongs in item 4?"
  item_4_contact: "What email address belongs in item 4?"
  item_4_phone: "What phone number belongs in item 4?"
  item_5_party: "Which person is item 5 about?"
  item_5_date_of_birth: "What is the date of birth in item 5?"
  item_5_mailing: "What approved mailing address belongs in item 5?"
  item_5_home_same: "Is the home address the same as the mailing address?"
  item_5_home_listed: "Is a distinct residence listed below?"
  item_5_residence: "What home address belongs in item 5?"
  item_5_contact: "What email address belongs in item 5?"
  item_5_phone: "What phone number belongs in item 5?"
  item_5_unavailable_explanation: "Why is the other party’s information unavailable?"
  item_4_petitioner: "Is the person in item 4 the Petitioner?"
  item_4_respondent: "Is the person in item 4 the Respondent?"
  item_5_petitioner: "Is the person in item 5 the Petitioner?"
  item_5_respondent: "Is the person in item 5 the Respondent?"
  item_4_residence_basis: "What is the confirmed relationship between the home and mailing addresses?"
  item_4_mailing_type: "What type of mailing address is approved?"
  item_4_care_of_approved: "Has the lawyer approved the office care-of mailing address?"
  item_5_residence_basis: "What is the confirmed relationship between the home and mailing addresses?"
  item_5_mailing_type: "What type of mailing address is approved?"
  item_5_care_of_approved: "Has the lawyer approved the office care-of mailing address?"
choices:
  item_4_residence_basis:
    same_as_mailing: "Same as the mailing address"
    separate: "Separate residence"
    no_fixed_residence: "No fixed residence"
  item_4_mailing_type:
    ordinary: "Regular mailing address"
    care_of_office: "Lawyer’s office care-of address"
  item_5_residence_basis:
    same_as_mailing: "Same as the mailing address"
    separate: "Separate residence"
    no_fixed_residence: "No fixed residence"
  item_5_mailing_type:
    ordinary: "Regular mailing address"
    care_of_office: "Lawyer’s office care-of address"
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
