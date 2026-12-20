---
title: Expense Category
description: An Expense Category groups matter expenses by the service or charge they cover.
---

An Expense Category identifies what a matter expense paid for. A [Receipt Document](receipt-document.md) records it as
one of `court_filing_fee`, `e_filing_service_fee`, `deposition_and_court_reporter`, `transcript`,
`certified_mail_and_postage`, `process_service`, `copies`, `travel`, `mileage`, `expert_fees`, `records_retrieval`,
`ai_model_usage`, or `other`. `ai_model_usage` is a [Matter Workspace](matter-workspace.md)'s model usage passed through
at the provider's price.

Code: `model::documents::ExpenseCategory`.
