---
title: "Lead"
description: "A Lead is a public request for contact."
---

A public request for contact. Capture writes a `lead` row: mailbox, optional phone, brand, source path, consent, status,
and submission count. That row is not an identity. The human directory is [Person](person.md). `store::leads::convert`
creates a Client through `store::persons::create` and sets `lead.person_id`. When the mailbox already belongs to a
Person, the queue links that row instead of forking a second one.

Guieb & Shook saves the inquiry as [Lead Intake](lead-intake.md) and offers consultation booking on the thank-you page.
Owners and Admins can create or link a Person from the Lead queue. Guieb & Shook contact submissions skip the sign-in
email. IEP Defenders saves its intake answers and offers account signup on submission. Other accepted submissions
receive a signed, 24-hour confirmation link ([`portal::lead_confirm`](../../portal/src/lead_confirm.rs)). Following it
converts the lead, marks the address confirmed, and signs that Client in to their [Purchases](purchase.md). A
lawyer-tier Person is never signed in by the link.

Talking to a lead is attorney work under professional ethics (advertising and solicitation), not a sales sequence.

- Schema: [`lead` in the PostgreSQL schema](../../store/postgres/schema.sql) Queries:
  [`store::leads`](../../store/src/leads.rs)

The table is `lead`.

Schema: [`lead`](../../store/postgres/schema.sql).
