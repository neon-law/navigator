---
title: "Billing Cycle"
description: "Project time invoicing monthly or every two weeks from engagement start."
---

A [Project](project.md) bills [time](time-entry.md) monthly or every two weeks from engagement start. Each period ends
the day before the next begins. The [invoice](matter-invoice.md) is due when the next period starts. In a shorter month,
use the last day if the monthly start day is absent. The default is monthly from the first.

Code: `store::billing_cycles::Cycle`, `store::billing_cycles::for_projects`.

A lawyer sets the period in Billing Settings and drafts [invoices](../stripe-billing.md) from the matter's Finances tab.

The table is `project_billing_cycle`.
