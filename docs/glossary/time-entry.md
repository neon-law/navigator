---
title: Time Entry
description: >-
  One attorney's attributed block of work on a matter — minutes, billable flag, and the rate captured at creation.
---

A **Time Entry** is one [attorney's](person.md) block of work on a [Project](project.md), recorded in whole minutes and
attributed to the person who performed it. A billable entry freezes the hourly rate that priced it
(`rate_cents_per_hour`) at creation, so later [Fee Structure](fee-structure.md) edits never reprice captured work — the
same discipline [Notation Meter Entries](notation-meter-entry.md) apply to quoted work. The entry also keeps the
[Attorney Rate](attorney-rate.md) scope that priced it (`rate_source`): `matter`, `firm`, or `not_billable`. It keeps
none when a Legal Plan Claim or a contingency fee set the rate. `navigator project time list` prints the frozen rate,
its source and the amount for each entry. Amounts derive in integer cents, never floats. An entry comes from manual
logging, a stopped [Timer](timer.md), an approved [Billing Annotation](billing-annotation.md), or an approved [Time
Entry Proposal](time-entry-proposal.md). Billing resolves it — unbilled, invoiced under one [Matter
Invoice](matter-invoice.md), or written off with a reason — and every transition appends an audit event naming the
actor. A Time Entry is not a [Deadline](deadline.md): a deadline is a docket obligation whose miss is a malpractice
event, while an entry is the record of work already performed. - Vocabulary:
[`store::time_entries`](../../store/src/time_entries.rs)

- Vocabulary: [`store::time_entries`](../../store/src/time_entries.rs)

A lawyer reviewing staged work can select a [Legal Plan Claim](legal-plan-claim.md) with verified terms. Approval prices
and links the Time Entry in the same transaction. The link replaces an equal attestation for the same service date and
keeps the work out of direct invoices.

Before an entry is invoiced, a lawyer reviews it and may correct it: fewer hours than were reasonable to bill, the date,
the description, the activity, or whether it bills. The attorney who did the work edits their own entries, and an admin
of the matter’s Firm (and the Owner) may edit anyone’s. Open an editable entry from Time entries or the Project’s
Billing tab. An edit keeps the matter, the attorney and the saved rate (an entry turned billable takes its rate then),
and it appends an `edited` event with the entry’s state before and after. Once the entry is drawn into a billing batch,
invoiced or written off, it can no longer be edited.

For work billed directly in Stripe, import the issued invoice with `navigator project invoice import-stripe`. On the
matter’s Finances tab, select that invoice beside each unbilled entry or confirmed expense it covers. The CLI accepts
the same links with `navigator project invoice link-time <invoice-uuid> <entry-uuid>` and `link-cost <invoice-uuid>
<cost-uuid>`. Linked work leaves the next invoice preview. Linking records the existing charge without sending an
invoice or collecting payment.

The table is `time_entry`.
