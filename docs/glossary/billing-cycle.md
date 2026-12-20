---
title: "Billing Cycle"
description: "When a Project's time is invoiced: monthly or every two weeks, from the day its engagement starts."
---

A **Billing Cycle** says when a [Project](project.md)'s time is invoiced: monthly, or every two weeks, counted from the
day its engagement starts. A monthly cycle that starts on the 3rd runs from the 3rd to the 2nd of the next month, and
its invoice is due on the 3rd; a start day the month does not have falls on that month's last day. A Project with no
cycle of its own bills monthly from the 1st.

Code: `store::billing_cycles::Cycle`, `store::billing_cycles::for_projects`.

A lawyer sets each matter's cycle in Billing Settings. The cycle schedules nothing by itself: it tells the billing pages
which period is open and when each matter's invoice is due, and invoices are still generated from the matter's Finances
tab.

The table is `project_billing_cycle`.
