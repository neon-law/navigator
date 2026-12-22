---
title: "Purchase"
description: "A Purchase is a payment recorded before Stripe collects it and activated once Stripe verifies it."
---

A payment Navigator records in PostgreSQL before calling Stripe and activates after server-side verification. Billing
belongs to a [Project](project.md), so the one Purchase Navigator opens is a [Credit Top-Up](credit-top-up.md), which
collects into the matter's trust account. Matter fees and costs follow their own [Matter Invoice](matter-invoice.md).

Code: `store::purchases::Purchase`.

A Purchase is `complimentary`, `invoicing`, `invoiced`, `active`, or `expired`. Rows without a `project_id` are
[Offerings](offering.md) sold directly to a Person. Navigator opens no more of them and reconciles the ones it holds:
each stays bound to the Firm and Stripe account that sold it, and a plan's access ends at its last verified paid period.

- Table: [`purchase`](../../store/postgres/schema.sql) Queries: [`store::purchases`](../../store/src/purchases.rs)
- Activation: the DBOS `PurchaseActivation` schedule,
  [`purchase_activation`](../../workflows/src/dbos_engine/purchase_activation.rs), through
  [`portal::purchases`](../../portal/src/purchases.rs)

The table is `purchase`.
