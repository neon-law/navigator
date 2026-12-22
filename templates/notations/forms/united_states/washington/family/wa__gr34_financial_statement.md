---
kind: filing
title: "GR 34 Financial Statement (Attachment)"
respondent_type: person
jurisdiction: WA
origin_url: https://www.courts.wa.gov/forms/documents/GR%2034_0300%20Financial%20Statement%2802%29.pdf
last_downloaded_at: 2026-12-21T22:34:52Z
revision: 2011-02
confidential: true
public_preview: false
output: form
form: wa__gr34_financial_statement
questionnaire:
  BEGIN:
    _: custom_text__caption
  custom_text__caption:
    _: custom_text__case_number
  custom_text__case_number:
    _: person__item_1_applicant
  person__item_1_applicant:
    _: custom_yes_no__item_3_employed
  custom_yes_no__item_3_employed:
    _: custom_yes_no__item_3_unemployed
  custom_yes_no__item_3_unemployed:
    _: custom_usd__item_3_gross_income
  custom_usd__item_3_gross_income:
    _: custom_usd__item_3_take_home_income
  custom_usd__item_3_take_home_income:
    _: custom_usd__item_4_other_income
  custom_usd__item_4_other_income:
    _: custom_usd__item_5_cash
  custom_usd__item_5_cash:
    _: custom_usd__item_5_checking
  custom_usd__item_5_checking:
    _: custom_usd__item_5_savings
  custom_usd__item_5_savings:
    _: custom_usd__item_5_asset_total
  custom_usd__item_5_asset_total:
    _: custom_usd__item_6_housing_expense
  custom_usd__item_6_housing_expense:
    _: custom_usd__item_6_household_expenses
  custom_usd__item_6_household_expenses:
    _: custom_usd__item_7_other_expenses
  custom_usd__item_7_other_expenses:
    _: custom_usd__item_8_other_debts
  custom_usd__item_8_other_debts:
    _: custom_usd__item_3_total_income
  custom_usd__item_3_total_income:
    _: schedule__item_5_fund_access
  schedule__item_5_fund_access:
    _: END
    columns:
      - name: asset
        label: Asset
        type: text
      - name: holder
        label: Holder
        type: text
      - name: amount
        label: Confirmed amount
        type: text
      - name: accessible
        label: Accessible yes, no or unknown
        type: text
  END: {}
prompts:
  caption: "What is the case name?"
  case_number: "What is the case number?"
  item_1_applicant: "Whose approved financial statement is this?"
  item_3_employed: "Is the applicant employed?"
  item_3_unemployed: "Is the applicant unemployed?"
  item_3_gross_income: "What gross monthly pay is confirmed?"
  item_3_take_home_income: "What monthly take-home pay is confirmed?"
  item_4_other_income: "What other monthly household income is confirmed?"
  item_5_cash: "What cash on hand is confirmed?"
  item_5_checking: "What checking balance is confirmed?"
  item_5_savings: "What savings balance is confirmed?"
  item_5_asset_total: "What total household asset value is confirmed?"
  item_6_housing_expense: "What monthly rent or mortgage expense is confirmed?"
  item_6_household_expenses: "What subtotal of household expenses is confirmed?"
  item_7_other_expenses: "What subtotal of other expenses is confirmed?"
  item_8_other_debts: "What monthly debt payment subtotal is confirmed?"
  item_3_total_income: "What total monthly household income is confirmed?"
  item_5_fund_access: "Which additional funds are available, inaccessible, or unconfirmed?"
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
