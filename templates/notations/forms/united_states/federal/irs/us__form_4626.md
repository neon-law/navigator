---
kind: filing
title: Alternative Minimum Tax — Corporations (2025 Form 4626)
respondent_type: person_and_entity
jurisdiction: US
origin_url: https://www.irs.gov/pub/irs-prior/f4626--2025.pdf
last_downloaded_at: 2026-12-21T22:35:18Z
confidential: true
public_preview: false
output: form
form: us__form_4626
questionnaire:
  BEGIN:
    _: entity__client
  entity__client:
    _: custom_yes_no__controlled_group
  custom_yes_no__controlled_group:
    _: custom_yes_no__foreign_parented_group
  custom_yes_no__foreign_parented_group:
    _: custom_yes_no__already_applicable
  custom_yes_no__already_applicable:
    _: custom_datetime__first_year_end
  custom_datetime__first_year_end:
    _: custom_datetime__second_year_end
  custom_datetime__second_year_end:
    _: custom_datetime__third_year_end
  custom_datetime__third_year_end:
    _: schedule__part_i
  schedule__part_i:
    _: custom_usd__afs_income_total
    columns:
      - name: line
        label: Printed line number
        type: text
      - name: a
        label: Column A
        type: text
      - name: b
        label: Column B
        type: text
      - name: c
        label: Column C
        type: text
  custom_usd__afs_income_total:
    _: custom_usd__average_annual_income
  custom_usd__average_annual_income:
    _: custom_yes_no__above_threshold
  custom_yes_no__above_threshold:
    _: END
  END: {}
prompts:
  client: Which corporation and EIN are on the return?
  controlled_group: How did the tax preparer answer item A?
  foreign_parented_group: How did the tax preparer answer item B?
  already_applicable: How did the tax preparer answer item C?
  first_year_end: When did the first preceding tax year end?
  second_year_end: When did the second preceding tax year end?
  third_year_end: When did the third preceding tax year end?
  part_i: What amounts did the tax preparer approve for each Part I line and year?
  afs_income_total: What total did the tax preparer approve for line 6?
  average_annual_income: What average did the tax preparer approve for line 7?
  above_threshold: How did the tax preparer answer line 8?
workflow:
  BEGIN:
    _: lawyer_review
  lawyer_review:
    approved: generate_pdf__part_i
    rejected: END
  generate_pdf__part_i:
    pdf_persisted: END
  END: {}
---

Review the corporation’s identification, items A through C and Part I against the tax preparer’s approved answers.

When line 8 requires subsequent sections, finish those pages with the tax preparer before filing.
