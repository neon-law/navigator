---
title: "Plan First Contact"
description: "A direct Legal Plan member inquiry screened for conflicts before counsel receives an unsent reply."
---

A Plan First Contact links the member's first inbound email to the [Firm](firm.md)'s [Staged
Assignment](staged-assignment.md).

Code: `store::plan_first_contacts::prepare`.

The lookup uses the [Plan Case Number](plan-case-number.md) and the member's address.

The record holds a [Conflict Check](conflict-check.md) and a reply template version. The draft starts a two-day
consultation follow-up clock. Lawyer approval and Project opening continue through [Plan Intake](plan-intake.md).

The table is `plan_first_contact`. See the
[migration](../../store/postgres/migrations/20261203213100_create_plan_first_contact.sql).
