---
title: Time Entry
description: >-
  One attorney's attributed block of work on a matter — minutes, billable flag, and the rate captured at creation.
---

A **Time Entry** is one [attorney's](person.md) block of work on a [Project](project.md), in whole minutes, attributed
to the person who did it. It comes from manual logging, a stopped [Timer](timer.md), an approved [Billing
Annotation](billing-annotation.md), or an approved [Time Entry Proposal](time-entry-proposal.md). It is not a
[Deadline](deadline.md): a deadline is a docket obligation whose miss is a malpractice event; an entry records work
already done.

Code: `store::time_entries::TimeEntry`, `store::time_entries::edit`, `cli::projects::time::TimeCmd`.

- A billable entry freezes its hourly rate (`rate_cents_per_hour`) at creation, so later [Fee
  Structure](fee-structure.md) edits never reprice it, as with [Notation Meter Entries](notation-meter-entry.md). It
  keeps the [Attorney Rate](attorney-rate.md) scope that priced it (`rate_source`: `matter`, `firm`, or `not_billable`),
  and none when a Legal Plan Claim or a contingency fee set the rate. Amounts are integer cents, never floats.
- Billing resolves it: unbilled, invoiced under one [Matter Invoice](matter-invoice.md), or written off with a reason.
  Every transition appends an audit event naming the actor.
- Approving staged work against a [Legal Plan Claim](legal-plan-claim.md) with verified terms prices and links the entry
  in the same transaction; the link replaces an equal attestation for the same service date and keeps the work out of
  direct invoices.
- Before invoicing, a lawyer may correct it: hours (a lawyer may bill fewer hours than the work earned), the date,
  description, activity, or billable flag. The attorney edits their own entries; an admin of the matter's Firm, and the
  Owner, may edit anyone's. An edit keeps the matter, attorney, and saved rate (an entry turned billable takes its rate
  then) and appends an `edited` event with the before and after state. Once drawn into a billing batch, invoiced, or
  written off, the entry is no longer editable.
- Work billed directly in Stripe is linked to an imported invoice: see [Link existing Stripe
  charges](../stripe-billing.md#link-existing-stripe-charges-to-time-and-costs).

The table is `time_entry`.
