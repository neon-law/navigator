---
kind: filing
title: Family Court Cover Sheet (Clark County)
respondent_type: person
jurisdiction: NV
origin_url: "https://www.clarkcountycourts.us/res/clerk/civil-criminal-library/Legal_Forms2/PDF/\
last_downloaded_at: 2026-12-21T22:35:21Z
  District%20Court%20Family%20Cover%20Sheet.pdf"
revision: 2019-03
confidential: true
output: form
form: nv__clark_family_court_cover_sheet
questionnaire:
  BEGIN:
    _: person__client
  person__client:
    _: custom_datetime__client_birth_date
  custom_datetime__client_birth_date:
    _: person__spouse
  person__spouse:
    _: custom_datetime__spouse_birth_date
  custom_datetime__spouse_birth_date:
    _: custom_single_choice__case_type
  custom_single_choice__case_type:
    _: people__children
  people__children:
    _: custom_yes_no__prior_family_case
  custom_yes_no__prior_family_case:
    _: END
  END: {}
choices:
  case_type:
    divorce_no_children: Divorce, no minor children
    divorce_with_children: Divorce, with minor children
    joint_petition_no_children: Joint petition, no minor children
    joint_petition_with_children: Joint petition, with minor children
prompts:
  client_birth_date: What is your date of birth?
  spouse_birth_date: What is your spouse's date of birth, if you know it?
  case_type: >-
    Which kind of case is this? (A joint petition is filed by both spouses together; a divorce complaint is filed by one
    spouse against the other. The attorney confirms the case type with you.)
  children: >-
    List each child of the marriage under 18, one per row, with the child's full legal name. (Leave the list empty if
    there are none.)
  prior_family_case: >-
    Has your family had any other case, current or past, in the Clark County Family Court or Juvenile Court?
workflow:
  BEGIN:
    intake_submitted: intake_persisted__client
  intake_persisted__client:
    cover_sheet_rendered: lawyer_review
  lawyer_review:
    approved: generate_pdf__family_court_cover_sheet_pdf
    rejected: END
  generate_pdf__family_court_cover_sheet_pdf:
    pdf_persisted: filing__eighth_judicial_district_court
  filing__eighth_judicial_district_court:
    filed: END
  END: {}
---

This Nevada engagement prepares the Family Court Cover Sheet that opens a family case in the Eighth Judicial District
Court, Family Division, in Clark County. NRS 3.275 requires the cover sheet, and the clerk uses it for statistics; it is
not evidence and does not take the place of the complaint or joint petition it accompanies.

The cover sheet names both spouses with their mailing addresses, telephone numbers, dates of birth, and email addresses,
marks the case type, and lists each minor child of the marriage. It also asks whether the family has any other case,
current or past, in the Clark County Family Court or Juvenile Court.

Your answers above are the same answers your divorce intake collects, so you give them once. They are placed onto the
court's own official blank, and a licensed attorney reviews the **filled cover sheet** before anything is filed. Nothing
reaches the courthouse unreviewed. The attorney blocks, any child's birth date the intake did not collect, the printed
name, and the date are completed at review, and the firm files the cover sheet with the opening papers.
