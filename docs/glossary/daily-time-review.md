---
title: "Daily Time Review"
description: "The lawyer’s recorded Time Entries at the daily cutoff."
---

A **Daily Time Review** summarizes the [Time Entries](time-entry.md) for a work date that were recorded by 5 p.m.
Eastern. DBOS schedules one review each day, including weekends. The signed-in lawyer sees their own recorded minutes on
Billing and can add time through the regular Time Entry form. The review stays fixed when later entries are added.

Code: `store::time_review::capture`.

The table is `daily_time_review`. It records the date and cutoff, including dates with zero entries.

The table is `daily_time_review_total`. It records minutes by lawyer and Project. Billing uses the signed-in lawyer's
identity and current Project access to scope the total.
