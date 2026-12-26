---
title: "Invoice Debit"
description: "One bank debit paying a Matter Invoice, tracked from the day it starts until it clears or fails."
---

A client pays a [Matter Invoice](matter-invoice.md) by bank debit, and the bank takes days to clear it. An Invoice Debit
is that attempt. It is `clearing` until Stripe reports that it `cleared` or `failed`, and both ends are final: a retried
payment is a new debit.

A clearing debit is not money received. The invoice stays `sent` and its card shows the amount as processing. A cleared
debit becomes a payment on the invoice; a failed one leaves the balance due again. A bank that takes a cleared debit
back is recorded as a return on the invoice.

[DBOS](durable-execution.md) moves each debit in the `InvoiceDebit` workflow. See [DBOS
durability](../dbos-durability.md#invoicedebit).

Code: `store::invoice_debits::DebitState`, `workflows::dbos_engine::invoice_debit`.

The table is `invoice_debit`.

Schema: [`invoice_debit`](../../store/postgres/schema.sql).
