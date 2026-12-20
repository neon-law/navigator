---
title: "IOLTA Withdrawal"
description: >-
  A local mirror of one transfer out of a jurisdiction's pooled trust account.
---

One bank transfer recorded for a pooled account, with its total and jurisdiction. [IOLTA
Allocations](iolta-allocation.md) explain how the transfer settles individual matters' invoices.

Code: `store::iolta_withdrawals::IoltaWithdrawal`, `store::iolta_withdrawals::apply`.

The table is `iolta_withdrawal`.

Schema: [`iolta_withdrawal`](../../store/postgres/schema.sql).
